//! Developer-log retrieval: auth separation, secrecy of presigned URLs and URL trust.
mod notary_common;
use httpmock::MockServer;
use notary_common::*;
use serde_json::{Value, json};

fn structured(result: &Value) -> &Value {
    assert_eq!(result["isError"], false, "{result}");
    &result["structuredContent"]
}

#[tokio::test]
async fn log_tool_uses_bearer_only_for_apple_and_hides_url() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let logs = MockServer::start_async().await;
    let (url, file) = log_file(&logs, invalid_log()).await;
    let api = logs_mock(&notary, &url).await;
    let server = fx.server(&notary, &s3);
    let result = dispatch_tool(
        &server,
        "get_notarization_log",
        json!({"submission_id": ID}),
    )
    .await;
    let out = structured(&result);
    assert_eq!(
        (
            out["submission_id"].as_str(),
            out["status"].as_str(),
            out["issue_count"].as_u64()
        ),
        (Some(ID), Some("Invalid"), Some(1))
    );
    assert_eq!(out["log"]["statusCode"], 4000);
    api.assert_calls_async(1).await;
    file.assert_calls_async(1).await;
    let wire = result.to_string();
    assert!(
        !wire.contains(TOKEN)
            && !wire.contains("dev-log.json")
            && !wire.contains("developerLogUrl"),
        "{wire}"
    );
}

#[tokio::test]
async fn log_with_null_issues_succeeds() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let logs = MockServer::start_async().await;
    let raw = json!({"logFormatVersion":1,"jobId":ID,"status":"Invalid","statusSummary":"Team is not yet configured for notarization","statusCode":7000,"issues":null,"ticketContents":null});
    let (url, _) = log_file(&logs, raw).await;
    logs_mock(&notary, &url).await;
    let server = fx.server(&notary, &s3);
    let result = dispatch_tool(
        &server,
        "get_notarization_log",
        json!({"submission_id": ID}),
    )
    .await;
    let out = structured(&result);
    assert_eq!(
        (out["status_code"].as_i64(), out["issue_count"].as_u64()),
        (Some(7000), Some(0))
    );
    assert_eq!(out["issues"], json!([]));
}

#[tokio::test]
async fn untrusted_and_redirecting_log_urls_are_rejected_without_leaking() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let server = fx.server(&notary, &s3);
    let target = MockServer::start_async().await;
    let redirect = target
        .mock_async(|when, then| {
            when.path("/redirect");
            then.status(302).header(
                "Location",
                target.url(format!("/landing?X-Amz-Signature={TOKEN}")),
            );
        })
        .await;
    let bad = [
        format!("https://attacker.example.com/log.json?X-Amz-Signature={TOKEN}"),
        format!("http://notary-artifacts-prod.s3.amazonaws.com/log.json?X-Amz-Signature={TOKEN}"),
        format!("http://10.0.0.1/log.json?X-Amz-Signature={TOKEN}"),
        target.url(format!("/redirect?X-Amz-Signature={TOKEN}")),
    ];
    let landed = no_calls(&target).await;
    for url in bad {
        let api = logs_mock(&notary, &url).await;
        let result = dispatch_tool(
            &server,
            "get_notarization_log",
            json!({"submission_id": ID}),
        )
        .await;
        assert_eq!(result["isError"], true, "{url}");
        let wire = result.to_string();
        assert!(
            !wire.contains(TOKEN) && !wire.contains("attacker.example"),
            "{wire}"
        );
        api.delete_async().await;
    }
    redirect.assert_calls_async(1).await;
    landed.assert_calls_async(0).await;
}

#[tokio::test]
async fn secrets_echoed_by_apple_are_redacted_end_to_end() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let leak = "https://notary-artifacts-prod.s3.amazonaws.com/x?X-Amz-Signature=SENTINELSIG&X-Amz-Credential=SENTINELCRED";
    let logs = MockServer::start_async().await;
    let mut log = invalid_log();
    log["statusSummary"] = json!(format!("see {leak}"));
    log["issues"][0]["message"] = json!(format!("X-Amz-Security-Token=SENTINELSTS {leak}"));
    let (url, _) = log_file(&logs, log).await;
    logs_mock(&notary, &url).await;
    let server = fx.server(&notary, &s3);
    let ok = dispatch_tool(
        &server,
        "get_notarization_log",
        json!({"submission_id": ID}),
    )
    .await;
    structured(&ok);
    let denied = notary
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/notary/v2/submissions/{ID}"));
            then.status(403)
                .json_body(json!({"errors":[{"code":"FORBIDDEN",
                "detail":format!("denied {leak} Authorization: Bearer SENTINELJWT")}]}));
        })
        .await;
    let err = dispatch_tool(
        &server,
        "get_notarization_status",
        json!({"submission_id": ID}),
    )
    .await;
    assert_eq!(err["isError"], true);
    denied.assert_calls_async(1).await;
    for wire in [ok.to_string(), err.to_string()] {
        for secret in [
            "SENTINELSIG",
            "SENTINELCRED",
            "SENTINELSTS",
            "SENTINELJWT",
            TOKEN,
        ] {
            assert!(!wire.contains(secret), "{secret} leaked: {wire}");
        }
    }
    assert!(err.to_string().contains("FORBIDDEN"), "{err}");
}
