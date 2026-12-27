//! C1 acceptance flow on a mock server, mixing new and existing tools the way
//! the dispatcher does, plus screenshot upload failure handling.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

async fn run(client: &ApiClient, name: &str, args: Value) -> Result<Value> {
    match handle(client, name, &args).await? {
        Some(value) => Ok(value),
        None => crate::api_tools::call(client, name, &args).await,
    }
}
async fn created(server: &MockServer, path: &str, body: Value, id: &str) {
    server
        .mock_async(|when, then| {
            when.method(POST).path(path).json_body(body);
            then.status(201).json_body(json!({"data":{"id":id}}));
        })
        .await;
}
fn to(kind: &str, id: &str) -> Value {
    json!({"data":{"type":kind,"id":id}})
}
async fn reservation(server: &MockServer, resource: &str, relation: Value, upload: String) {
    server
        .mock_async(|when, then| {
            when.method(POST).path(format!("/v1/{resource}")).json_body(json!({"data":{"type":resource,
                "attributes":{"fileName":"paywall.png","fileSize":PNG.len()},"relationships":relation}}));
            then.status(201).json_body(json!({"data":{"id":"shot","attributes":{"uploadOperations":[
                {"method":"PUT","url":upload,"offset":0,"length":PNG.len(),"requestHeaders":[{"name":"Content-Type","value":"image/png"}]}]}}}));
        })
        .await;
}

#[tokio::test]
async fn sets_up_a_subscription_and_attaches_it_for_review() {
    let server = MockServer::start_async().await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    created(&server, "/v1/subscriptionGroups", json!({"data":{"type":"subscriptionGroups","attributes":{"referenceName":"Pro"},"relationships":{"app":to("apps","app")}}}), "group").await;
    let group = run(
        &client,
        "create_subscription_group",
        json!({"app_id":"app","reference_name":"Pro"}),
    )
    .await
    .unwrap();
    created(&server, "/v1/subscriptions", json!({"data":{"type":"subscriptions","attributes":{"name":"Monthly","productId":"com.example.pro","subscriptionPeriod":"ONE_MONTH","groupLevel":1},"relationships":{"group":to("subscriptionGroups","group")}}}), "sub").await;
    let subscription = run(&client, "create_subscription", json!({"group_id":group["data"]["id"],"name":"Monthly","product_id":"com.example.pro","subscription_period":"ONE_MONTH","group_level":1})).await.unwrap();
    let id = subscription["data"]["id"].clone();
    created(&server, "/v1/subscriptionVersions", json!({"data":{"type":"subscriptionVersions","relationships":{"subscription":to("subscriptions","sub")}}}), "version").await;
    let version = run(
        &client,
        "create_subscription_version",
        json!({ "subscription_id": id }),
    )
    .await
    .unwrap()["data"]["id"]
        .clone();
    let localization = server
        .mock_async(|when, then| {
            when.method(POST).path("/v2/subscriptionLocalizations");
            then.status(201).json_body(json!({"data":{"id":"loc"}}));
        })
        .await;
    run(
        &client,
        "create_subscription_localization",
        json!({"version_id":version,"locale":"en-US","name":"Pro"}),
    )
    .await
    .unwrap();
    localization.assert_async().await;

    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/sub");
            then.status(200).json_body(json!({"data":{"id":"sub","attributes":{"name":"Monthly","productId":"com.example.pro","state":"MISSING_METADATA"}}}));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/sub/pricePoints");
            then.status(200).json_body(json!({"data":[{"type":"subscriptionPricePoints","id":"pp","attributes":{"customerPrice":"4.99"},"relationships":{"territory":to("territories","USA")}}],
                "included":[{"type":"territories","id":"USA","attributes":{"currency":"USD"}}]}));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/sub/prices");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    created(&server, "/v1/subscriptionPrices", json!({"data":{"type":"subscriptionPrices","attributes":{},"relationships":{"subscription":to("subscriptions","sub"),"territory":to("territories","USA"),"subscriptionPricePoint":to("subscriptionPricePoints","pp")}}}), "price").await;
    let mut prices =
        json!({"subscription_id":id,"prices":[{"territory_id":"USA","price_point_id":"pp"}]});
    let preview = run(&client, "set_subscription_prices", prices.clone())
        .await
        .unwrap();
    prices["dry_run"] = json!(false);
    prices["confirmation_token"] = preview["confirmation_token"].clone();
    let applied = run(&client, "set_subscription_prices", prices)
        .await
        .unwrap();
    assert_eq!(applied["status"], "applied");

    let storage = server
        .mock_async(|when, then| {
            when.method(PUT)
                .path("/storage")
                .header("content-type", "image/png")
                .header_missing("authorization");
            then.status(200);
        })
        .await;
    reservation(
        &server,
        "subscriptionAppStoreReviewScreenshots",
        json!({"subscription":to("subscriptions","sub")}),
        server.url("/storage"),
    )
    .await;
    server
        .mock_async(|when, then| {
            when.method(PATCH).path("/v1/subscriptionAppStoreReviewScreenshots/shot").json_body(json!({"data":{"type":"subscriptionAppStoreReviewScreenshots","id":"shot",
                "attributes":{"uploaded":true,"sourceFileChecksum":format!("{:x}", md5::compute(PNG))}}}));
            then.status(200).json_body(json!({"data":{"id":"shot","attributes":{"assetDeliveryState":{"state":"UPLOAD_COMPLETE"},"uploadOperations":[{"url":"https://secret"}]}}}));
        })
        .await;
    let uploaded = run(&client, "upload_subscription_review_screenshot", json!({"subscription_id":id,"file_name":"paywall.png","file_data_base64":STANDARD.encode(PNG)})).await.unwrap();
    storage.assert_async().await;
    assert_eq!(uploaded["asset_delivery_state"]["state"], "UPLOAD_COMPLETE");
    assert!(!uploaded.to_string().contains("secret"));

    created(&server, "/v1/reviewSubmissionItems", json!({"data":{"type":"reviewSubmissionItems","relationships":{"reviewSubmission":to("reviewSubmissions","review"),"subscriptionVersion":to("subscriptionVersions","version")}}}), "item").await;
    let item = run(
        &client,
        "add_review_submission_item",
        json!({"review_submission_id":"review","subscription_version_id":version}),
    )
    .await
    .unwrap();
    assert_eq!(item["data"]["id"], "item");
}
#[tokio::test]
async fn failed_storage_upload_is_not_committed_and_hides_the_signed_url() {
    let server = MockServer::start_async().await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let args =
        json!({"iap_id":"iap","file_name":"paywall.png","file_data_base64":STANDARD.encode(PNG)});
    let commit = server
        .mock_async(|when, then| {
            when.method(PATCH);
            then.status(200).json_body(json!({}));
        })
        .await;
    let storage = server
        .mock_async(|when, then| {
            when.method(PUT).path("/storage");
            then.status(403);
        })
        .await;
    let relation = json!({"inAppPurchaseV2":to("inAppPurchases","iap")});
    let resource = "inAppPurchaseAppStoreReviewScreenshots";
    reservation(
        &server,
        resource,
        relation.clone(),
        server.url("/storage?signature=secret"),
    )
    .await;
    let name = "upload_in_app_purchase_review_screenshot";
    let error = run(&client, name, args.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("screenshot shot was reserved"), "{error}");
    assert!(error.contains("delete_in_app_purchase_review_screenshot"));
    assert!(!error.contains("secret"));
    assert_eq!(storage.calls_async().await, 1);

    let other = MockServer::start_async().await;
    let client = ApiClient::with_endpoint(&other.base_url()).unwrap();
    reservation(
        &other,
        resource,
        relation,
        "https://evil.example/x?signature=secret".into(),
    )
    .await;
    let error = run(&client, name, args).await.unwrap_err().to_string();
    assert!(error.contains("not an Apple HTTPS"), "{error}");
    assert!(!error.contains("secret"));
    assert_eq!(commit.calls_async().await, 0);
}
