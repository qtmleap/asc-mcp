//! `set_subscription_prices`: preview content, token binding, partial writes.
use super::*;

fn point(id: &str, territory: &str, price: &str) -> Value {
    json!({"type":"subscriptionPricePoints","id":id,"attributes":{"customerPrice":price},
        "relationships":{"territory":{"data":{"type":"territories","id":territory}}}})
}
fn row(point: &str, territory: &str, start: Value, preserved: bool) -> Value {
    json!({"type":"subscriptionPrices","id":format!("{point}-{start}"),"attributes":{"startDate":start,"preserved":preserved},
        "relationships":{"territory":{"data":{"type":"territories","id":territory}},"subscriptionPricePoint":{"data":{"type":"subscriptionPricePoints","id":point}}}})
}
/// USA 4.99 now (3.99 preserved, 5.99 scheduled); JPN 600; no price in FRA.
async fn apple(server: &MockServer) {
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/s");
            then.status(200).json_body(json!({"data":{"id":"s","attributes":{"name":"Pro","productId":"com.example.pro","state":"APPROVED"}}}));
        })
        .await;
    let next = server.url("/v1/subscriptions/s/pricePoints?cursor=2");
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/s/pricePoints").query_param_exists("filter[territory]");
            then.status(200).json_body(json!({"data":[point("us6","USA","6.99"),point("us5","USA","4.99"),point("us55","USA","5.99")],"links":{"next":next},
                "included":[{"type":"territories","id":"USA","attributes":{"currency":"USD"}}]}));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/s/pricePoints").query_param("cursor", "2");
            then.status(200).json_body(json!({"data":[point("jp4","JPN","400"),point("fr5","FRA","4.99")],
                "included":[{"type":"territories","id":"JPN","attributes":{"currency":"JPY"}},{"type":"territories","id":"FRA","attributes":{"currency":"EUR"}}]}));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/subscriptions/s/prices");
            then.status(200).json_body(json!({
                "data":[row("us4","USA",json!(null),true),row("us5","USA",json!("2020-01-01"),false),row("us55","USA",json!("2099-01-01"),false),row("jp6","JPN",json!(null),false)],
                "included":[point("us4","USA","3.99"),point("us5","USA","4.99"),point("us55","USA","5.99"),point("jp6","JPN","600")]}));
        })
        .await;
}
async fn set(client: &ApiClient, args: &Value) -> Result<Value> {
    Ok(handle(client, super::super::prices::NAME, args)
        .await?
        .unwrap())
}
fn confirmed(args: &Value, preview: &Value) -> Value {
    let mut args = args.clone();
    args["dry_run"] = json!(false);
    args["confirmation_token"] = preview["confirmation_token"].clone();
    args
}

#[tokio::test]
async fn preview_shows_each_effect_and_the_token_allows_one_exact_apply() {
    let server = MockServer::start_async().await;
    apple(&server).await;
    let post = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/subscriptionPrices");
            then.status(201).json_body(json!({"data":{"id":"new"}}));
        })
        .await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let args = json!({"subscription_id":"s","preserve_current_price":true,"prices":[
        {"territory_id":"USA","price_point_id":"us6"},{"territory_id":"FRA","price_point_id":"fr5"}]});
    let preview = set(&client, &args).await.unwrap();
    assert_eq!(post.calls_async().await, 0);
    assert_eq!(preview["status"], "preview");
    let usa = &preview["changes"][0];
    assert_eq!(usa["currency"], "USD");
    assert_eq!(usa["old_price"], "4.99");
    assert_eq!(usa["new_price"], "6.99");
    assert_eq!(
        usa["existing_subscribers"],
        "Existing subscribers keep their current price."
    );
    assert_eq!(
        usa["already_scheduled"],
        json!([{"start_date":"2099-01-01","price":"5.99"}])
    );
    let france = &preview["changes"][1];
    assert_eq!(france["change"], "INITIAL");
    assert_eq!(france["old_price"], Value::Null);
    assert_eq!(
        preview["requests"][0]["body"],
        json!({"data":{"type":"subscriptionPrices","attributes":{"preserveCurrentPrice":true},"relationships":{
            "subscription":{"data":{"type":"subscriptions","id":"s"}},"territory":{"data":{"type":"territories","id":"USA"}},
            "subscriptionPricePoint":{"data":{"type":"subscriptionPricePoints","id":"us6"}}}}})
    );
    // The token does not cover a different change.
    let mut other = confirmed(&args, &preview);
    other["preserve_current_price"] = json!(false);
    let error = set(&client, &other).await.unwrap_err().to_string();
    assert!(error.contains("does not match"), "{error}");
    assert_eq!(post.calls_async().await, 0);
    let apply = confirmed(&args, &preview);
    assert_eq!(set(&client, &apply).await.unwrap()["status"], "applied");
    assert_eq!(post.calls_async().await, 2);
    let error = set(&client, &apply).await.unwrap_err().to_string();
    assert!(error.contains("already used"), "{error}");
    assert_eq!(post.calls_async().await, 2);
}
#[tokio::test]
async fn subscriber_effect_must_be_explicit_and_possible() {
    let server = MockServer::start_async().await;
    apple(&server).await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let with = |place: &str, id: &str, preserve: Option<bool>| {
        let mut args =
            json!({"subscription_id":"s","prices":[{"territory_id":place,"price_point_id":id}]});
        if let Some(preserve) = preserve {
            args["preserve_current_price"] = json!(preserve);
        }
        args
    };
    for (args, expected) in [
        (with("USA", "us6", None), "goes up in USA"),
        (with("JPN", "jp4", Some(true)), "goes down in JPN"),
        (with("JPN", "us6", None), "not offered"),
    ] {
        let error = set(&client, &args).await.unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
    let down = set(&client, &with("JPN", "jp4", None)).await.unwrap();
    assert_eq!(down["changes"][0]["change"], "DECREASE");
    let same = set(&client, &with("USA", "us5", None)).await.unwrap();
    assert_eq!(same["status"], "no_changes");
    assert!(same.get("confirmation_token").is_none());
    // Without a token, dry_run=false is refused before any request.
    let mut bare = with("JPN", "jp4", None);
    bare["dry_run"] = json!(false);
    let error = set(&offline(), &bare).await.unwrap_err().to_string();
    assert!(error.contains("confirmation_token is required"), "{error}");
}
#[tokio::test]
async fn a_different_price_already_starting_that_day_is_a_conflict() {
    let server = MockServer::start_async().await;
    apple(&server).await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let on = |date: &str, id: &str| {
        json!({"subscription_id":"s","start_date":date,"preserve_current_price":false,
            "prices":[{"territory_id":"USA","price_point_id":id}]})
    };
    // 4.99 is today's price, but 5.99 is scheduled for this date.
    for id in ["us5", "us6"] {
        let result = set(&client, &on("2099-01-01", id)).await;
        let error = result.expect_err(id).to_string();
        assert!(
            error.contains("USA already has a different price (5.99) starting 2099-01-01"),
            "{error}"
        );
    }
    let same = set(&client, &on("2099-01-01", "us55")).await.unwrap();
    assert_eq!(same["status"], "no_changes");
    // Later than the scheduled price, 4.99 is a real decrease from 5.99.
    let later = set(&client, &on("2099-02-01", "us5")).await.unwrap();
    assert_eq!(later["changes"][0]["old_price"], "5.99");
    assert_eq!(later["changes"][0]["change"], "DECREASE");
}
#[tokio::test]
async fn a_failed_territory_stops_the_batch_and_is_reported() {
    for (status, outcome) in [(409, "rejected"), (500, "outcome uncertain")] {
        let server = MockServer::start_async().await;
        apple(&server).await;
        let ok = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/v1/subscriptionPrices")
                    .body_includes("us6");
                then.status(201).json_body(json!({"data":{"id":"new"}}));
            })
            .await;
        let bad = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/v1/subscriptionPrices")
                    .body_includes("fr5");
                then.status(status);
            })
            .await;
        let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
        let args = json!({"subscription_id":"s","preserve_current_price":false,"start_date":"2098-01-01","prices":[
            {"territory_id":"USA","price_point_id":"us6"},{"territory_id":"FRA","price_point_id":"fr5"}]});
        let preview = set(&client, &args).await.unwrap();
        let error = set(&client, &confirmed(&args, &preview)).await.unwrap_err();
        let (text, structured) = crate::api_error::public_error(&error);
        assert!(
            text.contains(&format!("price for FRA: {outcome}")),
            "{text}"
        );
        assert!(text.contains("Applied: USA. Not sent: none"), "{text}");
        assert!(structured.is_some());
        assert_eq!((ok.calls_async().await, bad.calls_async().await), (1, 1));
    }
}
