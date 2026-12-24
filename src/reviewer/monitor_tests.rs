use super::*;
use httpmock::{Method::GET, MockServer};

/// One submission, thread and Apple message per app.
fn mount(server: &MockServer, app: &str) {
    let (sub, thread) = (format!("sub{app}"), format!("thr{app}"));
    let body = json!({"data":[{"id":sub}]});
    server.mock(|w, t| {
        w.method(GET)
            .path(format!("/iris/v1/apps/{app}/reviewSubmissions"));
        t.json_body(body);
    });
    let body = json!({"data":[{"id":thread}]});
    server.mock(|w, t| {
        w.method(GET)
            .path("/iris/v1/resolutionCenterThreads")
            .query_param("filter[reviewSubmission]", format!("sub{app}"));
        t.json_body(body);
    });
    let body = json!({"data":[{"id":format!("m{app}"),"attributes":{"messageBody":"Please explain"},
        "relationships":{"fromActor":{"data":{"id":"a"}}}}],
        "included":[{"type":"actors","id":"a","attributes":{"actorType":"APPLE"}}]});
    server.mock(|w, t| {
        w.method(GET).path(format!(
            "/iris/v1/resolutionCenterThreads/{thread}/resolutionCenterMessages"
        ));
        t.json_body(body);
    });
}

async fn session(r: &Reviewer, name: &str, args: Value) -> Result<Value> {
    let policy = crate::notary::LocalFilePolicy::Disabled;
    Ok(r.session_call(name, &args, &policy, None).await?.unwrap())
}

#[tokio::test]
async fn acknowledging_one_app_never_hides_another() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test(&server.base_url(), dir.path());
    mount(&server, "123");
    mount(&server, "456");
    let configured = r.call("check_reviewer_updates", &json!({})).await.unwrap();
    let other = r
        .call("check_reviewer_updates", &json!({"app_id":"456"}))
        .await
        .unwrap();
    assert_eq!(configured["app_id"], "123");
    assert_eq!(other["new_messages"][0]["id"], "m456");
    // The configured app keeps its original files.
    for file in ["messages.json", "messages-456.json"] {
        assert!(dir.path().join(file).exists(), "{file}");
    }
    let token = other["snapshot_token"].as_str().unwrap();
    assert!(
        r.call(
            "acknowledge_reviewer_updates",
            &json!({"snapshot_token":token})
        )
        .await
        .is_err()
    );
    r.call(
        "acknowledge_reviewer_updates",
        &json!({"app_id":"456","snapshot_token":token}),
    )
    .await
    .unwrap();
    assert!(!dir.path().join("state.json").exists());
    assert_eq!(
        r.check_updates_for("456").await.unwrap()["status"],
        "unchanged"
    );
    assert_eq!(r.check_updates().await.unwrap()["status"], "new_messages");
}

#[tokio::test]
async fn batch_reports_partial_failure_and_uses_every_visible_app() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test(&server.base_url(), dir.path());
    mount(&server, "456");
    server.mock(|w, t| {
        w.method(GET).path("/iris/v1/apps/789/reviewSubmissions");
        t.status(500);
    });
    server.mock(|w, t| {
        w.method(GET).path("/iris/v1/apps");
        t.json_body(json!({"data":[{"id":"789"},{"id":"456"}]}));
    });
    let out = session(&r, "check_all_reviewer_updates", json!({}))
        .await
        .unwrap();
    assert_eq!(out["scope"], "all_visible_apps");
    assert_eq!(out["complete"], false);
    assert_eq!(out["errors"][0]["app_id"], "789");
    assert_eq!(out["apps"][0]["app_id"], "456");
    assert_eq!(out["apps_with_new_messages"], 1);
    let only = session(&r, "check_all_reviewer_updates", json!({"app_ids":["456"]}))
        .await
        .unwrap();
    assert_eq!(only["complete"], true);
}

#[tokio::test]
async fn batch_stops_on_lost_session_and_withholds_tokens_it_cannot_show() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let mut r = Reviewer::for_test(&server.base_url(), dir.path());
    mount(&server, "456");
    let auth = server.mock(|w, t| {
        w.method(GET).path("/iris/v1/apps/1/reviewSubmissions");
        t.status(401);
    });
    let never = server.mock(|w, t| {
        w.method(GET).path("/iris/v1/apps/2/reviewSubmissions");
        t.status(500);
    });
    let out = session(
        &r,
        "check_all_reviewer_updates",
        json!({"app_ids":["1","2"]}),
    )
    .await
    .unwrap();
    assert_eq!(out["not_checked"], json!(["2"]));
    auth.assert_calls(1);
    never.assert_calls(0);
    r.limits.output = 700;
    let out = session(&r, "check_all_reviewer_updates", json!({"app_ids":["456"]}))
        .await
        .unwrap();
    assert_eq!(out["omitted_app_ids"], json!(["456"]));
    assert_eq!(out["complete"], false);
    assert!(!out.to_string().contains("\"snapshot_token\":"));
}

#[tokio::test]
async fn invalid_selection_fails_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test("http://127.0.0.1:1", dir.path());
    for args in [
        json!({"app_ids":[]}),
        json!({"app_ids":["1","1"]}),
        json!({"app_ids":["../1"]}),
        json!({"app_ids":"1"}),
        json!({"other":1}),
    ] {
        let error = session(&r, "check_all_reviewer_updates", args)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("invalid"), "{error}");
    }
    for args in [json!({"app_id":"a/b"}), json!({"app_id":1}), json!({"x":1})] {
        assert!(r.call("check_reviewer_updates", &args).await.is_err());
    }
    assert!(r.acknowledge_for("../x", &"0".repeat(64)).is_err());
}
