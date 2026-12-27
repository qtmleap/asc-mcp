//! T1: an uploaded build goes through processing, compliance, group assignment,
//! beta review and notification; group removal leaves everything else in place.
use crate::{
    apple::Apple,
    mcp::{Mcp, id, ids},
    rules,
    state::{Key, key},
};
use base64::Engine;
use serde_json::{Value, json};

const APP: &str = "1000000001";
const NOTIFY: &str = "create_beta_build_notification";

async fn start() -> (Apple, Mcp, Key) {
    let apple = Apple::start().await;
    let app = rules::seed_app(&mut apple.lock().state);
    let mcp = Mcp::connect(&apple).await;
    (apple, mcp, app)
}

async fn external_group(mcp: &Mcp, name: &str) -> String {
    id(&mcp
        .ok(
            "create_beta_group",
            json!({"app_id":APP,"name":name,"public_link_enabled":true,
                "public_link_limit_enabled":true,"public_link_limit":50}),
        )
        .await)
}

async fn invite(apple: &Apple, mcp: &Mcp, email: &str, groups: &[&String]) -> String {
    id(&mcp
        .guarded(
            apple,
            "invite_beta_tester",
            json!({"email":email,"first_name":"Test","last_name":"Person","beta_group_ids":groups}),
        )
        .await)
}

async fn testers_in(mcp: &Mcp, group: &str) -> Vec<String> {
    ids(&mcp
        .ok("list_beta_testers", json!({"beta_group_id":group}))
        .await)
}

async fn external_state(mcp: &Mcp, build: &str) -> Value {
    let detail = mcp
        .ok("get_build_beta_detail", json!({"build_id":build}))
        .await;
    detail["data"]["attributes"]["externalBuildState"].clone()
}

#[tokio::test]
async fn t1_uploaded_build_reaches_notified_testers() {
    let (apple, mcp, app) = start().await;
    let binary = base64::engine::general_purpose::STANDARD.encode(b"synthetic ipa contents");
    let uploaded = mcp
        .ok(
            "upload_build",
            json!({"app_id":APP,"version":"2.0.0","build_number":"42","file_name":"Demo.ipa",
                "file_data_base64":binary}),
        )
        .await;
    let upload = uploaded["build_upload_id"].as_str().unwrap().to_owned();
    let upload_state = async || {
        let read = mcp
            .ok("get_build_upload", json!({"build_upload_id":upload}))
            .await;
        read["data"]["attributes"]["state"]["state"].clone()
    };
    assert_eq!(upload_state().await, "PROCESSING");
    let registered = rules::register_build(&mut apple.lock().state, &app, "2.0.0", "42");
    let found = mcp
        .ok(
            "list_builds",
            json!({"app_id":APP,"filter":{"version":["42"]}}),
        )
        .await;
    let build = id(&found);
    assert_eq!(
        found["data"][0]["attributes"]["processingState"],
        "PROCESSING"
    );
    rules::finish_processing(&mut apple.lock().state, &registered);
    assert_eq!(upload_state().await, "COMPLETE");
    let read = mcp.ok("get_build", json!({"build_id":build})).await;
    assert_eq!(read["data"]["attributes"]["processingState"], "VALID");

    // Compliance comes before groups.
    let partners = external_group(&mcp, "Partners").await;
    let assignment = json!({"beta_group_id":partners,"build_ids":[build]});
    mcp.refused(
        "add_builds_to_beta_group",
        assignment.clone(),
        "cannot be tested yet",
    )
    .await;
    assert_eq!(
        external_state(&mcp, &build).await,
        "MISSING_EXPORT_COMPLIANCE"
    );
    mcp.ok(
        "update_build",
        json!({"build_id":build,"uses_non_exempt_encryption":false}),
    )
    .await;
    mcp.ok("add_builds_to_beta_group", assignment).await;
    let staff = id(&mcp
        .ok(
            "create_beta_group",
            json!({"app_id":APP,"name":"Staff","is_internal_group":true}),
        )
        .await);
    let groups = mcp.ok("list_beta_groups", json!({"app_id":APP})).await;
    let internal = groups["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == staff)
        .expect("internal group is listed");
    assert_eq!(internal["attributes"]["isInternalGroup"], true);
    invite(&apple, &mcp, "tester@example.com", &[&partners]).await;

    // Beta review needs notes for testers and a contact.
    let submit = json!({"build_id":build});
    mcp.refused(
        "create_beta_app_review_submission",
        submit.clone(),
        "contact is missing",
    )
    .await;
    let detail = id(&mcp
        .ok("get_beta_app_review_detail", json!({"app_id":APP}))
        .await);
    mcp.ok(
        "update_beta_app_review_detail",
        json!({"detail_id":detail,"contact_first_name":"Demo","contact_last_name":"Contact",
            "contact_email":"review@example.com","contact_phone":"+1 555 0100"}),
    )
    .await;
    mcp.ok(
        "create_beta_build_localization",
        json!({"build_id":build,"locale":"en-US","whats_new":"Try the new preview."}),
    )
    .await;
    let review = id(&mcp.ok("create_beta_app_review_submission", submit).await);
    let review_state = async || {
        let read = mcp
            .ok(
                "get_beta_app_review_submission",
                json!({"submission_id":review}),
            )
            .await;
        read["data"]["attributes"]["betaReviewState"].clone()
    };
    assert_eq!(review_state().await, "WAITING_FOR_REVIEW");
    assert_eq!(
        external_state(&mcp, &build).await,
        "WAITING_FOR_BETA_REVIEW"
    );

    // A preview made while in review no longer applies after approval.
    let target = json!({"build_id":build});
    let stale = mcp.preview(&apple, NOTIFY, target.clone()).await;
    assert_eq!(stale.plan["target"]["build"]["id"], build);
    rules::approve_beta(&mut apple.lock().state, &registered);
    assert_eq!(review_state().await, "APPROVED");
    mcp.confirm_refused(&apple, NOTIFY, &stale, "changed since the preview")
        .await;
    let fresh = mcp.preview(&apple, NOTIFY, target).await;
    mcp.confirm(NOTIFY, &fresh).await;
    mcp.confirm_refused(&apple, NOTIFY, &fresh, "already used")
        .await;
    assert_eq!(external_state(&mcp, &build).await, "IN_BETA_TESTING");

    let writes = apple.writes(0);
    let count = |prefix: &str| writes.iter().filter(|w| w.starts_with(prefix)).count();
    assert_eq!(count("POST /v1/buildBetaNotifications"), 1, "{writes:#?}");
    assert_eq!(count("POST /v1/betaTesters 201"), 1, "{writes:#?}");
    assert_eq!(count("POST /v1/buildUploads 201"), 1, "{writes:#?}");
    apple.assert_contract();
}

/// Two groups that share a tester and a build that is ready to test.
async fn two_groups() -> (Apple, Mcp, String, [String; 2]) {
    let (apple, mcp, app) = start().await;
    let build = {
        let state = &mut apple.lock().state;
        let build = rules::register_build(state, &app, "2.0.0", "42");
        rules::finish_processing(state, &build);
        build.1
    };
    mcp.ok(
        "update_build",
        json!({"build_id":build,"uses_non_exempt_encryption":false}),
    )
    .await;
    let groups = [
        external_group(&mcp, "Partners").await,
        external_group(&mcp, "Press").await,
    ];
    for group in &groups {
        mcp.ok(
            "add_builds_to_beta_group",
            json!({"beta_group_id":group,"build_ids":[build]}),
        )
        .await;
    }
    (apple, mcp, build, groups)
}

#[tokio::test]
async fn t1_leaving_one_group_keeps_the_tester_and_other_memberships() {
    let (apple, mcp, _, [partners, press]) = two_groups().await;
    let shared = invite(&apple, &mcp, "both@example.com", &[&partners, &press]).await;
    let other = invite(&apple, &mcp, "other@example.com", &[&partners]).await;
    let start = apple.mark();
    mcp.ok(
        "remove_testers_from_group",
        json!({"beta_group_id":partners,"tester_ids":[shared]}),
    )
    .await;
    assert_eq!(
        apple.writes(start),
        [format!(
            "DELETE /v1/betaGroups/{partners}/relationships/betaTesters 204"
        )]
    );
    assert_eq!(testers_in(&mcp, &partners).await, [other]);
    assert_eq!(
        testers_in(&mcp, &press).await,
        std::slice::from_ref(&shared)
    );
    assert!(apple.lock().state.exists(&key("betaTesters", &shared)));

    // Still a tester of the app, so support can invite them again and the
    // group can take them back.
    mcp.ok(
        "resend_beta_invitation",
        json!({"app_id":APP,"tester_id":shared}),
    )
    .await;
    mcp.ok(
        "add_tester_to_group",
        json!({"beta_group_id":partners,"beta_tester_id":shared}),
    )
    .await;
    assert_eq!(testers_in(&mcp, &partners).await.len(), 2);
    mcp.ok(
        "update_beta_group",
        json!({"beta_group_id":partners,"name":"Launch partners","public_link_enabled":false}),
    )
    .await;
    assert_eq!(testers_in(&mcp, &partners).await.len(), 2);
    apple.assert_contract();
}

#[tokio::test]
async fn t1_a_bad_build_is_withdrawn_then_expired() {
    let (apple, mcp, build, [partners, press]) = two_groups().await;
    let tester = invite(&apple, &mcp, "one@example.com", &[&press]).await;
    let individual = |action: &str| json!({"build_id":build,"action":action,"tester_ids":[tester]});
    mcp.ok("set_build_individual_testers", individual("add"))
        .await;
    let listed = mcp
        .ok("list_build_individual_testers", json!({"build_id":build}))
        .await;
    assert_eq!(ids(&listed), std::slice::from_ref(&tester));
    mcp.ok("set_build_individual_testers", individual("remove"))
        .await;

    mcp.ok(
        "remove_builds_from_beta_group",
        json!({"beta_group_id":partners,"build_ids":[build]}),
    )
    .await;
    {
        let shared = apple.lock();
        let build = key("builds", &build);
        assert_eq!(
            shared.state.linked(&build, "betaGroups"),
            [key("betaGroups", &press)]
        );
        assert_eq!(shared.state.attr(&build, "expired"), false);
    }
    mcp.ok("update_build", json!({"build_id":build,"expired":true}))
        .await;
    let read = mcp.ok("get_build", json!({"build_id":build})).await;
    assert_eq!(read["data"]["attributes"]["expired"], true);
    assert_eq!(external_state(&mcp, &build).await, "EXPIRED");
    assert_eq!(testers_in(&mcp, &press).await, [tester]);
    mcp.refused(
        "add_builds_to_beta_group",
        json!({"beta_group_id":partners,"build_ids":[build]}),
        "cannot be tested yet",
    )
    .await;
    apple.assert_contract();
}
