//! Reserve, chunk and commit flows against loopback mocks.
use super::{transfer::*, *};
use crate::notary::LocalFilePolicy;
use base64::{Engine, engine::general_purpose};
use httpmock::{
    Method::{PATCH, POST, PUT},
    MockServer,
};

#[test]
fn validates_signed_urls_without_disclosing_them() {
    for url in [
        "http://upload.apple.com/file?token=secret",
        "https://apple.com.evil.test/?token=secret",
        "https://127.0.0.1/file",
        "https://user:secret@upload.apple.com/file",
        "https://upload.apple.com:444/file",
        "https://evilapple.com/file",
    ] {
        let error = upload_url(url, false).unwrap_err().to_string();
        assert!(!error.contains("secret"));
    }
    assert!(upload_url("https://upload.apple.com/file?token=secret", false).is_ok());
}
#[tokio::test]
async fn bounded_upload_sources_and_flexible_base64() {
    let client = ApiClient::with_endpoint("http://127.0.0.1:1")
        .unwrap()
        .with_notary_file_policy(LocalFilePolicy::Unrestricted);
    let load = async |args: Value| files::load_source(&client, &args, MAX_UPLOAD_SIZE).await;
    for encoding in [
        general_purpose::STANDARD,
        general_purpose::STANDARD_NO_PAD,
        general_purpose::URL_SAFE,
        general_purpose::URL_SAFE_NO_PAD,
    ] {
        assert_eq!(
            load(json!({"file_data_base64":encoding.encode([255,254,253,252])}))
                .await
                .unwrap(),
            [255, 254, 253, 252]
        );
    }
    assert!(load(json!({})).await.is_err());
    assert!(
        load(json!({"file_path":"foo","file_data_base64":"YQ=="}))
            .await
            .is_err()
    );
    assert!(load(json!({"file_data_base64":"%%%"})).await.is_err());
    let file = tempfile::NamedTempFile::new().unwrap();
    file.as_file().set_len(MAX_UPLOAD_SIZE as u64 + 1).unwrap();
    let error = load(json!({"file_path":file.path()})).await.unwrap_err();
    assert!(error.to_string().contains("maximum upload size"), "{error}");
    assert!(
        load(json!({"file_path":std::env::temp_dir()}))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn reserve_chunk_commit_and_checksums() {
    for (tool, resource, parent_key, parent_type, checksums) in [
        (
            "upload_app_screenshot",
            "appScreenshots",
            "appScreenshotSet",
            "appScreenshotSets",
            false,
        ),
        (
            "upload_build_file",
            "buildUploadFiles",
            "buildUpload",
            "buildUploads",
            true,
        ),
    ] {
        let server = MockServer::start_async().await;
        let mut attributes = json!({"fileName":"file.bin","fileSize":6});
        if checksums {
            attributes["assetType"] = json!("ASSET");
            attributes["uti"] = json!("com.apple.ipa");
        }
        let reservation = server.mock_async(|when,then| {
            when.method(POST).path(format!("/v1/{resource}"))
                .json_body(json!({"data":{"type":resource,"attributes":attributes,"relationships":{parent_key:{"data":{"type":parent_type,"id":"parent"}}}}}));
            then.status(201).json_body(json!({"data":{"type":resource,"id":"asset","attributes":{"uploadOperations":[
                {"url":server.url("/one?signature=secret"),"offset":0,"length":2,"requestHeaders":[{"name":"x-upload","value":"first"}]},
                {"url":server.url("/two"),"method":"PUT","offset":2,"length":4}
            ]}}}));
        }).await;
        let first = server
            .mock_async(|when, then| {
                when.method(PUT)
                    .path("/one")
                    .body("ab")
                    .header("x-upload", "first")
                    .is_true(|req| {
                        !req.headers().iter().any(|(key, _)| {
                            key.as_str().eq_ignore_ascii_case("authorization")
                                || key.as_str().eq_ignore_ascii_case("cookie")
                        })
                    });
                then.status(200);
            })
            .await;
        let second = server
            .mock_async(|when, then| {
                when.method(PUT).path("/two").body("cdef");
                then.status(204);
            })
            .await;
        let hash = "e80b5017098950fc58aad83c8c14978e";
        let mut attrs = json!({"uploaded":true});
        if checksums {
            attrs["sourceFileChecksums"] = json!({"file":{"hash":hash,"algorithm":"MD5"}});
        } else {
            attrs["sourceFileChecksum"] = json!(hash);
        }
        let commit = server
            .mock_async(|when, then| {
                when.method(PATCH)
                    .path(format!("/v1/{resource}/asset"))
                    .json_body(json!({"data":{"type":resource,"id":"asset","attributes":attrs}}));
                then.status(200).json_body(
                    json!({"data":{"type":resource,"id":"asset","attributes":{"uploaded":true}}}),
                );
            })
            .await;
        let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
        let args = json!({"screenshot_set_id":"parent","build_upload_id":"parent","file_name":"file.bin","file_data_base64":"YWJjZGVm"});
        let result = handle_inner(&client, tool, &args, true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result["structuredContent"]["id"], "asset");
        reservation.assert_async().await;
        first.assert_async().await;
        second.assert_async().await;
        commit.assert_async().await;
    }
}
#[tokio::test]
async fn failed_chunk_is_not_retried_or_committed_and_error_is_sanitized() {
    let server = MockServer::start_async().await;
    server.mock_async(|when,then| { when.method(POST).path("/v1/appScreenshots"); then.status(201).json_body(json!({"data":{"id":"asset","attributes":{"uploadOperations":[{"url":server.url("/upload?signature=secret"),"offset":0,"length":1}]}}})); }).await;
    let chunk = server
        .mock_async(|when, then| {
            when.method(PUT).path("/upload");
            then.status(500).body("signed secret private error body");
        })
        .await;
    let commit = server
        .mock_async(|when, then| {
            when.method(PATCH);
            then.status(200);
        })
        .await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let error = handle_inner(
        &client,
        "upload_app_screenshot",
        &json!({"screenshot_set_id":"parent","file_name":"file.bin","file_data_base64":"YQ=="}),
        true,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("HTTP 500"));
    assert!(!error.contains("secret"));
    chunk.assert_calls_async(1).await;
    commit.assert_calls_async(0).await;
}
#[tokio::test]
async fn validates_whole_chunk_plan_before_network() {
    let server = MockServer::start_async().await;
    let chunk = server
        .mock_async(|when, then| {
            when.method(PUT);
            then.status(200);
        })
        .await;
    let operations: Vec<UploadOperation> = serde_json::from_value(json!([
        {"url":server.url("/one"),"offset":0,"length":1},
        {"url":server.url("/two"),"offset":u64::MAX,"length":2}
    ]))
    .unwrap();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    assert!(
        perform_upload(&http, &operations, b"abc", true)
            .await
            .is_err()
    );
    chunk.assert_calls_async(0).await;
    for name in ["Authorization", "Cookie", "Host"] {
        let operations: Vec<UploadOperation>=serde_json::from_value(json!([{"url":server.url("/one"),"offset":0,"length":1,"requestHeaders":[{"name":name,"value":"secret"}]}])).unwrap();
        assert!(
            perform_upload(&http, &operations, b"abc", true)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn mcp_upload_build_completes_one_shot_base64_and_file_path() {
    let apple = MockServer::start_async().await;
    let payload = b"shiori-mcp-ipa-bytes";
    let expected_md5 = format!("{:x}", md5::compute(payload));

    let create_upload = apple
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploads").json_body(json!({
                "data": {
                    "type": "buildUploads",
                    "attributes": {
                        "cfBundleShortVersionString": "0.0.1",
                        "cfBundleVersion": "1",
                        "platform": "IOS"
                    },
                    "relationships": {
                        "app": { "data": { "type": "apps", "id": "APP42" } }
                    }
                }
            }));
            then.status(201)
                .json_body(json!({ "data": { "id": "UP42", "type": "buildUploads" } }));
        })
        .await;
    let reserve = apple
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploadFiles");
            then.status(201).json_body(json!({
                "data": {
                    "id": "FILE42",
                    "type": "buildUploadFiles",
                    "attributes": {
                        "uploadOperations": [{
                            "method": "PUT",
                            "url": apple.url("/mcp-chunk"),
                            "offset": 0,
                            "length": payload.len()
                        }]
                    }
                }
            }));
        })
        .await;
    let chunk = apple
        .mock_async(|when, then| {
            when.method(PUT)
                .path("/mcp-chunk")
                .body("shiori-mcp-ipa-bytes");
            then.status(200);
        })
        .await;
    let commit = apple
        .mock_async(|when, then| {
            when.method(PATCH).path("/v1/buildUploadFiles/FILE42");
            then.status(200)
                .json_body(json!({ "data": { "id": "FILE42", "type": "buildUploadFiles" } }));
        })
        .await;

    let client = ApiClient::with_endpoint(&apple.base_url()).unwrap();
    let receipt = call_upload_build_inner(
        &client,
        &json!({
            "app_id": "APP42",
            "version": "0.0.1",
            "build_number": "1",
            "platform": "IOS",
            "file_name": "Shiori.ipa",
            "file_data_base64": general_purpose::STANDARD.encode(payload)
        }),
        true,
    )
    .await
    .unwrap();

    assert_eq!(receipt["build_upload_id"], "UP42");
    assert_eq!(receipt["build_upload_file_id"], "FILE42");
    assert_eq!(receipt["bytes"], payload.len());
    assert_eq!(receipt["md5"], expected_md5);
    create_upload.assert_calls_async(1).await;
    reserve.assert_calls_async(1).await;
    chunk.assert_calls_async(1).await;
    commit.assert_calls_async(1).await;
}
