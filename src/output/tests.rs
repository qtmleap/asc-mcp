//! S5: sentinel values must not reach text or structured output.
use super::*;

mod paging;
mod trimming;

fn tool(name: &str, properties: &[&str]) -> Value {
    let properties: serde_json::Map<String, Value> = properties
        .iter()
        .map(|p| ((*p).to_owned(), json!({"type":"string","description":"x"})))
        .collect();
    json!({"name":name,"inputSchema":{"type":"object","properties":properties}})
}

fn plain(data: Value) -> Value {
    render_with(&Settings::default(), &Options::default(), data)
}

fn assert_clean(result: &Value) {
    let text = result.to_string();
    assert!(!text.contains("SENTINEL"), "leaked: {text}");
}

fn sensitive_fixtures() -> Vec<Value> {
    let signed = "https://s3.test/seg?X-Amz-Signature=SENTINELsig&X-Amz-Expires=60";
    vec![
        // Read and update responses of review details.
        json!({"data":{"type":"appStoreReviewDetails","id":"1","attributes":{
            "demoAccountName":"demo","demoAccountPassword":"SENTINELpw"}}}),
        json!({"data":[{"type":"apps","id":"1"}],"links":{"self":"https://api.test/v1/apps"},
            "included":[{"type":"betaAppReviewDetails","id":"2","attributes":{"demoAccountPassword":"SENTINELbeta"}}]}),
        json!({"data":{"type":"profiles","id":"p","attributes":{"profileContent":"SENTINELprofile"}}}),
        json!({"data":[{"type":"certificates","id":"c","attributes":{"certificateContent":"SENTINELcert"}}],"links":{}}),
        json!({"data":[{"type":"analyticsReportSegments","id":"s","attributes":{"url":"https://dl.test/SENTINELplain"}}],"links":{}}),
        json!({"data":{"type":"betaFeedbackScreenshotSubmissions","id":"f","attributes":{
            "screenshots":[{"url":"https://img.test/SENTINELshot","width":1}]}}}),
        json!({"data":{"type":"appScreenshots","id":"a","attributes":{"uploadOperations":[{
            "method":"PUT","url":"https://up.test/SENTINELup",
            "requestHeaders":[{"name":"Authorization","value":"SENTINELheader"}]}]}}}),
        json!({"data":{"type":"ciArtifacts","id":"a","attributes":{"downloadUrl":"https://x.test/SENTINELart"}}}),
        json!({"rows":[{"source":signed,"note":format!("see {signed} now")}]}),
        json!({"request":{"data":{"attributes":{"secret":"SENTINELhook"}}}}),
    ]
}

#[test]
fn sensitive_values_are_redacted_by_default_in_text_and_structure() {
    for fixture in sensitive_fixtures() {
        let result = plain(fixture);
        assert_eq!(result["isError"], false);
        assert_clean(&result);
        assert!(result.to_string().contains("by asc-mcp"), "{result}");
    }
}

#[test]
fn compound_content_and_errors_are_redacted() {
    let body = json!({"demoAccountPassword":"SENTINELpw"}).to_string();
    let result = plain(json!({"content":[
        {"type":"text","text":body},
        {"type":"text","text":"get https://a.test/f?Signature=SENTINELsig"}
    ]}));
    assert_clean(&result);
    assert_eq!(result["content"].as_array().unwrap().len(), 2);
    let error = render_error(
        "x",
        "failed https://a.test/f?sig=SENTINELsig".into(),
        Some(json!({"password":"SENTINELpw"})),
    );
    assert_eq!(error["isError"], true);
    assert_clean(&error);
}

#[test]
fn opt_ins_reveal_content_and_links_but_never_passwords() {
    let mut tools = vec![
        tool("get_profile", &["profile_id"]),
        tool("list_analytics_report_segments", &["cursor"]),
    ];
    enhance(&mut tools);
    let (options, args) = prepare(
        "get_profile",
        &json!({"profile_id":"p","include_content":true}),
    )
    .unwrap();
    assert_eq!(args, json!({"profile_id":"p"}));
    let out = render_with(
        &Settings::default(),
        &options,
        json!({"data":{"type":"profiles","id":"p","attributes":{"profileContent":"QUJD","password":"SENTINELpw"}}}),
    );
    assert_eq!(
        out["structuredContent"]["data"]["attributes"]["profileContent"],
        "QUJD"
    );
    assert_clean(&out);
    let (options, _) = prepare(
        "list_analytics_report_segments",
        &json!({"include_signed_urls":true}),
    )
    .unwrap();
    let out = render_with(
        &Settings::default(),
        &options,
        json!({"data":[{"type":"analyticsReportSegments","id":"s","attributes":{"url":"https://dl.test/a"}}],"links":{}}),
    );
    assert!(out.to_string().contains("https://dl.test/a"));
}

#[test]
fn a_tools_own_include_content_is_read_but_not_stripped() {
    let mut tools = vec![tool("get_certificate_own", &["include_content"])];
    enhance(&mut tools);
    enhance(&mut tools);
    let args = json!({"include_content":true});
    let (options, forwarded) = prepare("get_certificate_own", &args).unwrap();
    assert!(options.include_content);
    assert_eq!(forwarded, args);
}

#[test]
fn personal_data_is_masked_only_when_the_server_asks() {
    let user = json!({"data":{"type":"users","id":"u","attributes":{"username":"SENTINEL@x.test","firstName":"SENTINEL"}}});
    assert!(plain(user.clone()).to_string().contains("SENTINEL"));
    let settings =
        Settings::from_lookup(|k| (k == "ASC_REDACT_PERSONAL_DATA").then(|| "true".into()));
    assert_clean(&render_with(&settings, &Options::default(), user));
}

#[test]
fn placeholders_cannot_be_written_back() {
    let args = json!({"attributes":{"demo_account_password":redact::SECRET}});
    assert!(prepare("update_app_store_review_detail", &args).is_err());
    // Placeholders from elsewhere (API error text) are ordinary input.
    assert!(prepare("reply", &json!({"body":"[REDACTED]"})).is_ok());
}

#[test]
fn password_reference_is_resolved_and_then_scrubbed() {
    let mut tools = vec![tool("update_review_detail_ref", &["demo_account_password"])];
    enhance(&mut tools);
    assert!(tools[0]["inputSchema"]["properties"][schema::PASSWORD_REF].is_object());
    let lookup = |k: &str| (k == "ASC_SECRET_DEMO").then(|| "SENTINELresolved".to_owned());
    let args = json!({"demo_account_password_ref":"DEMO"});
    let (_, kept) = prepare("update_review_detail_ref", &args).unwrap();
    assert_eq!(kept, args, "previews only see the reference");
    let resolved = secrets::resolve("update_review_detail_ref", kept, lookup).unwrap();
    assert_eq!(
        resolved,
        json!({"demo_account_password":"SENTINELresolved"})
    );
    assert_clean(&plain(json!({"detail":"echo SENTINELresolved"})));
    for bad in [
        json!({"demo_account_password_ref":"../KEY"}),
        json!({"demo_account_password_ref":"MISSING"}),
        json!({"demo_account_password_ref":"DEMO","demo_account_password":"x"}),
    ] {
        assert!(secrets::resolve("update_review_detail_ref", bad, lookup).is_err());
    }
}

#[tokio::test]
async fn heartbeat_reports_progress_only_when_asked() {
    use std::time::Duration;
    assert!(progress::token(&json!({"_meta":{}})).is_none());
    let token = progress::token(&json!({"_meta":{"progressToken":7}}));
    let (sink, mut received) = tokio::sync::mpsc::unbounded_channel();
    let slow = tokio::time::sleep(Duration::from_millis(80));
    progress::with_heartbeat(token, sink, Duration::from_millis(20), slow).await;
    let first = received.try_recv().unwrap();
    assert_eq!(first["method"], "notifications/progress");
    assert_eq!(first["params"]["progressToken"], 7);
    assert_eq!(first["params"]["progress"], 1);
}
