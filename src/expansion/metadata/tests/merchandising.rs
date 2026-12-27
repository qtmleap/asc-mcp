use super::*;
use httpmock::Method::{DELETE, GET, PATCH, POST, PUT};

#[tokio::test]
async fn event_text_and_schedule_use_apple_field_names() {
    let server = MockServer::start_async().await;
    let text = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/appEventLocalizations/l1")
                .json_body(json!({"data":{"type":"appEventLocalizations","id":"l1","attributes":{"name":"Finals","longDescription":null}}}));
            then.status(200).json_body(json!({"data":{"id":"l1"}}));
        })
        .await;
    let schedule = server
        .mock_async(|when, then| {
            when.method(PATCH).path("/v1/appEvents/e1").json_body(json!({"data":{"type":"appEvents","id":"e1","attributes":{"territorySchedules":[
                {"territories":["USA","JPN"],"publishStart":"2027-01-01T00:00:00Z","eventStart":"2027-01-02T00:00:00Z","eventEnd":"2027-01-03T00:00:00Z"}
            ]}}}));
            then.status(200).json_body(json!({"data":{"id":"e1"}}));
        })
        .await;
    run(
        &server,
        "update_app_event_localization",
        json!({"localization_id":"l1","name":"Finals","long_description":null}),
    )
    .await
    .unwrap();
    run(&server, "set_app_event_schedule", json!({"event_id":"e1","territory_schedules":[
        {"territories":["USA","JPN"],"publish_start":"2027-01-01T00:00:00Z","event_start":"2027-01-02T00:00:00Z","event_end":"2027-01-03T00:00:00Z"}
    ]})).await.unwrap();
    text.assert_async().await;
    schedule.assert_async().await;
}

#[tokio::test]
async fn advanced_clip_sends_inline_localizations() {
    let server = MockServer::start_async().await;
    let kind = "appClipAdvancedExperienceLocalizations";
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/appClipAdvancedExperiences").json_body(json!({
                "data":{
                    "type":"appClipAdvancedExperiences",
                    "attributes":{"link":"https://example.com/a","isPoweredBy":true,"defaultLanguage":"EN","place":{"displayPoint":{"coordinates":{"latitude":1.5,"longitude":2}}}},
                    "relationships":{
                        "appClip":{"data":{"type":"appClips","id":"c1"}},
                        "headerImage":{"data":{"type":"appClipAdvancedExperienceImages","id":"i1"}},
                        "localizations":{"data":[{"type":kind,"id":"${new-localizations-0}"}]}
                    }
                },
                "included":[{"type":kind,"id":"${new-localizations-0}","attributes":{"language":"EN","title":"T","subtitle":"S"}}]
            }));
            then.status(201).json_body(json!({"data":{"id":"x1"}}));
        })
        .await;
    let mut args = json!({"app_clip_id":"c1","link":"https://example.com/a","header_image_id":"i1","is_powered_by":true,"default_language":"EN",
        "localizations":[{"language":"EN","title":"T","subtitle":"S"}],
        "place":{"display_point":{"coordinates":{"latitude":1.5,"longitude":2}}}});
    let name = "create_app_clip_advanced_experience";
    run(&server, name, args.clone()).await.unwrap();
    args["default_language"] = json!("JA");
    assert!(run(&server, name, args).await.is_err());
    create.assert_calls_async(1).await;
}

#[tokio::test]
async fn nominations_are_drafts_until_submitted_by_name() {
    let server = MockServer::start_async().await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/v1/nominations")
                .json_body_includes(r#"{"data":{"attributes":{"submitted":false,"publishStartDate":"2027-01-01T00:00:00Z"},"relationships":{"relatedApps":{"data":[{"type":"apps","id":"1"}]}}}}"#);
            then.status(201).json_body(json!({"data":{"id":"n1"}}));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/nominations/n1");
            then.status(200).json_body(
                json!({"data":{"id":"n1","attributes":{"name":"Launch","state":"DRAFT"}}}),
            );
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/nominations/n2");
            then.status(200).json_body(
                json!({"data":{"id":"n2","attributes":{"name":"Launch","state":"SUBMITTED"}}}),
            );
        })
        .await;
    let submit = server
        .mock_async(|when, then| {
            when.method(PATCH).path("/v1/nominations/n1").json_body(
                json!({"data":{"type":"nominations","id":"n1","attributes":{"submitted":true}}}),
            );
            then.status(200).json_body(json!({"data":{"id":"n1"}}));
        })
        .await;
    run(&server, "create_nomination", json!({"name":"Launch","type":"APP_LAUNCH","description":"d","publish_start_date":"2027-01-01T00:00:00Z","related_app_ids":["1"]}))
        .await
        .unwrap();
    create.assert_async().await;
    let send = |id: &str, name: &str| {
        let args = json!({"nomination_id":id,"expected_name":name});
        let server = &server;
        async move { run(server, "submit_nomination", args).await }
    };
    assert!(send("n1", "Other").await.is_err());
    assert!(send("n2", "Launch").await.is_err());
    submit.assert_calls_async(0).await;
    send("n1", "Launch").await.unwrap();
    submit.assert_calls_async(1).await;
}

#[tokio::test]
async fn keywords_and_asset_sets_target_their_owner() {
    let server = MockServer::start_async().await;
    let path = "/v1/appCustomProductPageLocalizations/l1/relationships/searchKeywords";
    let linkage = json!({"data":[{"type":"appKeywords","id":"k 1"}]});
    let add = server
        .mock_async(|when, then| {
            when.method(POST).path(path).json_body(linkage.clone());
            then.status(204);
        })
        .await;
    let remove = server
        .mock_async(|when, then| {
            when.method(DELETE).path(path).json_body(linkage.clone());
            then.status(204);
        })
        .await;
    let set = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/appPreviewSets").json_body(json!({"data":{
                "type":"appPreviewSets","attributes":{"previewType":"IPHONE_67"},
                "relationships":{"appStoreVersionExperimentTreatmentLocalization":{"data":{"type":"appStoreVersionExperimentTreatmentLocalizations","id":"t1"}}}
            }}));
            then.status(201).json_body(json!({"data":{"id":"s1"}}));
        })
        .await;
    let sets = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/appCustomProductPageLocalizations/l1/appScreenshotSets")
                .query_param("include", "appScreenshots");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let args = json!({"owner_type":"custom_product_page_localization","owner_id":"l1","keyword_ids":["k 1"]});
    run(&server, "add_search_keywords", args.clone())
        .await
        .unwrap();
    run(&server, "remove_search_keywords", args).await.unwrap();
    run(&server, "create_merchandising_asset_set", json!({"asset_kind":"preview","owner_type":"experiment_treatment","localization_id":"t1","display_type":"IPHONE_67"})).await.unwrap();
    run(&server, "list_merchandising_asset_sets", json!({"asset_kind":"screenshot","owner_type":"custom_product_page","localization_id":"l1"})).await.unwrap();
    for mock in [add, remove, set, sets] {
        mock.assert_calls_async(1).await;
    }
}

#[tokio::test]
async fn media_is_reserved_transferred_and_committed_without_leaking_urls() {
    let server = MockServer::start_async().await;
    let part = server.url("/part?signature=secret");
    server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/appClipHeaderImages").json_body(json!({"data":{
                "type":"appClipHeaderImages","attributes":{"fileName":"a.png","fileSize":3},
                "relationships":{"appClipDefaultExperienceLocalization":{"data":{"type":"appClipDefaultExperienceLocalizations","id":"l1"}}}
            }}));
            then.status(201).json_body(json!({"data":{"id":"m1","attributes":{"uploadOperations":[
                {"method":"PUT","url":part,"offset":0,"length":3,"requestHeaders":[{"name":"x-part","value":"1"}]}
            ]}}}));
        })
        .await;
    let transfer = server
        .mock_async(|when, then| {
            when.method(PUT)
                .path("/part")
                .header("x-part", "1")
                .header_missing("authorization")
                .body("abc");
            then.status(200);
        })
        .await;
    let commit = server
        .mock_async(|when, then| {
            when.method(PATCH).path("/v1/appClipHeaderImages/m1").json_body(json!({"data":{
                "type":"appClipHeaderImages","id":"m1",
                "attributes":{"uploaded":true,"sourceFileChecksum":"900150983cd24fb0d6963f7d28e17f72"}
            }}));
            then.status(200).json_body(json!({"data":{"id":"m1","attributes":{"uploadOperations":[{"url":"https://x/?signature=secret"}]}}}));
        })
        .await;
    let args = json!({"localization_id":"l1","file_name":"a.png","file_data_base64":"YWJj"});
    let output = run(&server, "upload_app_clip_header_image", args)
        .await
        .unwrap();
    assert!(!output.to_string().contains("secret"));
    transfer.assert_calls_async(1).await;
    commit.assert_calls_async(1).await;
}

#[tokio::test]
async fn failed_transfer_is_not_retried_or_committed() {
    let server = MockServer::start_async().await;
    let part = server.url("/part?signature=secret");
    server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/appEventVideoClips");
            then.status(201).json_body(json!({"data":{"id":"v1","attributes":{"uploadOperations":[{"method":"PUT","url":part,"offset":0,"length":3}]}}}));
        })
        .await;
    let transfer = server
        .mock_async(|when, then| {
            when.method(PUT).path("/part");
            then.status(503);
        })
        .await;
    let commit = server
        .mock_async(|when, then| {
            when.method(PATCH);
            then.status(200);
        })
        .await;
    let args = json!({"localization_id":"l1","media_kind":"video_clip","asset_type":"EVENT_CARD","file_name":"a.mp4","file_data_base64":"YWJj"});
    let error = run(&server, "upload_app_event_media", args)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("v1 was reserved"));
    assert!(!format!("{error:#}").contains("secret"));
    transfer.assert_calls_async(1).await;
    commit.assert_calls_async(0).await;
}

#[tokio::test]
async fn server_errors_on_writes_are_uncertain_and_sent_once() {
    let server = MockServer::start_async().await;
    let write = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(500);
        })
        .await;
    let args = json!({"treatment_id":"t1","locale":"ja"});
    let name = "create_app_store_version_experiment_treatment_localization";
    let error = run(&server, name, args).await.unwrap_err();
    assert!(error.to_string().contains("outcome uncertain"));
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn file_paths_obey_the_transport_policy() {
    use crate::notary::LocalFilePolicy;
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500);
        })
        .await;
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "abc").unwrap();
    let client = client(&server).with_notary_file_policy(LocalFilePolicy::Disabled);
    let args = json!({"localization_id":"l1","file_name":"a.png","file_path":file.path()});
    let error = handle(&client, "upload_app_clip_header_image", &args)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("disabled"));
    any.assert_calls_async(0).await;
}
