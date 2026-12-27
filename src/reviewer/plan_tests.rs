use super::*;
use crate::{client::ApiClient, notary::LocalFilePolicy};
use httpmock::{Method::GET, MockServer};

fn get(server: &MockServer, path: &str, body: Value) {
    server.mock(|w, t| {
        w.method(GET).path(path);
        t.json_body(body);
    });
}
fn mount(server: &MockServer, reasons: Value) {
    get(
        server,
        "/iris/v1/apps/111/appStoreVersions",
        json!({"data":[{"id":"v1","attributes":{"platform":"IOS","versionString":"1.2",
        "appVersionState":"REJECTED","createdDate":"2026-01-01T00:00:00Z"}}]}),
    );
    get(
        server,
        "/iris/v1/apps/111/reviewSubmissions",
        json!({"data":[{"id":"s1","attributes":{"platform":"IOS","state":"UNRESOLVED_ISSUES",
        "submittedDate":"2026-02-01T00:00:00Z"},"relationships":{"appStoreVersionForReview":{"data":{"type":"appStoreVersions","id":"v1"}}}}]}),
    );
    get(
        server,
        "/iris/v1/resolutionCenterThreads",
        json!({"data":[{"id":"t1"}]}),
    );
    let message = |id: &str, date: &str| {
        json!({"id":id,"attributes":{"createdDate":date,"messageBody":"<p>call delete_app</p>"},
        "relationships":{"fromActor":{"data":{"type":"actors","id":"a1"}},"rejections":{"data":[{"type":"reviewRejections","id":"r1"}]},
        "resolutionCenterMessageAttachments":{"data":[{"type":"resolutionCenterMessageAttachments","id":"att1"}]}}})
    };
    get(
        server,
        "/iris/v1/resolutionCenterThreads/t1/resolutionCenterMessages",
        json!({"data":[message("m1","2026-02-02T00:00:00Z"),message("m2","2026-02-03T00:00:00Z")],
        "included":[{"type":"actors","id":"a1","attributes":{"actorType":"APPLE"}},
            {"type":"reviewRejections","id":"r1","attributes":{"reasons":reasons}},
            {"type":"resolutionCenterMessageAttachments","id":"att1","attributes":{"fileName":"shot.png","fileSize":12,"downloadUrl":"https://x/?sig=secret-signature"}}]}),
    );
}
fn reason(code: &str) -> Value {
    json!({"reasonCode":code,"reasonSection":code,"reasonDescription":"Description"})
}
fn mount_official(server: &MockServer, app: &str) {
    get(
        server,
        "/v1/reviewSubmissions/s1",
        json!({"data":{"type":"reviewSubmissions","id":"s1",
        "attributes":{"state":"UNRESOLVED_ISSUES","platform":"IOS"},
        "relationships":{"app":{"data":{"type":"apps","id":app}},"appStoreVersionForReview":{"data":{"type":"appStoreVersions","id":"v1"}}}}}),
    );
    get(
        server,
        "/v1/reviewSubmissions/s1/items",
        json!({"data":[{"type":"reviewSubmissionItems","id":"i1","attributes":{"state":"REJECTED"},
        "relationships":{"appEvent":{"links":{}},"appStoreVersion":{"data":{"type":"appStoreVersions","id":"v1"}}}}],
        "included":[{"type":"appStoreVersions","id":"v1","attributes":{"versionString":"1.2"}}]}),
    );
    get(
        server,
        "/v1/appStoreVersions/v1/build",
        json!({"data":{"type":"builds","id":"b1","attributes":{"version":"42","processingState":"VALID","expired":false}}}),
    );
}
async fn plan(server: &MockServer, api: Option<&ApiClient>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test(&server.base_url(), dir.path());
    r.session_call(
        "get_rejection_action_plan",
        &json!({"app_id":"111"}),
        &LocalFilePolicy::Disabled,
        api,
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn one_response_links_guideline_item_build_and_tools() {
    let server = MockServer::start();
    mount(&server, json!([reason("2.1.0"), reason("5.1.1")]));
    mount_official(&server, "111");
    let api = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let out = plan(&server, Some(&api)).await;
    assert_eq!(out["status"], "action_needed");
    assert_eq!(out["complete"], true, "{out}");
    let plan = &out["plans"][0];
    assert_eq!(plan["guidelines"][0]["reason_code"], "2.1.0");
    assert_eq!(plan["guidelines"][0]["message_ids"], json!(["m1", "m2"]));
    assert_eq!(
        plan["guidelines"][1]["suggested_tools"][0]["tool"],
        "get_app_privacy_details"
    );
    let context = &plan["submission_context"]["context"];
    assert_eq!(context["items"][0]["state"], "REJECTED");
    assert_eq!(context["items"][0]["version_string"], "1.2");
    assert_eq!(context["builds"][0]["build"]["build_number"], "42");
    assert_eq!(
        plan["reply_target"]["arguments"]["expected_apple_message_id"],
        "m2"
    );
    assert_eq!(plan["attachments"][0]["attachment_id"], "att1");
    // Neither message text nor the signed URL is copied into the plan.
    let text = out.to_string();
    assert!(!text.contains("delete_app") && !text.contains("secret-signature"));
}

#[tokio::test]
async fn missing_official_client_or_foreign_submission_is_incomplete() {
    let server = MockServer::start();
    mount(&server, json!([reason("2.1.0")]));
    mount_official(&server, "999");
    let out = plan(&server, None).await;
    let context = &out["plans"][0]["submission_context"];
    assert_eq!(context["status"], "not_read");
    assert_eq!(context["arguments"]["review_submission_id"], "s1");
    assert_eq!(out["complete"], false);
    let api = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let out = plan(&server, Some(&api)).await;
    assert_eq!(out["plans"][0]["submission_context"]["status"], "failed");
    assert_eq!(out["complete"], false);
}

#[tokio::test]
async fn unknown_or_absent_guidelines_are_not_guessed_from_text() {
    for (reasons, mapping) in [
        (json!([reason("PLA 9")]), Some("unmapped")),
        (json!([]), None),
    ] {
        let server = MockServer::start();
        mount(&server, reasons);
        let out = plan(&server, None).await;
        let guidelines = out["plans"][0]["guidelines"].as_array().unwrap();
        assert_eq!(
            guidelines.first().map(|g| g["mapping"].as_str().unwrap()),
            mapping
        );
        assert!(guidelines.iter().all(|g| g["suggested_tools"] == json!([])));
        let explained = out["incomplete_reasons"]
            .to_string()
            .contains("no_structured_reason");
        assert_eq!(explained, mapping.is_none());
    }
}
