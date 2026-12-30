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

fn review(id: &str) -> Value {
    json!({"type":"customerReviews","id":id,"attributes":{
        "rating":4,"title":"Title","body":"Body","reviewerNickname":"NICKNAME",
        "createdDate":"2026-12-01T01:00:00-08:00","territory":"JPN"
    }})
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

    let result = poll_public_api(&client(&server), &[], &BTreeMap::new(), false).await;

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
    let result = poll_public_api(&client(&server), &configured, &BTreeMap::new(), false).await;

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

    let result = poll_public_api(&client(&server), &ids(&["1"]), &BTreeMap::new(), false).await;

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

        let result = poll_public_api(
            &client(&server),
            &ids(&["1"]),
            &tracked("1", &["old"]),
            false,
        )
        .await;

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

        let result =
            poll_public_api(&client(&server), &ids(&["1", "2"]), &BTreeMap::new(), false).await;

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
        let result = poll_public_api(&client(&server), &[], &BTreeMap::new(), false).await;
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
    let result = poll_within(
        &client(&server),
        &ids(&["1"]),
        &BTreeMap::new(),
        false,
        limit,
    )
    .await;

    let poll = &result.per_app["1"];
    assert!(poll.builds.is_none());
    assert!(poll.versions.is_some() && poll.submissions.is_some());
}

const REVIEWS: &str = "/v1/apps/1/customerReviews";

/// App 1 with every other domain readable, polled for customer reviews too.
async fn poll_with_reviews(server: &MockServer) -> ApiAppPoll {
    empty_app(server, "1").await;
    serve(server, "/v1/builds", 200, list(vec![])).await;
    let app_ids = ids(&["1"]);
    let mut result = poll_public_api(&client(server), &app_ids, &BTreeMap::new(), true).await;
    result.per_app.remove("1").unwrap()
}

/// One page of the review collection, selected by its cursor.
async fn review_page<'a>(
    server: &'a MockServer,
    cursor: Option<&str>,
    status: u16,
    rows: Vec<Value>,
    next: Option<&str>,
) -> httpmock::Mock<'a> {
    let next = next.map(|cursor| format!("{}{REVIEWS}?cursor={cursor}", server.base_url()));
    server
        .mock_async(|when, then| {
            let when = when.method(GET).path(REVIEWS);
            match cursor {
                Some(cursor) => when.query_param("cursor", cursor),
                None => when
                    .query_param_missing("cursor")
                    .query_param("sort", "-createdDate")
                    .query_param("limit", "50"),
            };
            then.status(status)
                .json_body(json!({"data":rows,"links":{"self":"x","next":next}}));
        })
        .await
}

fn review_ids(poll: &ApiAppPoll) -> Option<Vec<&str>> {
    let reviews = poll.customer_reviews.as_ref()?;
    Some(reviews.iter().map(|review| review.id.as_str()).collect())
}

#[tokio::test]
async fn customer_reviews_are_requested_only_when_enabled() {
    let server = MockServer::start_async().await;
    let reviews = review_page(&server, None, 200, vec![review("r1")], None).await;
    empty_app(&server, "1").await;
    serve(&server, "/v1/builds", 200, list(vec![])).await;

    let app_ids = ids(&["1"]);
    let result = poll_public_api(&client(&server), &app_ids, &BTreeMap::new(), false).await;
    assert_eq!(result.per_app["1"].customer_reviews, None);
    assert!(result.per_app["1"].versions.is_some());
    reviews.assert_calls_async(0).await;

    let poll = poll_with_reviews(&server).await;
    reviews.assert_calls_async(1).await;
    assert!(!poll.customer_reviews_saturated);
    assert_eq!(
        poll.customer_reviews.unwrap(),
        [CustomerReviewSnap {
            id: "r1".into(),
            rating: 4,
            title: Some("Title".into()),
            body: Some("Body".into()),
            territory: Some("JPN".into()),
            created_date: Some(TIME.into()),
        }]
    );
}

#[tokio::test]
async fn customer_reviews_stop_after_the_second_page() {
    let server = MockServer::start_async().await;
    let first = review_page(&server, None, 200, vec![review("r1")], Some("two")).await;
    let second = review_page(&server, Some("two"), 200, vec![review("r2")], Some("three")).await;
    let third = review_page(&server, Some("three"), 200, vec![review("r3")], None).await;

    let poll = poll_with_reviews(&server).await;

    assert_eq!(review_ids(&poll), Some(vec!["r1", "r2"]));
    assert!(poll.customer_reviews_saturated);
    first.assert_calls_async(1).await;
    second.assert_calls_async(1).await;
    third.assert_calls_async(0).await;
}

#[tokio::test]
async fn oversized_review_pages_are_cut_to_the_window() {
    let rows = |range: std::ops::Range<usize>| -> Vec<Value> {
        range.map(|i| review(&format!("r{i}"))).collect()
    };
    let size = REVIEW_WINDOW_SIZE;
    // (rows of the first page, rows of the second, reads of the second, kept, saturated)
    for (first, second, reads, kept, saturated) in [
        (size + 20, 5, 0, size, true),
        (size, 5, 0, size, true),
        (size - 10, 30, 1, size, true),
        (size - 10, 9, 1, size - 1, false),
    ] {
        let server = MockServer::start_async().await;
        review_page(&server, None, 200, rows(0..first), Some("two")).await;
        let page = rows(first..first + second);
        let next = review_page(&server, Some("two"), 200, page, None).await;

        let poll = poll_with_reviews(&server).await;

        next.assert_calls_async(reads).await;
        let expected: Vec<String> = (0..kept).map(|i| format!("r{i}")).collect();
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_eq!(review_ids(&poll), Some(expected));
        assert_eq!(poll.customer_reviews_saturated, saturated);
    }
}

#[tokio::test]
async fn skipped_and_repeated_reviews_still_fill_the_window() {
    let server = MockServer::start_async().await;
    let mut first: Vec<Value> = (0..REVIEW_LIMIT)
        .map(|i| review(&format!("r{i}")))
        .collect();
    first[0]["attributes"]["rating"] = json!(6);
    // The second page repeats the last review of the first one.
    let second = (REVIEW_LIMIT - 1..REVIEW_WINDOW_SIZE - 1)
        .map(|i| review(&format!("r{i}")))
        .collect();
    review_page(&server, None, 200, first, Some("two")).await;
    review_page(&server, Some("two"), 200, second, None).await;

    let poll = poll_with_reviews(&server).await;

    assert_eq!(review_ids(&poll).unwrap().len(), REVIEW_WINDOW_SIZE - 1);
    assert!(poll.customer_reviews_saturated);
}

#[tokio::test]
async fn a_review_page_link_to_another_collection_is_not_followed() {
    for path in ["/v1/apps/2/customerReviews", "/v1/apps/1/appStoreVersions"] {
        let server = MockServer::start_async().await;
        let next = format!("{}{path}?cursor=two", server.base_url());
        let body = json!({"data":[review("r1")],"links":{"self":"x","next":next}});
        serve(&server, REVIEWS, 200, body).await;
        let foreign = server
            .mock_async(|when, then| {
                when.method(GET).path(path).query_param("cursor", "two");
                then.status(200).json_body(list(vec![review("r2")]));
            })
            .await;

        let poll = poll_with_reviews(&server).await;

        foreign.assert_calls_async(0).await;
        assert_eq!(poll.customer_reviews, None);
        assert!(!poll.customer_reviews_saturated && poll.versions.is_some());
    }
}

#[tokio::test]
async fn a_malformed_customer_review_is_skipped_but_not_a_malformed_page() {
    let mut malformed = review("bad");
    malformed["attributes"]["rating"] = json!(6);
    for (rows, expected) in [
        (vec![], Some(vec![])),
        (vec![malformed.clone(), review("r1")], Some(vec!["r1"])),
        (vec![malformed], None),
    ] {
        let server = MockServer::start_async().await;
        review_page(&server, None, 200, rows, None).await;
        let poll = poll_with_reviews(&server).await;
        assert_eq!(review_ids(&poll), expected);
        assert!(poll.versions.is_some() && poll.builds.is_some());
    }
}

#[tokio::test]
async fn a_failed_second_review_page_drops_only_the_reviews() {
    let server = MockServer::start_async().await;
    review_page(&server, None, 200, vec![review("r1")], Some("two")).await;
    let second = review_page(&server, Some("two"), 403, vec![], None).await;

    let poll = poll_with_reviews(&server).await;

    second.assert_calls_async(1).await;
    assert_eq!(poll.customer_reviews, None);
    assert!(poll.versions.is_some() && poll.submissions.is_some() && poll.builds.is_some());
}

#[tokio::test]
async fn a_review_request_refused_for_every_app_stops_the_poll() {
    for (status, halts) in [(401, true), (429, true), (403, false)] {
        let server = MockServer::start_async().await;
        review_page(&server, None, status, vec![], None).await;
        empty_app(&server, "1").await;
        serve(&server, "/v1/builds", 200, list(vec![])).await;
        let second = serve(&server, "/v1/apps/2", 200, json!({"data":app("2")})).await;

        let app_ids = ids(&["1", "2"]);
        let result = poll_public_api(&client(&server), &app_ids, &BTreeMap::new(), true).await;

        assert_eq!(result.per_app["1"].customer_reviews, None);
        assert!(result.per_app["1"].versions.is_some());
        second.assert_calls_async(usize::from(!halts)).await;
    }
}
