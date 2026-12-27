use super::*;
use httpmock::prelude::*;
use serde_json::json;

#[path = "poll_api/contract_tests.rs"]
mod contract;

const TIME: &str = "2026-12-01T09:00:00Z";

fn client(server: &MockServer) -> ApiClient {
    ApiClient::with_endpoint(&server.base_url()).unwrap()
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn tracked(app: &str, builds: &[&str]) -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([(app.to_owned(), ids(builds))])
}

fn app(id: &str) -> Value {
    json!({"type":"apps","id":id,"attributes":{"name":format!("App {id}"),"bundleId":format!("com.example.a{id}")}})
}

fn version(id: &str, state: &str) -> Value {
    json!({"type":"appStoreVersions","id":id,"attributes":{"platform":"IOS","versionString":"1.0","appVersionState":state}})
}

fn build(id: &str, app: &str) -> Value {
    json!({
        "type":"builds","id":id,
        "attributes":{"version":"42","uploadedDate":TIME,"expired":false,"processingState":"VALID"},
        "relationships":{"app":{"data":{"type":"apps","id":app}}}
    })
}

fn list(rows: Vec<Value>) -> Value {
    json!({"data":rows,"links":{"self":"https://example.invalid"}})
}

/// A whole-path GET that answers with one page or an HTTP failure.
async fn serve<'a>(
    server: &'a MockServer,
    path: &str,
    status: u16,
    body: Value,
) -> httpmock::Mock<'a> {
    server
        .mock_async(|when, then| {
            when.method(GET).path(path);
            then.status(status).json_body(body);
        })
        .await
}

/// A configured app whose three domains are readable and empty unless overridden first.
async fn empty_app(server: &MockServer, id: &str) {
    serve(
        server,
        &format!("/v1/apps/{id}"),
        200,
        json!({"data":app(id)}),
    )
    .await;
    for path in ["appStoreVersions", "reviewSubmissions"] {
        serve(server, &format!("/v1/apps/{id}/{path}"), 200, list(vec![])).await;
    }
}

#[tokio::test]
async fn reads_every_domain_of_every_visible_app() {
    let server = MockServer::start_async().await;
    let apps = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/apps")
                .query_param("limit", "200");
            then.status(200).json_body(list(vec![app("7")]));
        })
        .await;
    let legacy = json!({"type":"appStoreVersions","id":"v0","attributes":{"appStoreState":"READY_FOR_SALE"}});
    let versions = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/apps/7/appStoreVersions")
                .query_param("limit", "200");
            then.status(200)
                .json_body(list(vec![version("v1", "IN_REVIEW"), legacy]));
        })
        .await;
    let submissions = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/apps/7/reviewSubmissions")
                .query_param("include", "appStoreVersionForReview")
                .query_param("limit", "200");
            then.status(200).json_body(list(vec![
                json!({"type":"reviewSubmissions","id":"s1","attributes":{"platform":"IOS","state":"UNRESOLVED_ISSUES"},
                    "relationships":{"appStoreVersionForReview":{"data":{"type":"appStoreVersions","id":"v1"}}}}),
                json!({"type":"reviewSubmissions","id":"s2","attributes":{"state":"COMPLETE"},
                    "relationships":{"appStoreVersionForReview":{"data":null}}}),
            ]));
        })
        .await;
    let builds = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/builds")
                .query_param("filter[app]", "7")
                .query_param("sort", "-uploadedDate")
                .query_param("include", BUILD_INCLUDE)
                .query_param("limit", "50");
            then.status(200).json_body(json!({
                "data":[{
                    "type":"builds","id":"b1",
                    "attributes":{"version":"42","uploadedDate":"2026-12-01T01:00:00-08:00","expired":false,"processingState":"VALID"},
                    "relationships":{
                        "app":{"data":{"type":"apps","id":"7"}},
                        "preReleaseVersion":{"data":{"type":"preReleaseVersions","id":"p1"}},
                        "buildBetaDetail":{"data":{"type":"buildBetaDetails","id":"b1"}},
                        "betaAppReviewSubmission":{"data":{"type":"betaAppReviewSubmissions","id":"b1"}}
                    }
                }],
                "included":[
                    {"type":"preReleaseVersions","id":"p1","attributes":{"version":"1.2","platform":"IOS"}},
                    {"type":"buildBetaDetails","id":"b1","attributes":{"internalBuildState":"IN_BETA_TESTING","externalBuildState":"WAITING_FOR_BETA_REVIEW"}},
                    {"type":"betaAppReviewSubmissions","id":"b1","attributes":{"betaReviewState":"WAITING_FOR_REVIEW"}}
                ],
                // Older builds stay unread by design.
                "links":{"self":"x","next":"/v1/builds?cursor=older"}
            }));
        })
        .await;

    let result = poll_public_api(&client(&server), &[], &BTreeMap::new()).await;

    assert_eq!(
        result.apps,
        [AppMeta {
            id: "7".into(),
            name: Some("App 7".into()),
            bundle_id: Some("com.example.a7".into()),
        }]
    );
    let poll = &result.per_app["7"];
    let found = poll.versions.as_ref().unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].state, "IN_REVIEW");
    assert_eq!(found[1].state, "READY_FOR_SALE");
    let found = poll.submissions.as_ref().unwrap();
    assert_eq!(found[0].version_id.as_deref(), Some("v1"));
    assert_eq!(found[1].version_id, None);
    assert_eq!(
        poll.builds.as_deref().unwrap(),
        [BuildSnap {
            id: "b1".into(),
            version: "42".into(),
            marketing_version: Some("1.2".into()),
            platform: Some("IOS".into()),
            uploaded_date: Some(TIME.into()),
            processing_state: "VALID".into(),
            expired: false,
            internal_build_state: Some("IN_BETA_TESTING".into()),
            external_build_state: Some("WAITING_FOR_BETA_REVIEW".into()),
            beta_review_state: Some("WAITING_FOR_REVIEW".into()),
        }]
    );
    for mock in [apps, versions, submissions, builds] {
        mock.assert_calls_async(1).await;
    }
}

#[tokio::test]
async fn configured_apps_skip_the_listing_and_invisible_apps() {
    let server = MockServer::start_async().await;
    let listing = serve(&server, "/v1/apps", 200, list(vec![app("9")])).await;
    serve(&server, "/v1/apps/1", 404, json!({})).await;
    serve(&server, "/v1/apps/2", 403, json!({})).await;
    // An answer about another app is not trusted either.
    serve(&server, "/v1/apps/3", 200, json!({"data":app("9")})).await;
    empty_app(&server, "4").await;
    serve(&server, "/v1/builds", 200, list(vec![])).await;

    let configured = ids(&["1", "2", "3", "4"]);
    let result = poll_public_api(&client(&server), &configured, &BTreeMap::new()).await;

    assert_eq!(result.apps.len(), 1);
    assert_eq!(result.per_app.keys().collect::<Vec<_>>(), ["4"]);
    let poll = &result.per_app["4"];
    assert!(poll.versions.as_ref().is_some_and(Vec::is_empty));
    assert!(poll.submissions.as_ref().is_some_and(Vec::is_empty));
    assert!(poll.builds.as_ref().is_some_and(Vec::is_empty));
    listing.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_failed_domain_does_not_hide_the_others() {
    let server = MockServer::start_async().await;
    serve(&server, "/v1/apps/1/reviewSubmissions", 403, json!({})).await;
    empty_app(&server, "1").await;
    serve(&server, "/v1/builds", 200, list(vec![build("b1", "1")])).await;

    let result = poll_public_api(&client(&server), &ids(&["1"]), &BTreeMap::new()).await;

    let poll = &result.per_app["1"];
    assert!(poll.versions.is_some());
    assert!(poll.submissions.is_none());
    assert_eq!(poll.builds.as_ref().unwrap().len(), 1);
}

#[tokio::test]
async fn follows_pages_and_drops_a_partial_collection() {
    let path = "/v1/apps/1/appStoreVersions";
    for (status, complete) in [(200, true), (403, false)] {
        let server = MockServer::start_async().await;
        let next = format!("{}{path}?cursor=two&limit=200", server.base_url());
        server
            .mock_async(|when, then| {
                when.method(GET).path(path).query_param_missing("cursor");
                then.status(200).json_body(
                    json!({"data":[version("v1", "IN_REVIEW")],"links":{"self":"x","next":next}}),
                );
            })
            .await;
        let second = server
            .mock_async(|when, then| {
                when.method(GET).path(path).query_param("cursor", "two");
                then.status(status)
                    .json_body(list(vec![version("v2", "REJECTED")]));
            })
            .await;

        let read = fetch_versions(&client(&server), "1").await;

        second.assert_calls_async(1).await;
        match read {
            Ok(versions) => assert!(complete && versions.len() == 2),
            Err(_) => assert!(!complete),
        }
    }
}

#[tokio::test]
async fn follows_up_only_tracked_builds_missing_from_the_first_page() {
    let server = MockServer::start_async().await;
    let first = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/builds")
                .query_param("filter[app]", "1");
            then.status(200).json_body(list(vec![build("new", "1")]));
        })
        .await;
    let follow_up = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/builds")
                .query_param("filter[id]", "old,gone")
                .query_param("include", BUILD_INCLUDE)
                .query_param("limit", "50");
            then.status(200).json_body(list(vec![build("old", "1")]));
        })
        .await;

    // The repeated ID is asked for once; the build Apple no longer has is left out.
    let unresolved = ids(&["new", "old", "gone", "old"]);
    let builds = fetch_builds(&client(&server), "1", &unresolved)
        .await
        .unwrap();
    let found: Vec<_> = builds.iter().map(|build| build.id.as_str()).collect();
    assert_eq!(found, ["new", "old"]);
    follow_up.assert_calls_async(1).await;

    // Nothing is missing, so there is no follow-up.
    fetch_builds(&client(&server), "1", &ids(&["new"]))
        .await
        .unwrap();
    first.assert_calls_async(2).await;
    follow_up.assert_calls_async(1).await;
}

#[tokio::test]
async fn an_unusable_follow_up_drops_the_build_domain() {
    let next = json!({"data":[build("old", "1")],"links":{"next":"/v1/builds?cursor=x"}});
    for (status, body) in [
        (403, json!({})),
        (200, list(vec![build("other", "1")])),
        (200, list(vec![build("old", "2")])),
        (200, next),
    ] {
        let server = MockServer::start_async().await;
        empty_app(&server, "1").await;
        server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/v1/builds")
                    .query_param("filter[app]", "1");
                then.status(200).json_body(list(vec![build("new", "1")]));
            })
            .await;
        let follow_up = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/v1/builds")
                    .query_param("filter[id]", "old");
                then.status(status).json_body(body);
            })
            .await;

        let result = poll_public_api(&client(&server), &ids(&["1"]), &tracked("1", &["old"])).await;

        follow_up.assert_calls_async(1).await;
        assert!(result.per_app["1"].builds.is_none());
        assert!(result.per_app["1"].versions.is_some());
    }
}

#[tokio::test]
async fn follow_ups_are_split_and_bounded() {
    let server = MockServer::start_async().await;
    let reads = serve(&server, "/v1/builds", 200, list(vec![])).await;
    let many = |count: usize| (0..count).map(|n| format!("b{n}")).collect::<Vec<_>>();
    let most = BUILD_LIMIT * MAX_FOLLOW_UPS;
    assert!(
        fetch_builds(&client(&server), "1", &many(most))
            .await
            .is_ok()
    );
    reads.assert_calls_async(1 + MAX_FOLLOW_UPS).await;
    assert!(
        fetch_builds(&client(&server), "1", &many(most + 1))
            .await
            .is_err()
    );
    reads.assert_calls_async(2 + MAX_FOLLOW_UPS).await;
}

#[tokio::test]
async fn a_rejected_key_or_rate_limit_stops_the_poll() {
    for status in [401, 429] {
        let server = MockServer::start_async().await;
        serve(&server, "/v1/apps/1/appStoreVersions", status, json!({})).await;
        empty_app(&server, "1").await;
        serve(&server, "/v1/builds", 200, list(vec![])).await;
        let second = serve(&server, "/v1/apps/2", 200, json!({"data":app("2")})).await;

        let result = poll_public_api(&client(&server), &ids(&["1", "2"]), &BTreeMap::new()).await;

        // What was read completely before the stop is still used.
        assert!(result.per_app["1"].versions.is_none());
        assert!(result.per_app["1"].submissions.is_some());
        assert_eq!(result.apps.len(), 1);
        second.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn an_unreadable_app_list_polls_nothing() {
    for body in [
        json!({}),
        list(vec![json!({"type":"apps","id":"../2"})]),
        list(vec![json!({"type":"builds","id":"1"})]),
        json!({"data":[app("1")],"links":{"next":"/v1/builds"}}),
    ] {
        let server = MockServer::start_async().await;
        serve(&server, "/v1/apps", 200, body).await;
        let result = poll_public_api(&client(&server), &[], &BTreeMap::new()).await;
        assert!(result.apps.is_empty() && result.per_app.is_empty());
    }
}

#[tokio::test]
async fn a_slow_domain_times_out_alone() {
    let server = MockServer::start_async().await;
    empty_app(&server, "1").await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/builds");
            then.status(200)
                .delay(Duration::from_secs(8))
                .json_body(list(vec![]));
        })
        .await;

    let limit = Duration::from_secs(3);
    let result = poll_within(&client(&server), &ids(&["1"]), &BTreeMap::new(), limit).await;

    let poll = &result.per_app["1"];
    assert!(poll.builds.is_none());
    assert!(poll.versions.is_some() && poll.submissions.is_some());
}
