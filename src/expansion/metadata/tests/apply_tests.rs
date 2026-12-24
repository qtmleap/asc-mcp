use super::*;
use httpmock::{
    Method::{GET, PATCH, POST},
    Mock,
};

const LIST: &str = "/v1/appStoreVersions/v/appStoreVersionLocalizations";

async fn list<'a>(server: &'a MockServer, rows: &Value) -> Mock<'a> {
    let body = json!({"data":rows});
    server
        .mock_async(|when, then| {
            when.method(GET).path(LIST);
            then.status(200).json_body(body);
        })
        .await
}
async fn one<'a>(server: &'a MockServer, id: &str, locale: &str, description: &str) -> Mock<'a> {
    let body = json!({"data":localization(id, locale, json!({"description":description}))});
    server
        .mock_async(|when, then| {
            when.method(GET)
                .path(format!("/v1/appStoreVersionLocalizations/{id}"));
            then.status(200).json_body(body);
        })
        .await
}
/// Plans "New" for en-US and ja, whose description is "Old", plus a new fr-FR.
async fn planned(server: &MockServer) -> String {
    let head = version("v", "app", "PREPARE_FOR_SUBMISSION");
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/appStoreVersions/v");
            then.status(200).json_body(head);
        })
        .await;
    let rows = json!([
        localization("l1", "en-US", json!({"description":"Old"})),
        localization("l2", "ja", json!({"description":"Old"}))
    ]);
    let current = list(server, &rows).await;
    let changes: Vec<_> = ["en-US", "fr-FR", "ja"]
        .iter()
        .map(|locale| json!({"locale":locale,"description":"New"}))
        .collect();
    let args = json!({"version_id":"v","create_missing_locales":true,"changes":changes});
    let output = run(server, "plan_metadata_update", args).await.unwrap();
    assert_eq!(output["changes"].as_array().unwrap().len(), 3);
    current.delete_async().await;
    output["plan_id"].as_str().unwrap().to_owned()
}
async fn written<'a>(server: &'a MockServer, id: &'static str, status: u16) -> Mock<'a> {
    let body = json!({"data":{"type":"appStoreVersionLocalizations","id":id,"attributes":{"description":"New"}}});
    let answer = if status == 200 {
        json!({"data":localization(id, "xx", json!({"description":"New"}))})
    } else {
        json!({"errors":[{"code":"ENTITY_ERROR","detail":"refused"}]})
    };
    server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path(format!("/v1/appStoreVersionLocalizations/{id}"))
                .json_body(body);
            then.status(status)
                .header("content-type", "application/json")
                .json_body(answer);
        })
        .await
}
fn original() -> Value {
    json!([
        localization("l1", "en-US", json!({"description":"Old"})),
        localization("l2", "ja", json!({"description":"Old"}))
    ])
}
fn statuses(output: &Value) -> Vec<String> {
    output["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| format!("{} {}", item["locale"], item["status"]).replace('"', ""))
        .collect()
}

#[tokio::test]
async fn applies_only_planned_fields_once() {
    let server = MockServer::start_async().await;
    let plan = planned(&server).await;
    list(&server, &original()).await;
    one(&server, "l1", "en-US", "Old").await;
    one(&server, "l2", "ja", "Old").await;
    let first = written(&server, "l1", 200).await;
    let second = written(&server, "l2", 200).await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/appStoreVersionLocalizations").json_body(json!({"data":{
                "type":"appStoreVersionLocalizations","attributes":{"locale":"fr-FR","description":"New"},
                "relationships":{"appStoreVersion":{"data":{"type":"appStoreVersions","id":"v"}}}
            }}));
            then.status(201).json_body(json!({"data":localization("l3", "fr-FR", json!({"description":"New"}))}));
        })
        .await;
    let output = run(&server, "apply_metadata_plan", json!({"plan_id":plan}))
        .await
        .unwrap();
    assert_eq!(output["status"], "applied", "{output}");
    assert_eq!(output["written"], 3);
    for mock in [&first, &second, &create] {
        mock.assert_calls_async(1).await;
    }
    let again = run(&server, "apply_metadata_plan", json!({"plan_id":plan})).await;
    assert!(again.is_err());
    first.assert_calls_async(1).await;
}

#[tokio::test]
async fn changed_remote_text_blocks_the_whole_plan() {
    let server = MockServer::start_async().await;
    let plan = planned(&server).await;
    let mut rows = original();
    rows[1]["attributes"]["description"] = json!("Edited in the web UI");
    list(&server, &rows).await;
    let writes = server
        .mock_async(|when, then| {
            when.is_true(|request| request.method_str() != "GET");
            then.status(200).json_body(json!({}));
        })
        .await;
    let output = run(&server, "apply_metadata_plan", json!({"plan_id":plan}))
        .await
        .unwrap();
    assert_eq!(output["status"], "stale");
    assert_eq!(statuses(&output), ["ja stale"]);
    let conflict = &output["results"][0]["conflicts"][0];
    assert_eq!(conflict["planned_old"], "Old");
    assert_eq!(conflict["current"], "Edited in the web UI");
    writes.assert_calls_async(0).await;
}

#[tokio::test]
async fn reports_partial_success_per_locale_without_retrying() {
    let server = MockServer::start_async().await;
    let plan = planned(&server).await;
    list(&server, &original()).await;
    one(&server, "l1", "en-US", "Old").await;
    // Changed between the first comparison and this locale's turn.
    one(&server, "l2", "ja", "Raced").await;
    let refused = written(&server, "l1", 409).await;
    let raced = written(&server, "l2", 200).await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(503);
        })
        .await;
    let output = run(&server, "apply_metadata_plan", json!({"plan_id":plan}))
        .await
        .unwrap();
    assert_eq!(
        statuses(&output),
        ["en-US failed", "fr-FR outcome_unknown", "ja stale"]
    );
    assert_eq!(output["status"], "partial");
    assert_eq!(output["results"][0]["error"]["status"], 409);
    assert_eq!(output["results"][1]["observed"], "not_created");
    refused.assert_calls_async(1).await;
    create.assert_calls_async(1).await;
    raced.assert_calls_async(0).await;
}

#[tokio::test]
async fn stops_when_access_is_refused() {
    let server = MockServer::start_async().await;
    let plan = planned(&server).await;
    list(&server, &original()).await;
    one(&server, "l1", "en-US", "Old").await;
    let refused = written(&server, "l1", 403).await;
    let output = run(&server, "apply_metadata_plan", json!({"plan_id":plan}))
        .await
        .unwrap();
    assert_eq!(output["status"], "failed");
    assert_eq!(
        statuses(&output),
        ["en-US failed", "fr-FR not_attempted", "ja not_attempted"]
    );
    refused.assert_calls_async(1).await;
}

/// Plans "Old" to "New" for en-US only; Apple answers the write with `answer`.
async fn edited<'a>(server: &'a MockServer, answer: &str) -> (String, Mock<'a>) {
    let head = version("v", "app", "PREPARE_FOR_SUBMISSION");
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/appStoreVersions/v");
            then.status(200).json_body(head);
        })
        .await;
    list(server, &original()).await;
    let args = json!({"version_id":"v","changes":[{"locale":"en-US","description":"New"}]});
    let plan = run(server, "plan_metadata_update", args).await.unwrap();
    let body = json!({"data":localization("l1", "en-US", json!({"description":answer}))});
    let write = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/appStoreVersionLocalizations/l1");
            then.status(200).json_body(body);
        })
        .await;
    (plan["plan_id"].as_str().unwrap().to_owned(), write)
}
/// Applies while the first read of l1 shows "Old" and later ones `later`
/// (status and stored text).
async fn applied_then(server: &MockServer, plan: &str, later: (u16, &str)) -> Value {
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let old = json!({"data":localization("l1", "en-US", json!({"description":"Old"}))});
    let new = json!({"data":localization("l1", "en-US", json!({"description":later.1}))});
    let status = later.0;
    let reread = server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/appStoreVersionLocalizations/l1");
            then.respond_with(move |_: &httpmock::HttpMockRequest| {
                let first = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                let (status, body) = if first { (200, &old) } else { (status, &new) };
                httpmock::HttpMockResponse::builder()
                    .status(status)
                    .body(body.to_string())
                    .build()
            });
        })
        .await;
    let output = run(server, "apply_metadata_plan", json!({"plan_id":plan}))
        .await
        .unwrap();
    assert_eq!(reread.calls_async().await, 2, "one check and one re-read");
    output
}

#[tokio::test]
async fn a_differing_answer_that_reads_back_correctly_is_applied() {
    let server = MockServer::start_async().await;
    let (plan, write) = edited(&server, "Old").await;
    let output = applied_then(&server, &plan, (200, "New")).await;
    assert_eq!(output["status"], "applied");
    assert_eq!(
        (&output["written"], &output["mismatched"]),
        (&json!(1), &json!(0))
    );
    assert!(output["results"][0].get("mismatches").is_none());
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn text_that_stays_different_is_a_mismatch_not_a_success() {
    let server = MockServer::start_async().await;
    let (plan, write) = edited(&server, "Nw").await;
    let output = applied_then(&server, &plan, (200, "Nw")).await;
    assert_eq!(output["status"], "partial");
    assert_eq!(
        (&output["written"], &output["mismatched"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(statuses(&output), ["en-US mismatch"]);
    assert_eq!(
        output["results"][0]["mismatches"],
        json!([{"field":"description","requested":"New","stored":"Nw"}])
    );
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn a_failed_reread_leaves_the_write_unverified() {
    for status in [403, 404] {
        let server = MockServer::start_async().await;
        let (plan, write) = edited(&server, "Nw").await;
        let output = applied_then(&server, &plan, (status, "")).await;
        assert_eq!(output["status"], "partial");
        assert_eq!(
            (&output["written"], &output["unverified"]),
            (&json!(0), &json!(1))
        );
        assert_eq!(statuses(&output), ["en-US unverified"]);
        assert_eq!(
            output["results"][0]["unverified_fields"],
            json!(["description"])
        );
        write.assert_calls_async(1).await;
    }
}
