use super::{annotations::TABLE, vault::*, *};
use httpmock::{Method::GET, MockServer};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
};

fn args() -> Value {
    json!({"review_id": "r1", "response_body": "Thanks"})
}
async fn review(server: &MockServer, title: &str) -> usize {
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/customerReviews/r1");
            then.json_body(
                json!({"data":{"type":"customerReviews","id":"r1","attributes":{"title":title}}}),
            );
        })
        .await
        .id
}
async fn run(
    server: &MockServer,
    vault: &Vault,
    name: &str,
    args: &Value,
    now: u64,
) -> Result<Prepared> {
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    prepare_with(Some(&client), name, args, vault, &move || now).await
}
fn token(prepared: Prepared) -> String {
    let Prepared::Respond(value) = prepared else {
        panic!("expected a preview")
    };
    value["confirmation_token"].as_str().unwrap().to_owned()
}
fn confirm(mut args: Value, token: &str) -> Value {
    args["dry_run"] = json!(false);
    args["confirmation_token"] = json!(token);
    args
}
fn failure(result: Result<Prepared>) -> String {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error.to_string(),
    }
}
const TOOL: &str = "create_customer_review_response";

#[tokio::test]
async fn token_expires_at_the_limit_and_when_the_clock_goes_back() {
    let server = MockServer::start_async().await;
    review(&server, "a").await;
    for (at, allowed) in [
        (1000 + TOKEN_TTL_SECONDS - 1, true),
        (1000 + TOKEN_TTL_SECONDS, false),
        (999, false),
    ] {
        let vault = Vault::default();
        let token = token(run(&server, &vault, TOOL, &args(), 1000).await.unwrap());
        let result = run(&server, &vault, TOOL, &confirm(args(), &token), at).await;
        if allowed {
            assert!(matches!(result, Ok(Prepared::Proceed(value)) if value == args()));
        } else {
            assert!(failure(result).contains("expired"));
        }
    }
}

#[tokio::test]
async fn token_that_expires_during_the_state_read_is_refused() {
    let server = MockServer::start_async().await;
    review(&server, "a").await;
    let vault = Vault::default();
    let token = token(run(&server, &vault, TOOL, &args(), 1000).await.unwrap());
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    // First reading: just inside the limit. Second, after the GET: at the limit.
    let time = AtomicU64::new(1000 + TOKEN_TTL_SECONDS - 1);
    let clock = || time.fetch_add(1, Ordering::SeqCst);
    let args = confirm(args(), &token);
    let result = prepare_with(Some(&client), TOOL, &args, &vault, &clock).await;
    assert!(failure(result).contains("expired"));
}

#[tokio::test]
async fn changed_state_ends_the_token() {
    let server = MockServer::start_async().await;
    let first = review(&server, "a").await;
    let vault = Vault::default();
    let token = token(run(&server, &vault, TOOL, &args(), 1).await.unwrap());
    httpmock::Mock::new(first, &server).delete_async().await;
    review(&server, "b").await;
    let args = confirm(args(), &token);
    assert!(failure(run(&server, &vault, TOOL, &args, 2).await).contains("changed since"));
    assert!(failure(run(&server, &vault, TOOL, &args, 2).await).contains("already used"));
}

#[tokio::test]
async fn concurrent_confirmations_let_exactly_one_through() {
    let server = MockServer::start_async().await;
    review(&server, "a").await;
    let vault = Vault::default();
    let token = token(run(&server, &vault, TOOL, &args(), 1).await.unwrap());
    let args = confirm(args(), &token);
    let (a, b, c) = tokio::join!(
        run(&server, &vault, TOOL, &args, 2),
        run(&server, &vault, TOOL, &args, 2),
        run(&server, &vault, TOOL, &args, 2)
    );
    let passed = [a, b, c].iter().filter(|r| r.is_ok()).count();
    assert_eq!(passed, 1);
}

#[tokio::test]
async fn other_tools_pass_through_without_a_client() {
    let input = json!({"dry_run": true, "confirmation_token": "x", "other": null});
    let result = prepare(None, "create_beta_group", &input).await.unwrap();
    assert!(matches!(result, Prepared::Proceed(value) if value == input));
}

#[test]
fn pending_previews_are_bounded_and_drop_the_oldest() {
    let vault = Vault::default();
    let issue = |now| vault.issue("b".into(), "s".into(), now).unwrap().0;
    let tokens: Vec<_> = (0..=MAX_PENDING as u64).map(issue).collect();
    let now = MAX_PENDING as u64;
    assert!(vault.check(&tokens[0], "b", now).is_err());
    assert!(vault.check(&tokens[1], "b", now).is_ok());
    assert!(vault.check(tokens.last().unwrap(), "b", now).is_ok());
}

#[test]
fn fingerprints_ignore_key_order_but_not_values_or_list_order() {
    let parse = |text: &str| fingerprint(&serde_json::from_str(text).unwrap());
    assert_eq!(parse(r#"{"a":1,"b":[1,2]}"#), parse(r#"{"b":[1,2],"a":1}"#));
    assert_ne!(parse(r#"{"b":[1,2]}"#), parse(r#"{"b":[2,1]}"#));
    assert_ne!(parse(r#"{"a":"1"}"#), parse(r#"{"a":1}"#));
}

#[test]
fn every_catalogue_write_is_reviewed_exactly_once() {
    let catalogue: BTreeSet<_> = crate::catalog::catalogue()
        .iter()
        .filter(|tool| tool["annotations"]["readOnlyHint"] != true)
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    let names: Vec<_> = TABLE
        .iter()
        .flat_map(|(_, names)| *names)
        .copied()
        .collect();
    let reviewed: BTreeSet<_> = names.iter().copied().collect();
    assert_eq!(names.len(), reviewed.len(), "a tool is listed twice");
    assert_eq!(reviewed, catalogue);
}

#[test]
fn enhance_sets_reviewed_hints_and_never_lowers_one() {
    let before = crate::catalog::tools();
    let mut after = before.clone();
    enhance(&mut after);
    enhance(&mut after);
    for (old, new) in before.iter().zip(&after) {
        let name = old["name"].as_str().unwrap();
        if let Some(effect) = annotations::effect(name) {
            let hint = &new["annotations"]["destructiveHint"];
            assert_eq!(*hint, effect.destructive(), "{name}");
            assert!(old["annotations"]["destructiveHint"] != true || *hint == true);
        }
        let guarded = GUARDED.contains(&name);
        assert_eq!(
            new["inputSchema"]["required"],
            old["inputSchema"]["required"]
        );
        assert_eq!(
            new["inputSchema"]["properties"]["dry_run"].is_object(),
            guarded
        );
        if guarded {
            assert_eq!(new["annotations"]["destructiveHint"], true, "{name}");
            let text = new["description"].as_str().unwrap();
            assert_eq!(text.matches("not human approval").count(), 1);
        } else {
            assert_eq!(old["description"], new["description"]);
        }
    }
    let known = |name: &&str| before.iter().any(|tool| tool["name"] == **name);
    assert!(GUARDED.iter().all(known));
}
