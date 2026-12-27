//! Offline stdio regressions for the whole tool surface. Every child gets an
//! empty environment, a temporary HOME, a throwaway key and a loopback proxy
//! that drops connections, so nothing can reach Apple. The proxy counts
//! connections, which proves whether a call was refused before HTTP.
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use tempfile::TempDir;

struct Server {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    hits: Arc<AtomicUsize>,
    next_id: u64,
    _home: TempDir,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn dead_proxy() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            // Count before dropping: the client only fails after the drop.
            seen.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (url, hits)
}

/// A command with public API, reviewer and (on Unix) Developer surfaces.
fn configured(arg: &str, home: &TempDir, proxy: &str) -> Command {
    let key = p256::SecretKey::random(&mut rand_core::OsRng);
    let key_path = home.path().join("key.p8");
    std::fs::write(&key_path, key.to_pkcs8_pem(LineEnding::LF).unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
    command
        .arg(arg)
        .env_clear()
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("HTTP_PROXY", proxy)
        .env("HTTPS_PROXY", proxy)
        .env("ALL_PROXY", proxy)
        .env("ASC_ISSUER_ID", "00000000-0000-0000-0000-000000000000")
        .env("ASC_KEY_ID", "TESTKEY000")
        .env("ASC_PRIVATE_KEY_PATH", key_path)
        .env("ASC_REVIEWER_ONLY", "1");
    if cfg!(unix) {
        command.env("ASC_DEVELOPER_APP_GROUPS_ENABLED", "true");
    }
    command
}

impl Server {
    fn start(read_only: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (proxy, hits) = dead_proxy();
        let mut command = configured("serve", &home, &proxy);
        if read_only {
            command.env("ASC_READ_ONLY", "true");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            stdin: child.stdin.take().unwrap(),
            child,
            lines,
            hits,
            next_id: 0,
            _home: home,
        };
        let response = server.rpc(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"surface","version":"1"}}),
        );
        assert!(response["result"].is_object(), "{response}");
        server
    }

    /// One request at a time: the server caps concurrent calls.
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let request = json!({"jsonrpc":"2.0","id":self.next_id,"method":method,"params":params});
        writeln!(self.stdin, "{request}").unwrap();
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("no response to {request}"));
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], self.next_id);
        response
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.rpc("tools/call", json!({"name":name,"arguments":arguments}))
    }

    /// All pages of tools/list.
    fn list(&mut self) -> Vec<Value> {
        let mut tools = Vec::new();
        let mut cursors = HashSet::new();
        let mut params = json!({});
        loop {
            let response = self.rpc("tools/list", params);
            tools.extend(response["result"]["tools"].as_array().unwrap().clone());
            let Some(cursor) = response["result"]["nextCursor"].as_str() else {
                return tools;
            };
            assert!(cursors.insert(cursor.to_owned()), "repeated cursor");
            params = json!({ "cursor": cursor });
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn name(tool: &Value) -> &str {
    tool["name"].as_str().unwrap()
}
fn names(tools: &[Value]) -> BTreeSet<String> {
    tools.iter().map(|tool| name(tool).to_owned()).collect()
}
fn read_only_hint(tool: &Value) -> bool {
    tool["annotations"]["readOnlyHint"] == true
}

fn check_schema(schema: &Value, path: &str) {
    let object = schema
        .as_object()
        .unwrap_or_else(|| panic!("{path}: schema must be an object"));
    if let Some(kind) = object.get("type") {
        let kinds = kind
            .as_array()
            .map_or(std::slice::from_ref(kind), |a| a.as_slice());
        for kind in kinds {
            let known = [
                "object", "array", "string", "integer", "number", "boolean", "null",
            ];
            assert!(
                kind.as_str().is_some_and(|k| known.contains(&k)),
                "{path}: type {kind}"
            );
        }
    }
    if let Some(values) = object.get("enum") {
        let values = values.as_array().expect(path);
        assert!(!values.is_empty(), "{path}: empty enum");
        let unique: HashSet<String> = values.iter().map(Value::to_string).collect();
        assert_eq!(unique.len(), values.len(), "{path}: repeated enum value");
    }
    let properties = object.get("properties").map(|p| p.as_object().expect(path));
    for (key, property) in properties.into_iter().flatten() {
        check_schema(property, &format!("{path}.{key}"));
    }
    if let Some(required) = object.get("required") {
        let mut seen = HashSet::new();
        for key in required.as_array().expect(path) {
            let key = key.as_str().expect(path);
            assert!(seen.insert(key), "{path}: {key} required twice");
            // Nested combinator branches may require a parent's property.
            if let Some(properties) = properties {
                assert!(
                    properties.contains_key(key),
                    "{path}: {key} is not declared"
                );
            }
        }
    }
    if let Some(items) = object.get("items") {
        check_schema(items, &format!("{path}[]"));
    }
    for combinator in ["oneOf", "anyOf", "allOf"] {
        for branch in object
            .get(combinator)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            assert!(branch.is_object(), "{path}.{combinator}");
        }
    }
}

#[test]
fn full_surface_has_unique_names_and_valid_descriptors() {
    let mut server = Server::start(false);
    let tools = server.list();
    assert_eq!(names(&tools).len(), tools.len(), "duplicate tool names");
    for tool in &tools {
        let name = name(tool);
        assert!(
            (1..=128).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)),
            "invalid name {name:?}"
        );
        assert!(
            tool["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{name}: description"
        );
        assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
        assert!(tool["inputSchema"]["properties"].is_object(), "{name}");
        check_schema(&tool["inputSchema"], name);
        let annotations = &tool["annotations"];
        assert!(annotations["readOnlyHint"].is_boolean(), "{name}");
        assert!(
            !(read_only_hint(tool) && annotations["destructiveHint"] == true),
            "{name}: read-only and destructive"
        );
    }
    // Each surface contributed, so the checks above were not vacuous.
    let listed = names(&tools);
    let mut expected = vec!["list_apps", "create_bundle_id", "list_review_apps"];
    if cfg!(unix) {
        expected.push("get_developer_connection_status");
    }
    for name in expected {
        assert!(listed.contains(name), "{name} is not listed");
    }
    assert_eq!(server.hits(), 0, "listing must not use the network");
}

#[test]
fn every_listed_tool_is_callable_and_unlisted_names_are_not() {
    let mut server = Server::start(false);
    for tool in server.list() {
        let name = name(&tool).to_owned();
        // A non-object can never pass validation, so no handler runs.
        let response = server.call(&name, json!([]));
        assert!(response["error"].is_null(), "{name}: {response}");
        assert_eq!(response["result"]["isError"], true, "{name}: {response}");
    }
    for name in ["missing_tool", "LIST_APPS", "list_apps ", ""] {
        let response = server.call(name, json!({}));
        assert_eq!(response["error"]["code"], -32601, "{name:?}: {response}");
        let modern = server.rpc(
            "tools/call",
            json!({"name":name,"arguments":{},"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}}}),
        );
        assert_eq!(modern["error"]["code"], -32602, "{name:?}: {modern}");
    }
    assert_eq!(server.hits(), 0);
    // Control: a valid call does reach the proxy, so a zero count means something.
    let response = server.call("list_apps", json!({}));
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(server.hits() > 0, "the proxy does not see API traffic");
}

/// Either hidden from dispatch, or refused with a reason that names the mode.
fn assert_refused(name: &str, response: &Value) {
    if !response["error"].is_null() {
        let code = response["error"]["code"].as_i64();
        assert!(matches!(code, Some(-32601 | -32602)), "{name}: {response}");
        return;
    }
    assert_eq!(response["result"]["isError"], true, "{name}: {response}");
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase();
    assert!(
        ["read-only", "read only", "read_only"]
            .iter()
            .any(|reason| text.contains(reason)),
        "{name} was not refused for read-only mode: {text}"
    );
}

#[test]
fn read_only_mode_filters_the_list_and_refuses_direct_writes() {
    let full = Server::start(false).list();
    let mut server = Server::start(true);
    let visible = server.list();
    for tool in &visible {
        assert!(read_only_hint(tool), "{} is listed", name(tool));
    }
    let listed = names(&visible);
    assert_eq!(listed.len(), visible.len(), "duplicate tool names");
    // Filtering hides writes only: every read stays available.
    for tool in full.iter().filter(|tool| read_only_hint(tool)) {
        assert!(listed.contains(name(tool)), "{} was hidden", name(tool));
    }
    for tool in full.iter().filter(|tool| !read_only_hint(tool)) {
        let name = name(tool);
        assert!(!listed.contains(name), "{name} is listed");
        // Invalid arguments keep this safe even if the refusal is missing.
        let response = server.call(name, json!([]));
        assert_refused(name, &response);
    }
    // Well-formed writes must be refused too, before any HTTP request.
    for (name, arguments) in [
        ("create_beta_group", json!({"app_id":"1","name":"x"})),
        ("delete_beta_group", json!({"group_id":"1"})),
        ("delete_user", json!({"user_id":"1"})),
        (
            "create_bundle_id",
            json!({"identifier":"com.example.x","name":"x","platform":"IOS"}),
        ),
    ] {
        let response = server.call(name, arguments);
        assert_refused(name, &response);
    }
    assert_eq!(server.hits(), 0, "a refused write reached the network");
}

#[test]
fn cli_lists_the_same_names_as_the_server() {
    let served = names(&Server::start(false).list());
    let home = tempfile::tempdir().unwrap();
    let (proxy, hits) = dead_proxy();
    let output = configured("tools", &home, &proxy)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    let printed = names(&printed);
    let differing: Vec<&String> = printed.symmetric_difference(&served).collect();
    assert!(differing.is_empty(), "CLI and server differ: {differing:?}");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}
