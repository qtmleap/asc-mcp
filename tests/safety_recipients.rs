//! A notification token covers the exact recipients, not only their number.
mod safety_common;
use httpmock::Mock;
use safety_common::{Host, accept, confirmed, host, testers};
use serde_json::{Value, json};

const TOOL: &str = "create_beta_build_notification";
const INDIVIDUAL: &str = "/v1/builds/b2/relationships/individualTesters";
const MEMBERS: &str = "/v1/betaGroups/gx/relationships/betaTesters";

fn args() -> Value {
    json!({"build_id": "b2"})
}
fn group(id: &str) -> Value {
    json!({"data":[{"type":"betaGroups","id":id,"attributes":{"name":"Same name","isInternalGroup":false}}]})
}

/// Build b2 without its recipients, which each test supplies.
async fn build() -> Host {
    let host = host().await;
    host.get(
        "/v1/builds/b2",
        json!({"data":{"type":"builds","id":"b2","attributes":{"version":"43","expired":false},
        "relationships":{"app":{"data":{"type":"apps","id":"app1"}}}}}),
    )
    .await;
    host
}
async fn list<'a>(host: &'a Host, path: &str, body: Value) -> Mock<'a> {
    host.query(path, "limit", "200", body).await
}
async fn assigned<'a>(host: &'a Host, id: &str) -> Mock<'a> {
    host.query("/v1/betaGroups", "filter[builds]", "b2", group(id))
        .await
}

#[tokio::test]
async fn replacing_a_recipient_at_the_same_count_ends_the_token() {
    for changed in ["individual", "member", "group"] {
        let host = build().await;
        let groups = assigned(&host, "gx").await;
        let individual = list(&host, INDIVIDUAL, testers(&["sentinel-a", "sentinel-b"])).await;
        let members = list(&host, MEMBERS, testers(&["sentinel-c"])).await;
        let preview = host.call(TOOL, &args()).await.unwrap();
        match changed {
            "individual" => {
                individual.delete_async().await;
                list(&host, INDIVIDUAL, testers(&["sentinel-a", "sentinel-z"])).await;
            }
            "member" => {
                members.delete_async().await;
                list(&host, MEMBERS, testers(&["sentinel-z"])).await;
            }
            _ => {
                groups.delete_async().await;
                assigned(&host, "gy").await;
                let path = "/v1/betaGroups/gy/relationships/betaTesters";
                list(&host, path, testers(&["sentinel-c"])).await;
            }
        }
        let writes = host.writes().await;
        let error = host.call(TOOL, &confirmed(&args(), &preview)).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("changed since"), "{changed}: {error}");
        assert!(!error.contains("sentinel"), "{error}");
        writes.assert_calls_async(0).await;
        // The display alone cannot show a swapped tester: only the binding can.
        let after = host.call(TOOL, &args()).await.unwrap();
        if changed != "group" {
            assert_eq!(after["current_state"], preview["current_state"]);
        }
        for value in [&preview, &after] {
            assert!(!value.to_string().contains("sentinel"), "{value}");
        }
    }
}

#[tokio::test]
async fn a_different_order_is_the_same_audience() {
    let host = build().await;
    assigned(&host, "gx").await;
    list(&host, MEMBERS, testers(&[])).await;
    let first = list(&host, INDIVIDUAL, testers(&["a", "b", "c"])).await;
    let preview = host.call(TOOL, &args()).await.unwrap();
    first.delete_async().await;
    list(&host, INDIVIDUAL, testers(&["c", "a", "b"])).await;
    let write = accept(&host.mock, &preview["requests"][0]).await;
    host.call(TOOL, &confirmed(&args(), &preview))
        .await
        .unwrap();
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn recipients_on_later_pages_are_bound() {
    let host = build().await;
    assigned(&host, "gx").await;
    list(&host, INDIVIDUAL, testers(&[])).await;
    let ids: Vec<_> = (0..200).map(|n| format!("sentinel-{n}")).collect();
    let mut page = testers(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    page["links"]["next"] = json!(format!("{}{MEMBERS}?cursor=2", host.mock.base_url()));
    page["meta"]["paging"]["total"] = json!(201);
    list(&host, MEMBERS, page).await;
    let last = |id: &str| {
        let mut page = testers(&[id]);
        page["meta"]["paging"]["total"] = json!(201);
        page
    };
    let second = host.query(MEMBERS, "cursor", "2", last("sentinel-x")).await;
    let preview = host.call(TOOL, &args()).await.unwrap();
    let state = &preview["current_state"];
    assert_eq!(state["beta_groups"][1]["tester_count"], 201);
    second.delete_async().await;
    host.query(MEMBERS, "cursor", "2", last("sentinel-y")).await;
    let writes = host.writes().await;
    let error = host.call(TOOL, &confirmed(&args(), &preview)).await;
    assert!(error.unwrap_err().to_string().contains("changed since"));
    writes.assert_calls_async(0).await;
}

#[tokio::test]
async fn incomplete_or_shifting_recipient_lists_get_no_token() {
    let mut short = testers(&["sentinel-a", "sentinel-b"]);
    short["meta"]["paging"]["total"] = json!(3);
    let mut unnamed = testers(&["sentinel-a"]);
    unnamed["data"][0]["id"] = Value::Null;
    for (body, expected) in [
        (short, "incomplete list"),
        (
            testers(&["sentinel-a", "sentinel-a"]),
            "changed while it was read",
        ),
        (unnamed, "without an ID"),
        (json!({"data":null}), "unexpected list"),
    ] {
        for path in [INDIVIDUAL, MEMBERS] {
            let host = build().await;
            assigned(&host, "gx").await;
            list(&host, path, body.clone()).await;
            let other = if path == MEMBERS { INDIVIDUAL } else { MEMBERS };
            list(&host, other, testers(&[])).await;
            let writes = host.writes().await;
            let error = host.call(TOOL, &args()).await.unwrap_err().to_string();
            assert!(error.contains(expected), "{path}: {error}");
            assert!(!error.contains("sentinel"), "{error}");
            writes.assert_calls_async(0).await;
        }
    }
}
