//! Order of the pre-dispatch checks, and the API profile named on writes.
use super::*;
use httpmock::{Method::GET, MockServer};
use std::sync::Arc;

async fn call(server: &Server, name: &str, args: Value, context: &Context) -> Value {
    let session = Session::default();
    session.initialized.store(true, Ordering::Release);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":args}});
    let response = server.dispatch_in(&request, &session, context).await;
    response.unwrap()["result"].clone()
}
fn server(api: ApiClient) -> Server {
    Server {
        api: Some(api),
        reviewer: None,
        developer: None,
    }
}
fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

/// Runs its body in a child process, because the policy comes from the
/// environment and other tests share this one.
#[tokio::test]
async fn settings_then_arguments_then_ownership_lookups() {
    const NAME: &str = "protocol::policy_tests::settings_then_arguments_then_ownership_lookups";
    if std::env::var_os("ASC_APP_ALLOWLIST").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env("ASC_APP_ALLOWLIST", "1")
            .env("ASC_TOOLS_DENY", "delete_beta_group")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{output}");
        assert!(output.contains("1 passed"), "{output}");
        return;
    }
    let mock = MockServer::start();
    let lookup = mock.mock(|when, then| {
        when.method(GET).path("/v1/builds/b1");
        then.json_body(json!({"data":{"type":"builds","id":"b1",
            "relationships":{"app":{"data":{"type":"apps","id":"2"}}}}}));
    });
    let server = server(ApiClient::with_endpoint(&mock.base_url()).unwrap());
    let context = Context {
        discovery: Arc::new(discovery::Config::from_env().unwrap()),
        ..Context::default()
    };

    // A switched-off tool is refused before its arguments are looked at.
    let denied = call(&server, "delete_beta_group", json!({"zz":1}), &context).await;
    assert_eq!(denied["isError"], true);
    assert!(!text(&denied).contains("zz"), "{denied}");
    assert!(text(&denied).contains("ASC_TOOLS_DENY"), "{denied}");

    // Bad arguments cost no ownership lookup.
    let unknown = call(
        &server,
        "get_build",
        json!({"build_id":"b1","zz":1}),
        &context,
    )
    .await;
    assert_eq!(unknown["isError"], true);
    assert!(text(&unknown).contains("zz"), "{unknown}");
    lookup.assert_calls(0);

    // Valid arguments reach the lookup, which finds a foreign app.
    let foreign = call(&server, "get_build", json!({"build_id":"b1"}), &context).await;
    assert_eq!(foreign["isError"], true);
    assert!(text(&foreign).contains("ASC_APP_ALLOWLIST"), "{foreign}");
    lookup.assert_calls(1);
}

#[tokio::test]
async fn public_api_writes_name_the_profile_on_success_and_error() {
    let mock = MockServer::start();
    mock.mock(|when, then| {
        when.path("/v1/betaGroups/g1");
        then.status(204);
    });
    mock.mock(|when, then| {
        when.path("/v1/betaGroups/g2");
        then.status(409);
    });
    mock.mock(|when, then| {
        when.path("/v1/apps/1");
        then.json_body(json!({"data":{"type":"apps","id":"1"}}));
    });
    let dir = tempfile::tempdir().unwrap();
    let (key, profiles) = (dir.path().join("key.p8"), dir.path().join("profiles.json"));
    {
        use p256::pkcs8::EncodePrivateKey;
        let pem = p256::SecretKey::random(&mut rand_core::OsRng)
            .to_pkcs8_pem(Default::default())
            .unwrap();
        std::fs::write(&key, pem.as_bytes()).unwrap();
    }
    let body =
        json!({"profiles":{"acme":{"key_type":"individual","key_id":"k","private_key_path":key}}});
    std::fs::write(&profiles, body.to_string()).unwrap();
    let client = ApiClient::from_lookup(|name| match name {
        "ASC_PROFILES_PATH" => Some(profiles.to_str().unwrap().into()),
        "ASC_PROFILE" => Some("acme".into()),
        _ => None,
    })
    .unwrap()
    .unwrap()
    .with_loopback_endpoint(&mock.base_url())
    .unwrap();
    let server = server(client);
    let context = Context::default();
    for (id, is_error) in [("g1", false), ("g2", true)] {
        let args = json!({"beta_group_id": id});
        let result = call(&server, "delete_beta_group", args, &context).await;
        assert_eq!(result["isError"], is_error, "{result}");
        assert_eq!(result["_meta"]["asc-mcp/profile"], "acme", "{result}");
    }
    let read = call(&server, "get_app", json!({"app_id":"1"}), &context).await;
    assert_eq!(read["isError"], false, "{read}");
    assert!(read["_meta"]["asc-mcp/profile"].is_null());

    // The protocol stamp must not replace the annotation.
    let modern = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"delete_beta_group","arguments":{"beta_group_id":"g1"},
        "_meta":{META_VERSION:MODERN,META_CAPABILITIES:{}}}});
    let response = server
        .dispatch_in(&modern, &Session::default(), &context)
        .await
        .unwrap();
    let meta = &response["result"]["_meta"];
    assert_eq!(meta["asc-mcp/profile"], "acme");
    assert!(meta["io.modelcontextprotocol/serverInfo"].is_object());
}
