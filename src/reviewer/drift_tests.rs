use super::*;
use crate::notary::LocalFilePolicy;
use httpmock::{Method::GET, MockServer};

const SECRET: &str = "secret-body-text";

fn bodies() -> Value {
    json!({
        "/olympus/v1/session":{"provider":{"providerId":7},"user":{"emailAddress":"secret-body-text@example.com"}},
        "/iris/v1/apps":{"data":[{"id":"111","attributes":{"name":SECRET,"bundleId":"com.example.demo"}}]},
        "/iris/v1/apps/111/appStoreVersions":{"data":[{"id":"v1","attributes":{"platform":"IOS","versionString":"1","appVersionState":"REJECTED","createdDate":"2026-01-01T00:00:00Z"}}]},
        "/iris/v1/apps/111/reviewSubmissions":{"data":[{"id":"s1","attributes":{"platform":"IOS","state":"UNRESOLVED_ISSUES","submittedDate":null},"relationships":{"appStoreVersionForReview":{"data":null}}}]},
        "/iris/v1/resolutionCenterThreads":{"data":[{"id":"t1","attributes":{"state":"ACTIVE","canDeveloperAddNote":true}}]},
        "/iris/v1/resolutionCenterThreads/t1/resolutionCenterMessages":{
            "data":[{"id":"m1","attributes":{"createdDate":"2026-01-01T00:00:00Z","messageBody":SECRET},"relationships":{
                "fromActor":{"data":{"type":"actors","id":"a"}},"rejections":{"data":[{"type":"reviewRejections","id":"r"}]},
                "resolutionCenterMessageAttachments":{"data":[{"type":"resolutionCenterMessageAttachments","id":"f"}]}}}],
            "included":[{"type":"actors","id":"a","attributes":{"actorType":"APPLE"}},
                {"type":"reviewRejections","id":"r","attributes":{"reasons":[{"reasonCode":"2.1","reasonDescription":SECRET,"reasonSection":"2"}]}},
                {"type":"resolutionCenterMessageAttachments","id":"f","attributes":{"fileName":SECRET,"fileSize":5,"downloadUrl":SECRET}}]},
        "/iris/v1/resolutionCenterThreads/t1/resolutionCenterDraftMessage":{"data":null}
    })
}
async fn run(bodies: &Value, failing: Option<(&str, u16)>, args: Value) -> Value {
    let server = MockServer::start();
    for (path, body) in bodies.as_object().unwrap() {
        let status = failing.filter(|(p, _)| p == path).map_or(200, |(_, s)| s);
        let body = body.clone();
        server.mock(|w, t| {
            w.method(GET).path(path);
            t.status(status).json_body(body);
        });
    }
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test(&server.base_url(), dir.path());
    let before = fs::read_dir(dir.path()).unwrap().count();
    let out = r
        .session_call(
            "check_reviewer_api_drift",
            &args,
            &LocalFilePolicy::Disabled,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(!out.to_string().contains(SECRET), "{out}");
    // Session locks may appear, but never a monitor snapshot or reply record.
    assert!(fs::read_dir(dir.path()).unwrap().count() <= before + 1);
    out
}
fn row<'a>(out: &'a Value, suffix: &str) -> &'a Value {
    out["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["route"].as_str().unwrap().ends_with(suffix))
        .unwrap()
}

#[tokio::test]
async fn expected_shapes_pass_on_every_read_route() {
    let out = run(&bodies(), None, json!({"app_id":"111"})).await;
    assert_eq!(out["status"], "no_drift_detected", "{out}");
    assert_eq!(out["routes"].as_array().unwrap().len(), 7);
    assert_eq!(out["not_checked_write_routes"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn changed_fields_and_values_are_named_without_their_content() {
    let messages = "/iris/v1/resolutionCenterThreads/t1/resolutionCenterMessages";
    let mut changed = bodies();
    changed[messages]["included"][2]["attributes"] =
        json!({"fileName":SECRET,"fileSize":5,"location":SECRET});
    changed[messages]["included"][0]["attributes"]["actorType"] = json!(SECRET);
    changed["/iris/v1/apps/111/appStoreVersions"]["data"][0]["attributes"]["appVersionState"] =
        json!("BRAND_NEW_STATE");
    let out = run(&changed, None, json!({"app_id":"111"})).await;
    assert_eq!(out["status"], "drift_detected");
    let issues = row(&out, "/resolutionCenterMessages")["issues"].to_string();
    assert!(issues.contains("/attributes/downloadUrl"), "{issues}");
    assert!(issues.contains("unrecognized_actor_type: unprintable"));
    assert_eq!(
        row(&out, "/appStoreVersions")["issues"][0],
        "unrecognized_version_state: BRAND_NEW_STATE"
    );
}

#[tokio::test]
async fn route_loss_outage_and_lost_session_are_distinct() {
    let threads = "/iris/v1/resolutionCenterThreads";
    let draft = "/iris/v1/resolutionCenterThreads/t1/resolutionCenterDraftMessage";
    for (path, http, overall, status) in [
        (threads, 404, "drift_detected", "drift"),
        (threads, 503, "incomplete", "unavailable"),
        (draft, 404, "incomplete", "inconclusive"),
        (threads, 401, "authentication_required", "unavailable"),
        (
            "/olympus/v1/session",
            401,
            "authentication_required",
            "unavailable",
        ),
    ] {
        let out = run(&bodies(), Some((path, http)), json!({"app_id":"111"})).await;
        assert_eq!(out["status"], overall, "{path} {http}");
        assert!(
            out["routes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["status"] == status)
        );
        assert_eq!(out["routes"].as_array().unwrap().len(), 7, "{out}");
    }
}

#[tokio::test]
async fn absent_conversation_is_not_reported_as_healthy() {
    let mut quiet = bodies();
    quiet["/iris/v1/resolutionCenterThreads"]["data"] = json!([]);
    let out = run(&quiet, None, json!({"app_id":"111"})).await;
    assert_eq!(out["status"], "incomplete");
    assert_eq!(
        row(&out, "/resolutionCenterMessages")["status"],
        "not_exercised"
    );
    assert_eq!(
        row(&out, "/resolutionCenterThreads")["status"],
        "not_exercised"
    );
}
