use super::*;

/// The wait the Docker deployment enables (`ASC_REVIEW_RENEWAL_WAIT_SECS=30`).
const DEPLOYED_WAIT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn expired_connection_status_renews_and_thread_read_reuses_the_session() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let mut reviewer = Reviewer::for_test(&server.base_url(), dir.path());
    reviewer.recovery_wait = DEPLOYED_WAIT;
    let expired_session = server.mock(|when, then| {
        when.method(GET)
            .path("/olympus/v1/session")
            .header("cookie", "session=secret-sentinel");
        then.status(401);
    });
    let renewed = server.mock(|when, then| {
        when.method(GET)
            .path("/olympus/v1/session")
            .header("cookie", "session=renewed-fixture");
        then.json_body(json!({"provider":{"providerId":42,"name":"Fixture Team"}}));
    });
    let expired_threads = server.mock(|when, then| {
        when.method(GET)
            .path("/iris/v1/resolutionCenterThreads")
            .header("cookie", "session=secret-sentinel");
        then.status(401);
    });
    let threads = server.mock(|when, then| {
        when.method(GET)
            .path("/iris/v1/resolutionCenterThreads")
            .query_param("filter[reviewSubmission]", "submission-fixture")
            .header("cookie", "session=renewed-fixture");
        then.json_body(json!({"data":[{"id":"thread-fixture"}]}));
    });
    let source = reviewer.cookie_path.clone();
    let marker = dir.path().join("renewal.request.json");
    assert!(!marker.exists());

    // Stands in for the external host agent: it renews only after the marker appears.
    let host = async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let request: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(request, json!({"version":1}));
        expired_session.assert_calls(1);
        renewed.assert_calls(0);
        renewed_session(&source);
        fs::metadata(&marker).unwrap().modified().unwrap()
    };
    let args = json!({});
    let (status, requested_at) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(reviewer.call("get_review_connection_status", &args), host)
    })
    .await
    .expect("renewal must be requested and observed well within the deployed wait");

    let status = status.unwrap();
    assert_eq!(status["authentication"], "ok");
    assert_eq!(
        status["provider"],
        json!({"providerId":42,"name":"Fixture Team"})
    );
    expired_session.assert_calls(1);
    renewed.assert_calls(1);

    let result = reviewer
        .call(
            "list_reviewer_threads",
            &json!({"review_submission_id":"submission-fixture"}),
        )
        .await
        .unwrap();
    assert_eq!(result["data"][0]["id"], "thread-fixture");
    threads.assert_calls(1);
    expired_threads.assert_calls(0);
    assert_eq!(
        fs::metadata(&marker).unwrap().modified().unwrap(),
        requested_at,
        "the renewed session must not request another renewal"
    );
}
