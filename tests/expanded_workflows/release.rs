//! W1: from an existing app and a processed build to a submitted version, with
//! an app preview, export compliance and a scheduled date.
use crate::{
    apple::Apple,
    mcp::{Mcp, id, ids},
    rules,
    state::key,
};
use base64::Engine;
use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{Value, json};

const APP: &str = "1000000001";

async fn account() -> (Apple, Mcp) {
    let apple = Apple::start().await;
    {
        let mut shared = apple.lock();
        let app = rules::seed_app(&mut shared.state);
        // An older build makes picking the right one part of the workflow.
        for number in ["41", "42"] {
            let build = rules::register_build(&mut shared.state, &app, "2.0.0", number);
            rules::finish_processing(&mut shared.state, &build);
        }
    }
    let mcp = Mcp::connect(&apple).await;
    (apple, mcp)
}

async fn processed_build(mcp: &Mcp) -> String {
    let found = mcp
        .ok(
            "list_builds",
            json!({"app_id":APP,"filter":{"version":["42"],"processingState":["VALID"]}}),
        )
        .await;
    id(&found)
}

fn in_days(days: i64) -> String {
    (Utc::now() + Duration::days(days)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

async fn scheduled_version(mcp: &Mcp, date: &str) -> (String, String) {
    let version = id(&mcp
        .ok(
            "create_app_store_version",
            json!({"app_id":APP,"version_string":"2.0.0","platform":"IOS",
                "release_type":"SCHEDULED","earliest_release_date":date,"copyright":"2026 Example"}),
        )
        .await);
    let localization = id(&mcp
        .ok(
            "create_version_localization",
            json!({"version_id":version,"locale":"en-US","description":"A demo app.",
                "keywords":"demo","whats_new":"Previews.","support_url":"https://example.com/help"}),
        )
        .await);
    (version, localization)
}

async fn preview_video(mcp: &Mcp, localization: &str) -> String {
    let set = id(&mcp
        .ok(
            "create_preview_set",
            json!({"localization_id":localization,"preview_type":"IPHONE_67"}),
        )
        .await);
    let listed = mcp
        .ok("list_preview_sets", json!({"localization_id":localization}))
        .await;
    assert_eq!(ids(&listed), std::slice::from_ref(&set));
    let video = base64::engine::general_purpose::STANDARD.encode(b"synthetic preview video");
    let uploaded = mcp
        .ok(
            "upload_app_preview",
            json!({"preview_set_id":set,"file_name":"demo.mp4","file_data_base64":video}),
        )
        .await;
    uploaded["id"].as_str().expect("preview ID").to_owned()
}

fn attribute(apple: &Apple, kind: &str, id: &str, name: &str) -> Value {
    apple.lock().state.attr(&key(kind, id), name)
}

#[tokio::test]
async fn w1_processed_build_becomes_a_scheduled_submission() {
    let (apple, mcp) = account().await;
    let build = processed_build(&mcp).await;
    let start = apple.mark();

    let (version, localization) = scheduled_version(&mcp, &in_days(14)).await;
    let preview = preview_video(&mcp, &localization).await;
    assert_eq!(
        attribute(&apple, "appPreviews", &preview, "assetDeliveryState")["state"],
        "COMPLETE"
    );
    // The launch moves: only the date changes, and the version stays scheduled.
    let launch = in_days(21);
    mcp.ok(
        "update_app_store_version",
        json!({"version_id":version,"earliest_release_date":launch}),
    )
    .await;
    mcp.ok(
        "set_app_store_version_build",
        json!({"version_id":version,"build_id":build}),
    )
    .await;

    let submission = id(&mcp
        .ok(
            "create_review_submission",
            json!({"app_id":APP,"platform":"IOS"}),
        )
        .await);
    let item = json!({"review_submission_id":submission,"app_store_version_id":version});
    // Apple refuses a build without an export compliance answer.
    mcp.refused(
        "add_review_submission_item",
        item.clone(),
        "export compliance is missing",
    )
    .await;
    mcp.ok(
        "update_build",
        json!({"build_id":build,"uses_non_exempt_encryption":false}),
    )
    .await;
    let item = id(&mcp.ok("add_review_submission_item", item).await);
    let items = mcp
        .ok(
            "list_review_submission_items",
            json!({"review_submission_id":submission,"include":["appStoreVersion"]}),
        )
        .await;
    assert_eq!(ids(&items), [item]);
    assert_eq!(
        items["data"][0]["relationships"]["appStoreVersion"]["data"]["id"],
        version
    );
    mcp.guarded(
        &apple,
        "submit_review_submission",
        json!({"review_submission_id":submission}),
    )
    .await;

    let read = mcp
        .ok("get_app_store_version", json!({"version_id":version}))
        .await;
    let attributes = &read["data"]["attributes"];
    assert_eq!(attributes["appVersionState"], "WAITING_FOR_REVIEW");
    assert_eq!(attributes["releaseType"], "SCHEDULED");
    assert_eq!(attributes["earliestReleaseDate"], launch);
    let selected = mcp
        .ok("get_app_store_version_build", json!({"version_id":version}))
        .await;
    assert_eq!(id(&selected), build);
    assert_eq!(
        selected["data"]["attributes"]["usesNonExemptEncryption"],
        false
    );
    let state = mcp
        .ok(
            "get_review_submission",
            json!({"review_submission_id":submission}),
        )
        .await;
    assert_eq!(state["data"]["attributes"]["state"], "WAITING_FOR_REVIEW");

    // Every write once and in order; the only refusal is the expected one.
    assert_eq!(
        apple.writes(start),
        [
            "POST /v1/appStoreVersions 201".to_owned(),
            "POST /v1/appStoreVersionLocalizations 201".into(),
            "POST /v1/appPreviewSets 201".into(),
            "POST /v1/appPreviews 201".into(),
            format!("PATCH /v1/appPreviews/{preview} 200"),
            format!("PATCH /v1/appStoreVersions/{version} 200"),
            format!("PATCH /v1/appStoreVersions/{version}/relationships/build 204"),
            "POST /v1/reviewSubmissions 201".into(),
            "POST /v1/reviewSubmissionItems 409".into(),
            format!("PATCH /v1/builds/{build} 200"),
            "POST /v1/reviewSubmissionItems 201".into(),
            format!("PATCH /v1/reviewSubmissions/{submission} 200"),
        ]
    );
    apple.assert_contract();
}

#[tokio::test]
async fn w1_one_step_submission_is_previewed_and_bound_to_the_version() {
    let (apple, mcp) = account().await;
    let build = processed_build(&mcp).await;
    let (version, localization) = scheduled_version(&mcp, &in_days(14)).await;
    preview_video(&mcp, &localization).await;
    mcp.ok(
        "update_build",
        json!({"build_id":build,"uses_non_exempt_encryption":false}),
    )
    .await;
    let target = json!({"app_id":APP,"version_id":version,"platform":"IOS"});
    let early = mcp
        .preview(&apple, "submit_app_for_review", target.clone())
        .await;
    assert_eq!(early.plan["target"]["version"]["id"], version);

    // Selecting the build changes the state that the early preview showed.
    mcp.ok(
        "set_app_store_version_build",
        json!({"version_id":version,"build_id":build}),
    )
    .await;
    mcp.confirm_refused(
        &apple,
        "submit_app_for_review",
        &early,
        "changed since the preview",
    )
    .await;

    let start = apple.mark();
    mcp.guarded(&apple, "submit_app_for_review", target).await;
    let writes = apple.writes(start);
    assert_eq!(writes.len(), 3, "{writes:?}");
    assert_eq!(writes[0], "POST /v1/reviewSubmissions 201");
    assert_eq!(writes[1], "POST /v1/reviewSubmissionItems 201");
    assert!(writes[2].starts_with("PATCH /v1/reviewSubmissions/"));
    assert_eq!(
        attribute(&apple, "appStoreVersions", &version, "appVersionState"),
        "WAITING_FOR_REVIEW"
    );
    apple.assert_contract();
}

#[tokio::test]
async fn w1_a_removed_item_is_not_submitted() {
    let (apple, mcp) = account().await;
    let build = processed_build(&mcp).await;
    let (version, _) = scheduled_version(&mcp, &in_days(14)).await;
    mcp.ok(
        "set_app_store_version_build",
        json!({"version_id":version,"build_id":build}),
    )
    .await;
    mcp.ok(
        "update_build",
        json!({"build_id":build,"uses_non_exempt_encryption":false}),
    )
    .await;
    let submission = id(&mcp
        .ok("create_review_submission", json!({"app_id":APP}))
        .await);
    let item = id(&mcp
        .ok(
            "add_review_submission_item",
            json!({"review_submission_id":submission,"app_store_version_id":version}),
        )
        .await);
    mcp.ok(
        "update_review_submission_item",
        json!({"item_id":item,"removed":true}),
    )
    .await;
    let left = mcp
        .ok(
            "list_review_submission_items",
            json!({"review_submission_id":submission}),
        )
        .await;
    assert_eq!(ids(&left), Vec::<String>::new());
    let empty = mcp
        .preview(
            &apple,
            "submit_review_submission",
            json!({"review_submission_id":submission}),
        )
        .await;
    assert_eq!(empty.plan["proposed_change"]["item_count"], 0);
    mcp.refused(
        "submit_review_submission",
        empty.confirmed.clone(),
        "nothing to submit",
    )
    .await;
    assert_eq!(
        attribute(&apple, "appStoreVersions", &version, "appVersionState"),
        "PREPARE_FOR_SUBMISSION"
    );
    apple.assert_contract();
}

#[tokio::test]
async fn w1_an_approved_encryption_declaration_also_satisfies_compliance() {
    let (apple, mcp) = account().await;
    let build = processed_build(&mcp).await;
    let (version, _) = scheduled_version(&mcp, &in_days(14)).await;
    mcp.ok(
        "set_app_store_version_build",
        json!({"version_id":version,"build_id":build}),
    )
    .await;
    // Apple requires every boolean, so an explicit `false` must be sent.
    let declaration = id(&mcp
        .ok(
            "create_encryption_declaration",
            json!({"app_id":APP,"app_description":"Encrypts user files.",
                "available_on_french_store":false,"contains_proprietary_cryptography":false,
                "contains_third_party_cryptography":true}),
        )
        .await);
    let sent = apple.since(0).pop().unwrap().body;
    assert_eq!(sent["data"]["attributes"]["availableOnFrenchStore"], false);
    mcp.ok(
        "assign_build_to_encryption_declaration",
        json!({"declaration_id":declaration,"build_id":build}),
    )
    .await;
    apple.lock().state.merge(
        &key("appEncryptionDeclarations", &declaration),
        &json!({"appEncryptionDeclarationState":"APPROVED"}),
    );
    mcp.guarded(
        &apple,
        "submit_app_for_review",
        json!({"app_id":APP,"version_id":version,"platform":"IOS"}),
    )
    .await;
    assert_eq!(
        attribute(&apple, "appStoreVersions", &version, "appVersionState"),
        "WAITING_FOR_REVIEW"
    );
    apple.assert_contract();
}
