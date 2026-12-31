//! `outputSchema` against every outcome of the previewed writes. Loopback
//! mocks only.
mod cancel_common;
mod output_schema_common;
mod release_common;
mod safety_common;

use asc_mcp::output;
use httpmock::{Method::PATCH, MockServer};
use output_schema_common::*;
use serde_json::{Value, json};

#[tokio::test]
async fn every_guarded_preview_and_write_matches() {
    for (tool, args) in safety_common::cases() {
        let host = safety_common::host().await;
        let preview = conforming(&host.server, tool, args.clone()).await;
        assert_eq!(preview["status"], "preview", "{tool}: {preview}");
        for request in preview["requests"].as_array().unwrap() {
            safety_common::accept(&host.mock, request).await;
        }
        let confirmed = safety_common::confirmed(&args, &preview);
        let written = conforming(&host.server, tool, confirmed).await;
        assert!(written["data"].is_object(), "{tool}: {written}");
    }
}

#[tokio::test]
async fn every_guarded_write_refused_by_apple_matches() {
    for (tool, args) in safety_common::cases() {
        let host = safety_common::host().await;
        let preview = conforming(&host.server, tool, args.clone()).await;
        host.mock
            .mock_async(|when, then| {
                when.is_true(|request| request.method().as_str() != "GET");
                then.status(409).json_body(apple_error(409));
            })
            .await;
        let confirmed = safety_common::confirmed(&args, &preview);
        let result = call(&host.server, tool, confirmed).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        let structured = &result["structuredContent"];
        assert!(structured.is_object(), "{tool}: {result}");
        assert_matches(&host.server, tool, structured);
    }
}

#[tokio::test]
async fn signing_preview_and_result_match() {
    let mock = MockServer::start();
    let certificate =
        json!({"data":{"type":"certificates","id":"C1","attributes":{"activated":false}}});
    get(&mock, "/v1/certificates/C1", 200, certificate.clone()).await;
    mock.mock(|when, then| {
        when.method(PATCH).path("/v1/certificates/C1");
        then.status(200).json_body(certificate);
    });
    let server = server(&mock);
    let mut args = json!({"certificate_id":"C1","activated":true});
    let preview = conforming(&server, "update_certificate", args.clone()).await;
    assert_eq!(preview["status"], "preview", "{preview}");
    args["dry_run"] = json!(false);
    args["confirmation_token"] = preview["confirmation_token"].clone();
    let done = conforming(&server, "update_certificate", args).await;
    assert_eq!(done["status"], "success", "{done}");
}

/// Release state lives in a directory, so this uses the handler and the same
/// rendering the dispatch applies.
#[tokio::test]
async fn release_outcomes_match() {
    let mock = MockServer::start_async().await;
    let _version = release_common::get(&mock, "v1", release_common::ready("v1")).await;
    let _post = release_common::post(&mock, 201, Some(release_common::created())).await;
    let server = server(&mock);
    let client = release_common::api_client(&mock);
    let root = tempfile::tempdir().unwrap();
    let check = async |args: Value| {
        let data = asc_mcp::release::call(&client, root.path(), &args)
            .await
            .unwrap();
        let result = output::render(asc_mcp::release::NAME, &Default::default(), data);
        let structured = result["structuredContent"].clone();
        assert_matches(&server, asc_mcp::release::NAME, &structured);
        structured
    };
    let prepared = check(release_common::preview_args()).await;
    assert_eq!(prepared["status"], "prepared", "{prepared}");
    let token = prepared["confirmation_token"].as_str().unwrap();
    let released = check(release_common::confirm_args(token)).await;
    assert_eq!(released["status"], "release_request_created");
    let recorded = check(release_common::preview_args()).await;
    assert_eq!(recorded["status"], "release_attempt_recorded");
}

#[tokio::test]
async fn release_cancellation_outcomes_match() {
    use asc_mcp::release::cancel;
    for (status, expected) in [(204, "release_cancel_accepted"), (500, "outcome_unknown")] {
        let mock = MockServer::start_async().await;
        cancel_common::get(&mock, cancel_common::held()).await;
        cancel_common::delete(&mock, status).await;
        let server = server(&mock);
        let client = cancel_common::client(&mock);
        let root = tempfile::tempdir().unwrap();
        let check = async |args: Value| {
            let data = cancel::call(&client, root.path(), &args).await.unwrap();
            let result = output::render(cancel::NAME, &Default::default(), data);
            let structured = result["structuredContent"].clone();
            assert_matches(&server, cancel::NAME, &structured);
            structured
        };
        let prepared = check(cancel_common::preview_args()).await;
        assert_eq!(prepared["status"], "prepared", "{prepared}");
        let token = prepared["confirmation_token"].as_str().unwrap();
        let done = check(cancel_common::confirm_args(token)).await;
        assert_eq!(done["status"], expected, "{done}");
        let recorded = check(cancel_common::preview_args()).await;
        assert_eq!(recorded["status"], "release_cancel_attempt_recorded");
    }
}

#[tokio::test]
async fn ci_start_and_a_rejected_metadata_plan_match() {
    let mock = MockServer::start();
    mock.mock(|when, then| {
        when.method(httpmock::Method::POST).path("/v1/ciBuildRuns");
        then.status(201)
            .json_body(json!({"data":{"type":"ciBuildRuns","id":"r2"}}));
    });
    let server = server(&mock);
    let started = conforming(&server, "start_ci_build_run", json!({"workflow_id":"w1"})).await;
    assert_eq!(
        started["resolved"]["status"], "readback_failed",
        "{started}"
    );

    let long = json!({"version_id":"v1","changes":[{"locale":"en-US","keywords":"k".repeat(101)}]});
    let invalid = conforming(&server, "plan_metadata_update", long).await;
    assert_eq!(invalid["status"], "invalid", "{invalid}");
}
