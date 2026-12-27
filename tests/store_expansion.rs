//! Offline contract tests of the storefront expansion tools.
use asc_mcp::{
    catalog,
    client::ApiClient,
    expansion::store::{enhance, handle, tools},
};
use httpmock::prelude::*;
use serde_json::{Value, json};

fn client(server: &MockServer) -> ApiClient {
    ApiClient::with_endpoint(&server.base_url()).unwrap()
}

/// Runs one call against a mock that only accepts the exact request.
async fn exact(name: &str, args: Value, method: httpmock::Method, path: &str, body: Value) {
    let server = MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            let when = when.method(method).path(path);
            if !body.is_null() {
                when.json_body(body);
            }
            then.status(200).json_body(json!({"data": {"id": "ok"}}));
        })
        .await;
    let result = handle(&client(&server), name, &args).await.unwrap();
    assert_eq!(result.unwrap()["data"]["id"], "ok", "{name}");
    mock.assert_calls_async(1).await;
}

/// The call must fail without sending anything.
async fn rejected(name: &str, args: Value) -> String {
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.path_includes("/");
            then.status(200).json_body(json!({}));
        })
        .await;
    let error = handle(&client(&server), name, &args)
        .await
        .expect_err(&format!("{name} accepted {args}"));
    any.assert_calls_async(0).await;
    error.to_string()
}

fn rel(kind: &str, id: &str) -> Value {
    json!({"data": {"type": kind, "id": id}})
}

#[test]
fn descriptors_are_new_strict_and_annotated() {
    let tools = tools();
    assert_eq!(tools.len(), 7);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(catalog::find(name).is_none(), "{name} collides");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(tool["annotations"]["readOnlyHint"].is_boolean());
        assert!(tool["annotations"]["destructiveHint"].is_boolean());
    }
}

#[test]
fn enhance_only_adds_optional_arguments() {
    let mut enhanced = catalog::tools();
    enhance(&mut enhanced);
    enhance(&mut enhanced);
    let changed: Vec<_> = enhanced
        .iter()
        .zip(catalog::catalogue())
        .filter(|(new, old)| new != old)
        .map(|(new, old)| {
            assert_eq!(
                new["inputSchema"]["required"],
                old["inputSchema"]["required"]
            );
            let old_properties = old["inputSchema"]["properties"].as_object().unwrap();
            for (key, value) in old_properties {
                assert_eq!(&new["inputSchema"]["properties"][key], value);
            }
            new["name"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(changed.len(), 6, "{changed:?}");
    let item = enhanced
        .iter()
        .find(|t| t["name"] == "add_review_submission_item")
        .unwrap();
    let description = item["description"].as_str().unwrap();
    assert_eq!(
        description.matches("background_asset_version_id").count(),
        1
    );
}

#[tokio::test]
async fn media_tools_send_schema_shaped_requests() {
    exact(
        "create_preview_set",
        json!({"localization_id": "loc-1", "preview_type": "IPHONE_67"}),
        POST,
        "/v1/appPreviewSets",
        json!({"data": {"type": "appPreviewSets", "attributes": {"previewType": "IPHONE_67"},
            "relationships": {"appStoreVersionLocalization": rel("appStoreVersionLocalizations", "loc-1")}}}),
    )
    .await;
    exact(
        "delete_screenshot_set",
        json!({"screenshot_set_id": "set-1"}),
        DELETE,
        "/v1/appScreenshotSets/set-1",
        Value::Null,
    )
    .await;
    rejected(
        "create_preview_set",
        json!({"localization_id": "loc-1", "preview_type": "APP_IPHONE_67"}),
    )
    .await;
    rejected(
        "delete_screenshot_set",
        json!({"screenshot_set_id": "../apps"}),
    )
    .await;
    rejected(
        "delete_screenshot_set",
        json!({"screenshot_set_id": "set-1", "extra": 1}),
    )
    .await;
}

#[tokio::test]
async fn reorder_requires_every_current_screenshot() {
    let server = MockServer::start_async().await;
    let path = "/v1/appScreenshotSets/set-1/relationships/appScreenshots";
    let read = server
        .mock_async(|when, then| {
            when.method(GET).path(path).query_param("limit", "200");
            then.status(200).json_body(json!({"data": [
                {"type": "appScreenshots", "id": "a"}, {"type": "appScreenshots", "id": "b"}]}));
        })
        .await;
    let write = server
        .mock_async(|when, then| {
            when.method(PATCH).path(path).json_body(json!({"data": [
                {"type": "appScreenshots", "id": "b"}, {"type": "appScreenshots", "id": "a"}]}));
            then.status(204);
        })
        .await;
    let client = client(&server);
    for ids in [json!(["a"]), json!(["a", "c"]), json!(["a", "b", "c"])] {
        let args = json!({"screenshot_set_id": "set-1", "screenshot_ids": ids});
        assert!(handle(&client, "reorder_screenshots", &args).await.is_err());
    }
    write.assert_calls_async(0).await;
    let args = json!({"screenshot_set_id": "set-1", "screenshot_ids": ["b", "a"]});
    let result = handle(&client, "reorder_screenshots", &args).await.unwrap();
    assert_eq!(result.unwrap()["status"], "success");
    write.assert_calls_async(1).await;
    read.assert_calls_async(4).await;
    rejected(
        "reorder_screenshots",
        json!({"screenshot_set_id": "set-1", "screenshot_ids": ["a", "a"]}),
    )
    .await;
}

#[tokio::test]
async fn review_items_list_and_update() {
    let server = MockServer::start_async().await;
    let list = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/reviewSubmissions/sub-1/items")
                .query_param("limit", "50")
                .query_param("include", "appStoreVersion,backgroundAssetVersion");
            then.status(200).json_body(json!({"data": []}));
        })
        .await;
    let args = json!({"review_submission_id": "sub-1", "limit": 50,
        "include": ["appStoreVersion", "backgroundAssetVersion"]});
    handle(&client(&server), "list_review_submission_items", &args)
        .await
        .unwrap()
        .unwrap();
    list.assert_calls_async(1).await;
    let other = format!("{}/v1/reviewSubmissions/other/items", server.base_url());
    for bad in [
        json!({"review_submission_id": "sub-1", "cursor": other}),
        json!({"review_submission_id": "sub-1", "cursor": "https://example.com/v1/reviewSubmissions/sub-1/items"}),
        json!({"review_submission_id": "sub-1", "limit": 201}),
    ] {
        rejected("list_review_submission_items", bad).await;
    }
    exact(
        "update_review_submission_item",
        json!({"item_id": "eyJh/IjoiYiJ9=", "removed": true}),
        PATCH,
        "/v1/reviewSubmissionItems/eyJh%2FIjoiYiJ9%3D",
        json!({"data": {"type": "reviewSubmissionItems", "id": "eyJh/IjoiYiJ9=",
            "attributes": {"removed": true}}}),
    )
    .await;
    for bad in [
        json!({"item_id": "abc"}),
        json!({"item_id": "a..b", "resolved": true}),
        json!({"item_id": ".", "resolved": true}),
        json!({"item_id": "a b", "resolved": true}),
        json!({"item_id": "abc", "resolved": "yes"}),
    ] {
        rejected("update_review_submission_item", bad).await;
    }
}

#[tokio::test]
async fn app_and_category_changes() {
    exact(
        "update_app",
        json!({"app_id": "1", "primary_locale": "ja", "bundle_id": "com.example.app"}),
        PATCH,
        "/v1/apps/1",
        json!({"data": {"type": "apps", "id": "1",
            "attributes": {"primaryLocale": "ja", "bundleId": "com.example.app"}}}),
    )
    .await;
    exact(
        "update_app_info",
        json!({"app_info_id": "info", "primary_subcategory_one_id": "GAMES_ACTION"}),
        PATCH,
        "/v1/appInfos/info",
        json!({"data": {"type": "appInfos", "id": "info", "relationships": {
            "primarySubcategoryOne": rel("appCategories", "GAMES_ACTION")}}}),
    )
    .await;
    exact(
        "update_app_info_categories",
        json!({"app_info_id": "info", "primary_category_id": "GAMES",
            "secondary_subcategory_two_id": "X"}),
        PATCH,
        "/v1/appInfos/info",
        json!({"data": {"type": "appInfos", "id": "info", "relationships": {
            "primaryCategory": rel("appCategories", "GAMES"),
            "secondarySubcategoryTwo": rel("appCategories", "X")}}}),
    )
    .await;
    rejected("update_app", json!({"app_id": "1"})).await;
    rejected("update_app_info", json!({"app_info_id": "info"})).await;
}

#[tokio::test]
async fn scheduled_release_fields() {
    let date = "2027-01-15T09:00:00+09:00";
    exact(
        "create_app_store_version",
        json!({"app_id": "1", "platform": "IOS", "version_string": "2.0",
            "release_type": "SCHEDULED", "earliest_release_date": date}),
        POST,
        "/v1/appStoreVersions",
        json!({"data": {"type": "appStoreVersions",
            "attributes": {"platform": "IOS", "versionString": "2.0",
                "releaseType": "SCHEDULED", "earliestReleaseDate": date},
            "relationships": {"app": rel("apps", "1")}}}),
    )
    .await;
    exact(
        "update_app_store_version",
        json!({"version_id": "v", "earliest_release_date": date, "uses_idfa": false}),
        PATCH,
        "/v1/appStoreVersions/v",
        json!({"data": {"type": "appStoreVersions", "id": "v",
            "attributes": {"earliestReleaseDate": date, "usesIdfa": false}}}),
    )
    .await;
    for (name, args) in [
        (
            "create_app_store_version",
            json!({"app_id": "1", "platform": "IOS", "version_string": "2.0",
                "earliest_release_date": date}),
        ),
        (
            "update_app_store_version",
            json!({"version_id": "v", "release_type": "MANUAL", "earliest_release_date": date}),
        ),
        (
            "update_app_store_version",
            json!({"version_id": "v", "earliest_release_date": "2027-01-15"}),
        ),
        (
            "update_app_store_version",
            json!({"version_id": "v", "uses_idfa": true, "typo": 1}),
        ),
    ] {
        rejected(name, args).await;
    }
    let error = rejected(
        "update_app_store_version",
        json!({"version_id": "v", "build_id": "b"}),
    )
    .await;
    assert!(error.contains("set_app_store_version_build"));
}

#[tokio::test]
async fn background_asset_review_item() {
    exact(
        "add_review_submission_item",
        json!({"review_submission_id": "sub", "background_asset_version_id": "bav"}),
        POST,
        "/v1/reviewSubmissionItems",
        json!({"data": {"type": "reviewSubmissionItems", "relationships": {
            "reviewSubmission": rel("reviewSubmissions", "sub"),
            "backgroundAssetVersion": rel("backgroundAssetVersions", "bav")}}}),
    )
    .await;
    rejected(
        "add_review_submission_item",
        json!({"review_submission_id": "sub", "background_asset_version_id": "bav",
            "app_store_version_id": "v"}),
    )
    .await;
    rejected(
        "add_review_submission_item",
        json!({"background_asset_version_id": "bav"}),
    )
    .await;
}

#[tokio::test]
async fn visible_apps_for_users_and_invitations() {
    let apps = json!({"data": [{"type": "apps", "id": "1"}, {"type": "apps", "id": "2"}]});
    exact(
        "update_user",
        json!({"user_id": "u", "visible_app_ids": ["1", "2"]}),
        PATCH,
        "/v1/users/u",
        json!({"data": {"type": "users", "id": "u",
            "attributes": {"allAppsVisible": false},
            "relationships": {"visibleApps": apps}}}),
    )
    .await;
    exact(
        "create_user_invitation",
        json!({"email": "a@example.com", "first_name": "A", "last_name": "B",
            "roles": ["DEVELOPER"], "visible_app_ids": ["1", "2"]}),
        POST,
        "/v1/userInvitations",
        json!({"data": {"type": "userInvitations",
            "attributes": {"email": "a@example.com", "firstName": "A", "lastName": "B",
                "roles": ["DEVELOPER"], "allAppsVisible": false},
            "relationships": {"visibleApps": apps}}}),
    )
    .await;
    for bad in [
        json!({"user_id": "u", "visible_app_ids": []}),
        json!({"user_id": "u", "visible_app_ids": ["1"], "all_apps_visible": true}),
        json!({"user_id": "u", "visible_app_ids": ["1/2"]}),
    ] {
        rejected("update_user", bad).await;
    }
}

#[tokio::test]
async fn legacy_calls_fall_through() {
    let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
    for (name, args) in [
        (
            "update_app_store_version",
            json!({"version_id": "v", "copyright": "c"}),
        ),
        (
            "update_user",
            json!({"user_id": "u", "visible_app_ids": null}),
        ),
        (
            "add_review_submission_item",
            json!({"review_submission_id": "s", "app_event_id": "e"}),
        ),
        ("list_apps", json!({})),
    ] {
        assert!(
            handle(&client, name, &args).await.unwrap().is_none(),
            "{name}"
        );
    }
}
