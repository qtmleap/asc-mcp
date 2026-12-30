//! Queries, page links, collection bounds and resource projection.
use super::*;

#[test]
fn next_links_stay_in_their_collection() {
    let path = "/v1/apps/1/appStoreVersions";
    let next = |link: Value| next_page(&json!({"links":{"next":link}}), path);
    assert_eq!(next_page(&json!({}), path).unwrap(), None);
    assert_eq!(next(Value::Null).unwrap(), None);
    let good = format!("https://api.appstoreconnect.apple.com{path}?cursor=a");
    assert_eq!(next(json!(good)).unwrap(), Some(good));
    for bad in [
        json!("/v1/apps/2/appStoreVersions?cursor=a"),
        json!("/v1/apps/1/../2/appStoreVersions?cursor=a"),
        json!(""),
        json!(7),
    ] {
        assert!(next(bad.clone()).is_err(), "{bad}");
    }
    assert!(next_page(&json!({"links":[]}), path).is_err());
}

#[test]
fn unreadable_or_foreign_resources_are_errors() {
    let page = |row: Value| list(vec![row]);
    assert!(build_snaps(&page(build("b", "1")), "1").is_ok());
    assert!(build_snaps(&page(build("b", "2")), "1").is_err());
    for (pointer, value) in [
        ("/type", json!("apps")),
        ("/id", json!("a,b")),
        ("/attributes/version", Value::Null),
        ("/attributes/processingState", json!("")),
        ("/attributes/expired", json!("no")),
        ("/attributes/uploadedDate", json!("yesterday")),
    ] {
        let mut row = build("b", "1");
        *row.pointer_mut(pointer).unwrap() = value;
        assert!(build_snaps(&page(row), "1").is_err(), "{pointer}");
    }
    // A link without its requested resource is a partial response.
    let mut row = build("b", "1");
    row["relationships"]["buildBetaDetail"] = json!({"data":{"type":"buildBetaDetails","id":"b"}});
    assert!(build_snaps(&page(row), "1").is_err());

    let mut row = version("v", "IN_REVIEW");
    assert!(version_snap(&row, "1").is_ok());
    row["attributes"]["appVersionState"] = Value::Null;
    assert!(version_snap(&row, "1").is_err());
    let row = json!({"type":"reviewSubmissions","id":"s","attributes":{"state":"NEW_STATE"}});
    assert_eq!(submission_snap(&row, "1").unwrap().state, "NEW_STATE");
}

#[test]
fn queries_match_the_api_specification() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/doc/references/apple-asc/openapi.oas.json"
    );
    let spec: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let check = |path: &str, name: &str, values: &str| {
        let parameters = spec["paths"][path]["get"]["parameters"].as_array().unwrap();
        let schema = &parameters.iter().find(|p| p["name"] == name).unwrap()["schema"];
        if let Some(maximum) = schema["maximum"].as_u64() {
            assert!(values.parse::<u64>().unwrap() <= maximum, "{path} {name}");
        }
        if let Some(allowed) = schema["items"]["enum"].as_array() {
            for value in values.split(',') {
                assert!(allowed.contains(&json!(value)), "{path} {name}={value}");
            }
        }
    };
    check(APPS, "limit", "200");
    check("/v1/apps/{id}/appStoreVersions", "limit", "200");
    let submissions = "/v1/apps/{id}/reviewSubmissions";
    check(submissions, "limit", "200");
    check(submissions, "include", "appStoreVersionForReview");
    check(BUILDS, "filter[app]", "1");
    check(BUILDS, "filter[id]", "b1");
    check(BUILDS, "sort", "-uploadedDate");
    check(BUILDS, "include", BUILD_INCLUDE);
    check(BUILDS, "limit", &BUILD_LIMIT.to_string());
    let reviews = "/v1/apps/{id}/customerReviews";
    check(reviews, "sort", "-createdDate");
    check(reviews, "limit", &REVIEW_LIMIT.to_string());
}

#[test]
fn malformed_customer_reviews_are_skipped_unless_none_is_valid() {
    for (pointer, value) in [
        ("/type", json!("apps")),
        ("/id", json!("")),
        ("/attributes/rating", Value::Null),
        ("/attributes/rating", json!(0)),
        ("/attributes/rating", json!(6)),
        ("/attributes/rating", json!(261)),
        ("/attributes/rating", json!(4.5)),
        ("/attributes/rating", json!("5")),
        ("/attributes/title", json!(7)),
        ("/attributes/body", json!([])),
        ("/attributes/territory", json!({})),
        ("/attributes/createdDate", json!("yesterday")),
    ] {
        let mut row = review("bad");
        *row.pointer_mut(pointer).unwrap() = value;
        assert!(
            customer_review_snaps(&list(vec![row.clone()]), "1").is_err(),
            "{pointer}"
        );
        let found = customer_review_snaps(&list(vec![row, review("good")]), "1").unwrap();
        assert_eq!(found.len(), 1, "{pointer}");
        assert_eq!(found[0].id, "good", "{pointer}");
    }
    assert!(
        customer_review_snaps(&list(vec![]), "1")
            .unwrap()
            .is_empty()
    );
    assert!(customer_review_snaps(&json!({}), "1").is_err());

    // Everything except the ID and the rating may be missing.
    let bare = json!({"type":"customerReviews","id":"r","attributes":{"rating":1,"title":" "}});
    let found = customer_review_snaps(&list(vec![bare]), "1").unwrap();
    assert_eq!((found[0].rating, &found[0].title), (1, &None));
    assert_eq!(found[0].created_date, None);
}

#[test]
fn a_customer_review_of_another_app_rejects_the_page() {
    let owned = |app: &str| {
        let mut row = review("r2");
        row["relationships"] = json!({"app":{"data":{"type":"apps","id":app}}});
        list(vec![review("r1"), row])
    };
    assert_eq!(customer_review_snaps(&owned("1"), "1").unwrap().len(), 2);
    assert!(customer_review_snaps(&owned("2"), "1").is_err());
}

#[tokio::test]
async fn an_endless_collection_is_incomplete() {
    let server = MockServer::start_async().await;
    let path = "/v1/apps/1/appStoreVersions";
    let body = json!({"data":[],"links":{"next":format!("{path}?cursor=again")}});
    let pages = serve(&server, path, 200, body).await;
    assert!(fetch_versions(&client(&server), "1").await.is_err());
    pages.assert_calls_async(MAX_PAGES).await;
}

#[tokio::test]
async fn an_oversized_collection_is_incomplete() {
    let server = MockServer::start_async().await;
    let body = json!({"data":[],"meta":"x".repeat(MAX_COLLECTION_BYTES)});
    serve(&server, "/v1/apps/1/appStoreVersions", 200, body).await;
    assert!(fetch_versions(&client(&server), "1").await.is_err());
}
