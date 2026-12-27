//! `submit_notarization` against mocked Apple Notary and S3 servers.
mod notary_common;
use asc_mcp::notary::{S3UploadConfig, SubmitConfig, submit_notarization_with_config};
use httpmock::{
    Method::{DELETE, POST, PUT},
    MockServer,
};
use notary_common::*;
use serde_json::json;
use std::time::Duration;

const KEY: &str = "submissions/team/id/My App (1.0)+rc1.dmg";
const ENCODED: &str = "/notary-submissions-test/submissions/team/id/My%20App%20%281.0%29%2Brc1.dmg";

fn multipart(threshold: u64, part: usize) -> SubmitConfig {
    SubmitConfig {
        upload: S3UploadConfig {
            multipart_threshold: threshold,
            part_size: part,
        },
        ..fast()
    }
}

#[tokio::test]
async fn put_object_sends_sigv4_without_apple_jwt() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"dmg-bytes-for-put-object";
    let path = fx.write("My App (1.0)+rc1.dmg", body);
    let digest = sha(body);
    let create = create_mock(&notary, "My App (1.0)+rc1.dmg", &digest, KEY).await;
    let put = s3
        .mock_async(|when, then| {
            when.method(PUT)
                .path(ENCODED)
                .header_matches("authorization", SIG_RE)
                .header("x-amz-security-token", "SESSIONTOKEN")
                .header("x-amz-content-sha256", digest.clone())
                .header("content-length", body.len().to_string())
                .header_exists("x-amz-date")
                .header_missing("cookie")
                .body(String::from_utf8(body.to_vec()).unwrap());
            then.status(200);
        })
        .await;
    let status = status_mock(&notary, 200, "In Progress").await;
    let client = fx.client(&notary, &s3);
    let out =
        submit_notarization_with_config(&client, &json!({"file_path": path}), &fx.policy, &fast())
            .await
            .unwrap();
    create.assert_calls_async(1).await;
    put.assert_calls_async(1).await;
    status.assert_calls_async(1).await;
    assert_eq!(out["submission_id"], ID);
    assert_eq!(out["sha256"], digest);
    assert_eq!(out["bytes"], body.len());
    assert_eq!(out["upload_mode"], "single");
    assert_eq!(out["parts_uploaded"], 1);
    assert_eq!(out["status"], "In Progress");
    assert_eq!(out["name"], "App.dmg");
    let text = out.to_string();
    for secret in ["secret-key-material", "SESSIONTOKEN", "AKIDTEST"] {
        assert!(!text.contains(secret), "{secret} leaked");
    }
}

#[tokio::test]
async fn put_object_retries_503_with_identical_body() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"retry-body-0123456789";
    let path = fx.write("App.dmg", body);
    let digest = sha(body);
    create_mock(&notary, "App.dmg", &digest, OBJECT).await;
    status_mock(&notary, 200, "In Progress").await;
    let matchers = |when: httpmock::When| {
        when.method(PUT)
            .path("/notary-submissions-test/submissions/team/id/App.dmg")
            .header_matches("authorization", SIG_RE)
            .header("x-amz-content-sha256", digest.clone())
            .header("content-length", body.len().to_string())
            .body(String::from_utf8(body.to_vec()).unwrap())
    };
    let busy = s3
        .mock_async(|when, then| {
            matchers(when);
            then.status(503)
                .body("<Error><Code>SlowDown</Code></Error>");
        })
        .await;
    let ok = s3
        .mock_async(|when, then| {
            matchers(when);
            then.status(200);
        })
        .await;
    let client = fx.client(&notary, &s3);
    let args = json!({"file_path": path});
    let cfg = fast();
    let submit = submit_notarization_with_config(&client, &args, &fx.policy, &cfg);
    let switch = async {
        wait_until("two 503 PutObject attempts", || async {
            busy.calls_async().await >= 2
        })
        .await;
        busy.delete_async().await;
    };
    let submit = async {
        tokio::time::timeout(COORDINATION_TIMEOUT, submit)
            .await
            .expect("submit_notarization did not finish within the coordination timeout")
    };
    let (out, ()) = tokio::join!(submit, switch);
    assert_eq!(out.unwrap()["upload_mode"], "single");
    ok.assert_calls_async(1).await;
}

#[tokio::test]
async fn multipart_upload_completes_with_escaped_etags() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"0123456789ABCDE";
    let path = fx.write("App.dmg", body);
    create_mock(&notary, "App.dmg", &sha(body), OBJECT).await;
    status_mock(&notary, 200, "In Progress").await;
    let base = "/notary-submissions-test/submissions/team/id/App.dmg";
    let init = s3
        .mock_async(|when, then| {
            when.method(POST).path(base).query_param_exists("uploads").header_matches("authorization", SIG_RE);
            then.status(200).body("<?xml version=\"1.0\"?><InitiateMultipartUploadResult><Bucket>b</Bucket><Key>k</Key><UploadId>UP1</UploadId></InitiateMultipartUploadResult>");
        })
        .await;
    let mut parts = Vec::new();
    for (n, (chunk, etag)) in [
        (&body[0..6], "a&b"),
        (&body[6..12], "c"),
        (&body[12..], "d"),
    ]
    .into_iter()
    .enumerate()
    {
        let part = s3
            .mock_async(|when, then| {
                when.method(PUT)
                    .path(base)
                    .query_param("partNumber", (n + 1).to_string())
                    .query_param("uploadId", "UP1")
                    .header("content-length", chunk.len().to_string())
                    .header("x-amz-content-sha256", sha(chunk))
                    .body(String::from_utf8(chunk.to_vec()).unwrap());
                then.status(200).header("ETag", format!("\"{etag}\""));
            })
            .await;
        parts.push(part);
    }
    let complete = s3
        .mock_async(|when, then| {
            when.method(POST).path(base).query_param("uploadId", "UP1").query_param_missing("uploads")
                .body_includes("<PartNumber>1</PartNumber><ETag>&quot;a&amp;b&quot;</ETag>")
                .body_includes("<PartNumber>3</PartNumber><ETag>&quot;d&quot;</ETag>");
            then.status(200).body("<?xml version=\"1.0\"?><CompleteMultipartUploadResult><Location>x</Location></CompleteMultipartUploadResult>");
        })
        .await;
    let client = fx.client(&notary, &s3);
    let out = submit_notarization_with_config(
        &client,
        &json!({"file_path": path}),
        &fx.policy,
        &multipart(10, 6),
    )
    .await
    .unwrap();
    assert_eq!(
        (out["upload_mode"].as_str(), out["parts_uploaded"].as_u64()),
        (Some("multipart"), Some(3))
    );
    init.assert_calls_async(1).await;
    for part in &parts {
        part.assert_calls_async(1).await;
    }
    complete.assert_calls_async(1).await;
}

/// Registers the init mock, the three part mocks (`fail_part` answers 403) and
/// an abort mock; returns `(abort, complete)` for the caller to wire up.
async fn failing_s3(s3: &MockServer, fail_part: usize) -> httpmock::Mock<'_> {
    let base = "/notary-submissions-test/submissions/team/id/App.dmg";
    s3.mock_async(|when, then| {
        when.method(POST).path(base).query_param_exists("uploads");
        then.status(200).body("<InitiateMultipartUploadResult><UploadId>UP1</UploadId></InitiateMultipartUploadResult>");
    })
    .await;
    for n in 1..=3usize {
        s3.mock_async(|when, then| {
            when.method(PUT)
                .path(base)
                .query_param("partNumber", n.to_string());
            if n == fail_part {
                then.status(403)
                    .body("<Error><Code>AccessDenied</Code></Error>");
            } else {
                then.status(200).header("ETag", format!("\"e{n}\""));
            }
        })
        .await;
    }
    s3.mock_async(|when, then| {
        when.method(DELETE)
            .path(base)
            .query_param("uploadId", "UP1");
        then.status(204);
    })
    .await
}

#[tokio::test]
async fn multipart_part_failure_aborts_without_complete() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"0123456789ABCDE";
    let path = fx.write("App.dmg", body);
    create_mock(&notary, "App.dmg", &sha(body), OBJECT).await;
    let abort = failing_s3(&s3, 2).await;
    let complete = s3
        .mock_async(|when, then| {
            when.method(POST).query_param("uploadId", "UP1");
            then.status(200);
        })
        .await;
    let client = fx.client(&notary, &s3);
    let err = submit_notarization_with_config(
        &client,
        &json!({"file_path": path}),
        &fx.policy,
        &multipart(10, 6),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains(ID) && err.contains("multipart_aborted=true") && err.contains("AccessDenied"),
        "{err}"
    );
    abort.assert_calls_async(1).await;
    complete.assert_calls_async(0).await;
}

#[tokio::test]
async fn complete_with_in_body_error_aborts_cleanly() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"0123456789ABCDE";
    let path = fx.write("App.dmg", body);
    create_mock(&notary, "App.dmg", &sha(body), OBJECT).await;
    let abort = failing_s3(&s3, 0).await;
    let complete = s3
        .mock_async(|when, then| {
            when.method(POST).query_param("uploadId", "UP1").query_param_missing("uploads");
            then.status(200).body("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n  <Error><Code>InternalError</Code><Message>try again</Message></Error>");
        })
        .await;
    let client = fx.client(&notary, &s3);
    let err = submit_notarization_with_config(
        &client,
        &json!({"file_path": path}),
        &fx.policy,
        &multipart(10, 6),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains(ID) && err.contains("InternalError"), "{err}");
    complete.assert_calls_async(1).await;
    abort.assert_calls_async(1).await;
}

#[tokio::test]
async fn dropping_the_future_still_aborts_the_multipart_upload() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let body = b"0123456789ABCDE";
    let path = fx.write("App.dmg", body);
    create_mock(&notary, "App.dmg", &sha(body), OBJECT).await;
    let base = "/notary-submissions-test/submissions/team/id/App.dmg";
    let init = s3
        .mock_async(|when, then| {
            when.method(POST).path(base).query_param_exists("uploads");
            then.status(200).body("<InitiateMultipartUploadResult><UploadId>UP1</UploadId></InitiateMultipartUploadResult>");
        })
        .await;
    let slow_part = s3
        .mock_async(|when, then| {
            when.method(PUT).path(base).query_param("partNumber", "1");
            then.status(200)
                .header("ETag", "\"e1\"")
                .delay(Duration::from_secs(30));
        })
        .await;
    let abort = s3
        .mock_async(|when, then| {
            when.method(DELETE)
                .path(base)
                .query_param("uploadId", "UP1");
            then.status(204);
        })
        .await;
    let client = fx.client(&notary, &s3);
    let args = json!({"file_path": path});
    let cfg = multipart(10, 6);
    let submit = submit_notarization_with_config(&client, &args, &fx.policy, &cfg);
    // The part request is only sent after the UploadId (and abort guard) exist.
    let in_flight = wait_until("the in-flight multipart part request", || async {
        init.calls_async().await >= 1 && slow_part.calls_async().await >= 1
    });
    tokio::select! {
        _ = submit => panic!("upload must still be in flight"),
        () = in_flight => {}
    }
    wait_until("the background AbortMultipartUpload", || async {
        abort.calls_async().await >= 1
    })
    .await;
    abort.assert_calls_async(1).await;
}

#[tokio::test]
async fn create_submission_500_is_not_retried_and_skips_s3() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = fx.write("App.dmg", b"payload");
    let create = notary
        .mock_async(|when, then| {
            when.method(POST).path("/notary/v2/submissions");
            then.status(500)
                .json_body(json!({"errors":[{"code":"INTERNAL","detail":"boom"}]}));
        })
        .await;
    let s3_any = no_calls(&s3).await;
    let client = fx.client(&notary, &s3);
    let err =
        submit_notarization_with_config(&client, &json!({"file_path": path}), &fx.policy, &fast())
            .await
            .unwrap_err()
            .to_string();
    assert!(err.contains("HTTP 500"), "{err}");
    create.assert_calls_async(1).await;
    s3_any.assert_calls_async(0).await;
}
