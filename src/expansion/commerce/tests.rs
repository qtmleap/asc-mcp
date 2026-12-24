//! Offline tests: descriptors, request bodies and local refusals.
use super::*;
use httpmock::prelude::*;
use std::collections::HashSet;

mod flow;
mod prices;

fn offline() -> ApiClient {
    // Nothing listens here, so any request would surface as a transport error.
    ApiClient::with_endpoint("http://127.0.0.1:1").unwrap()
}
fn build(name: &str, args: Value) -> Result<spec::Request> {
    match table::all().find(|t| t.name == name) {
        Some(tool) => spec::build(tool, &args),
        None => offers::build(name, &args),
    }
}
fn body(name: &str, args: Value) -> Value {
    build(name, args).unwrap().body.unwrap()
}

#[test]
fn descriptors_are_unique_closed_and_annotated() {
    let mut names: HashSet<String> = crate::catalog::catalogue()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    let tools = tools();
    assert_eq!(tools.len(), 35);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(names.insert(name.into()), "{name} collides");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false, "{name}");
        for key in schema["required"].as_array().unwrap() {
            let property = &schema["properties"][key.as_str().unwrap()];
            assert!(property.is_object(), "{name}.{key}");
        }
        let read = name.starts_with("get_") || name.starts_with("list_");
        assert_eq!(tool["annotations"]["readOnlyHint"], read, "{name}");
        if !read {
            let replaces = ["update_", "delete_", "set_"]
                .iter()
                .any(|p| name.starts_with(p));
            assert_eq!(tool["annotations"]["destructiveHint"], replaces, "{name}");
        }
    }
}
#[test]
fn enhance_only_extends_descriptions() {
    let before = crate::catalog::tools();
    let mut once = before.clone();
    enhance(&mut once);
    let mut twice = once.clone();
    enhance(&mut twice);
    assert_eq!(once, twice);
    let mut changed = 0;
    for (old, new) in before.iter().zip(&once) {
        changed += usize::from(old != new);
        let mut stripped = new.clone();
        stripped["description"] = old["description"].clone();
        assert_eq!(&stripped, old);
    }
    assert_eq!(changed, POINTERS.len());
    // Every tool a description points to exists.
    let known: HashSet<String> = before
        .iter()
        .chain(&tools())
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool in once.iter().chain(&tools()) {
        let text = tool["description"].as_str().unwrap();
        for word in text.split(|c: char| !c.is_ascii_lowercase() && c != '_') {
            let verb = word.split('_').next().unwrap();
            if word.contains("_subscription_")
                && ["get", "list", "create", "set", "upload", "delete"].contains(&verb)
            {
                assert!(known.contains(word), "{} mentions {word}", tool["name"]);
            }
        }
    }
}
#[test]
fn single_request_tools_compile_to_apple_shapes() {
    let update = build(
        "update_subscription",
        json!({"subscription_id":"s1","group_level":2,"family_sharable":false}),
    )
    .unwrap();
    assert_eq!(update.method, "PATCH");
    assert_eq!(update.path, "/v1/subscriptions/s1");
    assert_eq!(
        update.body.unwrap(),
        json!({"data":{"type":"subscriptions","id":"s1","attributes":{"groupLevel":2,"familySharable":false}}})
    );
    let delete = build("delete_subscription_price", json!({"price_id":"p="})).unwrap();
    assert_eq!(
        (delete.method, delete.path.as_str(), delete.body),
        ("DELETE", "/v1/subscriptionPrices/p%3D", None)
    );
    assert_eq!(
        body(
            "update_subscription_grace_period",
            json!({"grace_period_id":"g","opt_in":true,"duration":"SIXTEEN_DAYS","renewal_type":"ALL_RENEWALS"})
        ),
        json!({"data":{"type":"subscriptionGracePeriods","id":"g","attributes":{"optIn":true,"duration":"SIXTEEN_DAYS","renewalType":"ALL_RENEWALS"}}})
    );
    assert_eq!(
        body(
            "create_subscription_offer_code_one_time_use_code",
            json!({"offer_code_id":"o","number_of_codes":5,"expiration_date":"2027-01-31","environment":"SANDBOX"})
        ),
        json!({"data":{"type":"subscriptionOfferCodeOneTimeUseCodes","attributes":{"numberOfCodes":5,"expirationDate":"2027-01-31","environment":"SANDBOX"},
            "relationships":{"offerCode":{"data":{"type":"subscriptionOfferCodes","id":"o"}}}}})
    );
    assert_eq!(
        body(
            "create_subscription_offer_code_custom_code",
            json!({"offer_code_id":"o","custom_code":"SPRING","number_of_codes":5})
        ),
        json!({"data":{"type":"subscriptionOfferCodeCustomCodes","attributes":{"customCode":"SPRING","numberOfCodes":5},
            "relationships":{"offerCode":{"data":{"type":"subscriptionOfferCodes","id":"o"}}}}})
    );
    let list = build(
        "list_subscription_prices",
        json!({"subscription_id":"s","territory_ids":["USA","JPN"],"plan_type":"MONTHLY","limit":5}),
    )
    .unwrap();
    assert_eq!(list.path, "/v1/subscriptions/s/prices");
    for pair in [
        ("filter[territory]", "USA,JPN"),
        ("filter[planType]", "MONTHLY"),
        ("limit", "5"),
        ("include", "territory,subscriptionPricePoint"),
    ] {
        assert!(list.query.contains(&(pair.0.into(), pair.1.into())));
    }
}
#[test]
fn offers_compile_to_apple_shapes() {
    assert_eq!(
        body(
            "create_subscription_introductory_offer",
            json!({"subscription_id":"s","offer_mode":"PAY_UP_FRONT","duration":"ONE_MONTH","number_of_periods":1,
                "territory_id":"USA","price_point_id":"pp","start_date":"2027-01-01","end_date":"2027-02-01"})
        ),
        json!({"data":{"type":"subscriptionIntroductoryOffers",
            "attributes":{"offerMode":"PAY_UP_FRONT","duration":"ONE_MONTH","numberOfPeriods":1,"startDate":"2027-01-01","endDate":"2027-02-01"},
            "relationships":{"subscription":{"data":{"type":"subscriptions","id":"s"}},"territory":{"data":{"type":"territories","id":"USA"}},
                "subscriptionPricePoint":{"data":{"type":"subscriptionPricePoints","id":"pp"}}}}})
    );
    let prices = json!([{"territory_id":"USA","price_point_id":"pp"}]);
    let included = json!([{"type":"subscriptionPromotionalOfferPrices","id":"${price-0}","relationships":{
        "territory":{"data":{"type":"territories","id":"USA"}},"subscriptionPricePoint":{"data":{"type":"subscriptionPricePoints","id":"pp"}}}}]);
    let reference =
        json!({"data":[{"type":"subscriptionPromotionalOfferPrices","id":"${price-0}"}]});
    assert_eq!(
        body(
            "create_subscription_promotional_offer",
            json!({"subscription_id":"s","name":"Back","offer_code":"back1","offer_mode":"PAY_AS_YOU_GO","duration":"ONE_MONTH","number_of_periods":3,"prices":prices})
        ),
        json!({"data":{"type":"subscriptionPromotionalOffers",
            "attributes":{"name":"Back","offerCode":"back1","offerMode":"PAY_AS_YOU_GO","duration":"ONE_MONTH","numberOfPeriods":3},
            "relationships":{"subscription":{"data":{"type":"subscriptions","id":"s"}},"prices":reference}},"included":included})
    );
    let update = build(
        "update_subscription_promotional_offer",
        json!({"promotional_offer_id":"p","prices":prices}),
    )
    .unwrap();
    assert_eq!(update.path, "/v1/subscriptionPromotionalOffers/p");
    assert_eq!(
        update.body.unwrap(),
        json!({"data":{"type":"subscriptionPromotionalOffers","id":"p","relationships":{"prices":reference}},"included":included})
    );
}
#[tokio::test]
async fn invalid_input_is_refused_before_any_request() {
    let intro = |extra: Value| {
        let mut args = json!({"subscription_id":"s","offer_mode":"PAY_UP_FRONT","duration":"ONE_MONTH","number_of_periods":1});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    };
    let promo = |mode: &str, prices: Value| json!({"subscription_id":"s","name":"n","offer_code":"c","offer_mode":mode,"duration":"ONE_MONTH","number_of_periods":1,"prices":prices});
    let shot = |name: &str, data: &str| json!({"subscription_id":"s","file_name":name,"file_data_base64":data});
    let cases = [
        (
            "create_subscription_group",
            json!({"app_id":"1"}),
            "reference_name is required",
        ),
        (
            "create_subscription_group",
            json!({"app_id":"1/2","reference_name":"x"}),
            "app_id is not a valid",
        ),
        (
            "create_subscription_group",
            json!({"app_id":"1","reference_name":" "}),
            "nonblank",
        ),
        (
            "create_subscription",
            json!({"group_id":"g","name":"n","product_id":"p","price":1}),
            "unknown argument price",
        ),
        (
            "create_subscription",
            json!({"group_id":"g","name":"n","product_id":"p","subscription_period":"MONTHLY"}),
            "expected ONE_WEEK",
        ),
        (
            "update_subscription",
            json!({"subscription_id":"s"}),
            "at least one field",
        ),
        (
            "update_subscription",
            json!({"subscription_id":"s","name":null}),
            "must not be null",
        ),
        (
            "update_subscription_introductory_offer",
            json!({"introductory_offer_id":"i","end_date":"2027-02-30"}),
            "YYYY-MM-DD",
        ),
        (
            "list_subscription_prices",
            json!({"subscription_id":"s","territory_ids":["USA,JPN"]}),
            "three-letter",
        ),
        (
            "list_subscription_prices",
            json!({"subscription_id":"s","limit":0}),
            "1 to 200",
        ),
        (
            "list_subscription_prices",
            json!({"subscription_id":"s","cursor":"http://127.0.0.1:1/v1/users"}),
            "different endpoint",
        ),
        (
            "create_subscription_introductory_offer",
            intro(json!({"territory_id":"USA"})),
            "require territory_id and price_point_id",
        ),
        (
            "create_subscription_introductory_offer",
            intro(json!({"offer_mode":"FREE_TRIAL","price_point_id":"p"})),
            "take no price_point_id",
        ),
        (
            "create_subscription_introductory_offer",
            intro(
                json!({"offer_mode":"FREE_TRIAL","start_date":"2027-02-01","end_date":"2027-01-01"}),
            ),
            "before start_date",
        ),
        (
            "create_subscription_promotional_offer",
            promo("PAY_UP_FRONT", json!([{"territory_id":"USA"}])),
            "price_point_id is required",
        ),
        (
            "create_subscription_promotional_offer",
            promo(
                "FREE_TRIAL",
                json!([{"territory_id":"USA"},{"territory_id":"USA"}]),
            ),
            "listed twice",
        ),
        (
            "upload_subscription_review_screenshot",
            shot("a.png", "aGVsbG8="),
            "PNG or JPEG",
        ),
        (
            "upload_subscription_review_screenshot",
            shot("../a.png", "iVBORw0KGgo="),
            "plain .png",
        ),
        (
            "upload_subscription_review_screenshot",
            json!({"subscription_id":"s","file_name":"a.png","file_path":"/etc/hosts"}),
            "unknown argument file_path",
        ),
        (
            "get_subscription_offer_code_one_time_use_code_values",
            json!({"one_time_use_code_id":"b","limit":5000}),
            "limit is out of range",
        ),
    ];
    let client = offline();
    for (name, args, expected) in cases {
        let error = handle(&client, name, &args).await.unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{name}: {error:#}");
    }
    for legacy in ["list_subscriptions", "create_win_back_offer", "unknown"] {
        assert!(handle(&client, legacy, &json!({})).await.unwrap().is_none());
    }
}
#[tokio::test]
async fn code_values_are_withheld_unless_requested() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/subscriptionOfferCodeOneTimeUseCodes/b/values");
            then.status(200)
                .header("content-type", "text/csv")
                .body("AAA\r\nBBB\r\nCCC\r\n");
        })
        .await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let read = |args| handle(&client, codes::NAME, args);
    let hidden = json!({"one_time_use_code_id":"b"});
    let hidden = read(&hidden).await.unwrap().unwrap();
    assert_eq!(hidden, json!({"one_time_use_code_id":"b","line_count":3}));
    let page = json!({"one_time_use_code_id":"b","include_values":true,"offset":1,"limit":1});
    let page = read(&page).await.unwrap().unwrap();
    assert_eq!(page["csv_lines"], json!(["BBB"]));
    assert_eq!(page["next_offset"], 2);
}
#[tokio::test]
async fn ambiguous_write_failures_are_sent_once_and_say_so() {
    for (status, uncertain) in [(500, true), (409, false)] {
        let server = MockServer::start_async().await;
        let post = server
            .mock_async(|when, then| {
                when.method(POST).path("/v1/subscriptionGroups");
                then.status(status);
            })
            .await;
        let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
        let args = json!({"app_id":"1","reference_name":"x"});
        let error = handle(&client, "create_subscription_group", &args)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string().contains("outcome uncertain"),
            uncertain,
            "{status}"
        );
        assert_eq!(post.calls_async().await, 1);
    }
}
