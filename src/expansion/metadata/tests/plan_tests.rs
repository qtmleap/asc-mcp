use super::*;
use httpmock::Method::GET;

async fn mock_version(server: &MockServer, id: &'static str, app: &str, rows: Value) {
    let head = version(id, app, "PREPARE_FOR_SUBMISSION");
    server
        .mock_async(|when, then| {
            when.method(GET).path(format!("/v1/appStoreVersions/{id}"));
            then.status(200).json_body(head);
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path(format!(
                "/v1/appStoreVersions/{id}/appStoreVersionLocalizations"
            ));
            then.status(200).json_body(json!({"data":rows}));
        })
        .await;
}

#[tokio::test]
async fn violations_are_reported_together_before_any_request() {
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500);
        })
        .await;
    let output = run(&server, "plan_metadata_update", json!({"version_id":"v","app_info_id":"i","changes":[
        {"locale":"en-US","name":null,"promotional_text":"é".repeat(171),"support_url":"example.com"},
        {"locale":"ja","subtitle":"x".repeat(31),"keywords":"","description":"x".repeat(4000)}
    ]}))
    .await
    .unwrap();
    assert_eq!(output["status"], "invalid");
    assert!(output.get("plan_id").is_none());
    let mut codes: Vec<_> = output["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| format!("{} {} {}", v["locale"], v["field"], v["code"]).replace('"', ""))
        .collect();
    codes.sort();
    assert_eq!(
        codes,
        [
            "en-US name cannot_clear",
            "en-US promotional_text too_long",
            "en-US support_url invalid_url",
            "ja keywords empty",
            "ja subtitle too_long",
        ]
    );
    let long = &output["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["field"] == "promotional_text")
        .unwrap();
    assert_eq!(
        (&long["length"], &long["over_by"]),
        (&json!(171), &json!(1))
    );
    any.assert_calls_async(0).await;
}

#[tokio::test]
async fn plan_shows_old_and_new_and_copies_from_an_earlier_version() {
    let server = MockServer::start_async().await;
    mock_version(
        &server,
        "new",
        "app",
        json!([
            localization(
                "n1",
                "en-US",
                json!({"description":"Old","keywords":"a,b","whatsNew":null})
            ),
            localization("n2", "ja", json!({"description":""}))
        ]),
    )
    .await;
    mock_version(
        &server,
        "prev",
        "app",
        json!([
            localization(
                "p1",
                "en-US",
                json!({"description":"Prev","keywords":"a,b","whatsNew":"Fixes"})
            ),
            localization(
                "p2",
                "ja",
                json!({"description":"前","keywords":"あ".repeat(60)})
            ),
            localization("p3", "fr-FR", json!({"description":"Avant"}))
        ]),
    )
    .await;
    let output = run(
        &server,
        "plan_metadata_update",
        json!({
            "version_id":"new","copy_from_version_id":"prev",
            "changes":[{"locale":"en-US","description":"Mine"}]
        }),
    )
    .await
    .unwrap();
    assert_eq!(output["status"], "planned");
    assert_eq!(output["plan_id"].as_str().unwrap().len(), 64);
    let changes = output["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(
        changes[0]["fields"],
        json!([{"field":"description","old":"Old","new":"Mine","old_length":3,"new_length":4,"limit":4000}])
    );
    assert_eq!(changes[1]["locale"], "ja");
    assert_eq!(changes[1]["fields"][0]["old"], Value::Null);
    assert_eq!(output["skipped"][0]["locale"], "fr-FR");
    assert_eq!(output["warnings"][0]["code"], "keywords_over_100_bytes");
    assert_eq!(output["unchanged_fields"], 1);
}

#[tokio::test]
async fn a_version_of_another_app_is_refused() {
    let server = MockServer::start_async().await;
    let rows = json!([localization("n1", "en-US", json!({"description":"Old"}))]);
    mock_version(&server, "new", "app", rows.clone()).await;
    mock_version(&server, "other", "another", rows).await;
    let args = json!({"version_id":"new","copy_from_version_id":"other"});
    let error = run(&server, "plan_metadata_update", args)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("same app"));
}

#[tokio::test]
async fn snapshot_follows_pages_and_lists_missing_text() {
    let server = MockServer::start_async().await;
    let head = version("v", "app", "IN_REVIEW");
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/appStoreVersions/v");
            then.status(200).json_body(head);
        })
        .await;
    let path = "/v1/appStoreVersions/v/appStoreVersionLocalizations";
    server
        .mock_async(|when, then| {
            when.method(GET).path(path).query_param("cursor", "2");
            then.status(200)
                .json_body(json!({"data":[localization("l2", "ja", json!({"keywords":"あ"}))]}));
        })
        .await;
    let next = server.url(format!("{path}?cursor=2"));
    server
        .mock_async(|when, then| {
            when.method(GET).path(path).query_param_missing("cursor");
            then.status(200).json_body(json!({"data":[localization("l1", "en-US", json!({"description":"Hi"}))],"links":{"next":next}}));
        })
        .await;
    let output = run(&server, "get_metadata_snapshot", json!({"version_id":"v","fields":["description","keywords"],"locales":["ja","en-US","fr-FR"]}))
        .await
        .unwrap();
    let resource = &output["resources"][0];
    assert_eq!(resource["state"], "IN_REVIEW");
    assert_eq!(resource["localizations"].as_array().unwrap().len(), 2);
    assert_eq!(
        resource["localizations"][0]["fields"]["description"],
        json!({"length":2,"limit":4000,"text":"Hi"})
    );
    assert_eq!(
        resource["missing_text"],
        json!({"description":["ja"],"keywords":["en-US"]})
    );
    assert_eq!(resource["locales_not_found"], json!(["fr-FR"]));
}
