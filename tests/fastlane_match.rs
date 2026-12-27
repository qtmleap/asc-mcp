//! Offline checks of the opt-in `match` tools through the real binary. The only
//! "fastlane" that can run is the shell script generated here.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio},
    time::Duration,
};

// Only macOS may start a sync, so these run the mock there.
#[cfg(target_os = "macos")]
#[path = "fastlane_match/shutdown.rs"]
mod shutdown;
#[cfg(target_os = "macos")]
#[path = "fastlane_match/sync.rs"]
mod sync;

const STATUS: &str = "get_fastlane_match_status";
const SYNC: &str = "sync_fastlane_match";
const PREFIX: &str = "ASC_FASTLANE_MATCH_";

fn appstore() -> Value {
    json!({"type":"appstore","platform":"ios"})
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        // macOS reaches the temporary directory through a symlink.
        let root = temp.path().canonicalize().unwrap();
        let fixture = Self { _temp: temp, root };
        for dir in ["home", "log", "bin", "project/fastlane/actions"] {
            fs::create_dir_all(fixture.path(dir)).unwrap();
        }
        // Everything beside the two pinned files must stay out of the staging area.
        for name in ["Matchfile", "Appfile", "Fastfile", ".env", ".env.default"] {
            fixture.write(&format!("project/fastlane/{name}"), "# synthetic\n", 0o600);
        }
        fixture.write("project/fastlane/actions/evil.rb", "# synthetic\n", 0o600);
        fixture.write("log/version", "2.237.0", 0o600);
        fixture.write("log/code", "0", 0o600);
        fixture.mock("bin/fastlane");
        fixture
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn text(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }
    fn write(&self, name: &str, text: &str, mode: u32) {
        fs::write(self.path(name), text).unwrap();
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(mode)).unwrap();
    }
    /// Behaviour comes from files in `log/`, so the pinned script never changes.
    fn mock(&self, name: &str) {
        let script = r#"#!/bin/sh
log='@LOG@'
if [ "$1" != match ]; then
  printf 'fastlane installation at path:\n/mock\nfastlane %s\n' "$(/bin/cat "$log/version")"
  exit 0
fi
printf '%s\n' "$@" > "$log/argv"
pwd > "$log/pwd"
/usr/bin/env > "$log/env"
/bin/ls -A . > "$log/cwd"
/bin/ls -A fastlane > "$log/staged"
/bin/cat fastlane/Matchfile > "$log/matchfile"
if [ -f "$log/hang" ]; then
  /bin/sleep 30 &
  echo "$$ $!" > "$log/pids"
  wait
fi
[ -f "$log/stdout" ] && /bin/cat "$log/stdout"
[ -f "$log/stderr" ] && /bin/cat "$log/stderr" >&2
exit "$(/bin/cat "$log/code")"
"#;
        self.write(name, &script.replace("@LOG@", &self.text("log")), 0o700);
    }
    fn ran(&self) -> bool {
        self.path("log/argv").exists()
    }
    /// Match switched on; `extra` wins. No App Store Connect credential exists.
    fn command(&self, arg: &str, enabled: bool, extra: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
        command
            .arg(arg)
            .env_clear()
            .env("HOME", self.path("home"))
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .stdin(Stdio::null());
        if enabled {
            command
                .env(format!("{PREFIX}ENABLED"), "true")
                .env(
                    format!("{PREFIX}MATCHFILE"),
                    self.path("project/fastlane/Matchfile"),
                )
                .env(format!("{PREFIX}BIN"), self.path("bin/fastlane"));
        }
        command.envs(extra.iter().copied());
        command
    }
    fn run(&self, arg: &str, enabled: bool, extra: &[(&str, &str)]) -> Output {
        self.command(arg, enabled, extra).output().unwrap()
    }
    /// Names printed by `asc-mcp tools`.
    fn cli_names(&self, enabled: bool, extra: &[(&str, &str)]) -> Vec<String> {
        let output = self.run("tools", enabled, extra);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{error}");
        names(&serde_json::from_slice(&output.stdout).unwrap())
    }
    /// An initialized stdio session answered one request at a time.
    fn serve(&self, enabled: bool, extra: &[(&str, &str)]) -> Session {
        let stderr = fs::File::create(self.path("log/server")).unwrap();
        let mut child = self
            .command("serve", enabled, extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        let mut session = Session {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            transcript: String::new(),
            last: 0,
        };
        let params = json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}});
        session.request("initialize", params);
        session
    }
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    transcript: String,
    last: u64,
}

impl Session {
    fn line(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.last += 1;
        self.line(json!({"jsonrpc":"2.0","id":self.last,"method":method,"params":params}));
        self.last
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).unwrap();
            assert!(read > 0, "server stopped before answering {method}");
            self.transcript.push_str(&line);
            let response: Value = serde_json::from_str(&line).unwrap();
            if response["id"] == id {
                return response;
            }
        }
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }
    fn tools(&mut self) -> Vec<Value> {
        let response = self.request("tools/list", json!({}));
        response["result"]["tools"].as_array().unwrap().clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn names(tools: &Value) -> Vec<String> {
    let tools = tools.as_array().unwrap().iter();
    let mut names: Vec<String> = tools
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

fn refused(response: &Value, reason: &str) {
    assert_eq!(response["result"]["isError"], true, "{response}");
    // Not the whole result: its content envelope always contains "type".
    let result = &response["result"];
    let message = format!(
        "{} {}",
        result["content"][0]["text"], result["structuredContent"]
    );
    assert!(message.contains(reason), "expected {reason}: {result}");
}

#[test]
fn disabled_by_default_exposes_nothing() {
    let fixture = Fixture::new();
    let baseline = fixture.cli_names(false, &[]);
    let off = |value| [("ASC_FASTLANE_MATCH_ENABLED", value)];
    let ignored = [
        off("0")[0],
        ("ASC_FASTLANE_MATCH_MATCHFILE", "relative"),
        ("ASC_FASTLANE_MATCH_ALLOWED_TYPES", "nuke"),
    ];
    for settings in [&[][..], &off("false"), &ignored] {
        assert_eq!(fixture.cli_names(false, settings), baseline);
        let mut session = fixture.serve(false, settings);
        let listed = names(&json!(session.tools()));
        for name in [STATUS, SYNC] {
            assert!(!baseline.contains(&name.to_owned()), "{name}");
            assert!(!listed.contains(&name.to_owned()), "{name}");
            let response = session.call(name, json!({}));
            assert_eq!(response["error"]["code"], -32601, "{response}");
        }
        // Without match there is nothing this server is configured for.
        assert!(!fixture.run("validate", false, settings).status.success());
    }
}

/// `@name` values are fixture paths.
#[rustfmt::skip]
const INVALID: &[(&str, &str)] = &[
    ("ENABLED", "yes"), ("ENABLED", ""), ("MATCHFILE", ""), ("MATCHFILE", "relative/Matchfile"),
    ("MATCHFILE", "@absent"), ("MATCHFILE", "@link"), ("MATCHFILE", "@open"), ("MATCHFILE", "@large"),
    ("APPFILE", "Appfile"), ("APPFILE", "@link"), ("APPFILE", "@open"),
    ("BIN", "fastlane"), ("BIN", "@absent"), ("BIN", "@bin/other"), ("BIN", "@home/fastlane"),
    ("ALLOWED_TYPES", "appstore,nuke"), ("ALLOWED_TYPES", ""), ("ALLOWED_PLATFORMS", "tvos"),
    ("TIMEOUT_SECS", "14"), ("TIMEOUT_SECS", "151"), ("TIMEOUT_SECS", "soon"),
];

#[test]
fn invalid_settings_stop_startup() {
    let fixture = Fixture::new();
    symlink(
        fixture.path("project/fastlane/Matchfile"),
        fixture.path("link"),
    )
    .unwrap();
    fixture.write("open", "# synthetic\n", 0o666);
    fixture.write("large", &"#".repeat((64 << 10) + 1), 0o600);
    fixture.mock("bin/other");
    fixture.write("home/fastlane", "#!/bin/sh\n", 0o600);
    for (key, value) in INVALID {
        let key = format!("{PREFIX}{key}");
        let value = value
            .strip_prefix('@')
            .map_or_else(|| value.to_string(), |name| fixture.text(name));
        for arg in ["serve", "validate", "tools"] {
            let output = fixture.run(arg, true, &[(key.as_str(), value.as_str())]);
            assert!(!output.status.success(), "{arg} accepted {key}={value}");
            assert!(output.stdout.is_empty(), "{arg} {key}={value}");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains(PREFIX), "{arg} {key}={value}: {error}");
        }
    }
    assert!(!fixture.ran());
}

#[test]
fn stdio_and_cli_list_the_same_annotated_tools() {
    let fixture = Fixture::new();
    let mut session = fixture.serve(true, &[]);
    let tools = session.tools();
    assert_eq!(fixture.cli_names(true, &[]), names(&json!(tools)));
    for (name, hints) in [
        (STATUS, [true, false, true, false]),
        (SYNC, [false, true, false, true]),
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).expect(name);
        let keys = ["readOnly", "destructive", "idempotent", "openWorld"];
        for (key, hint) in keys.iter().zip(hints) {
            assert_eq!(tool["annotations"][format!("{key}Hint")], hint, "{name}");
        }
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let sync = tools.iter().find(|t| t["name"] == SYNC).unwrap();
    for field in ["type", "platform"] {
        let required = sync["inputSchema"]["required"].as_array().unwrap();
        assert!(required.contains(&json!(field)), "{field}");
    }
    let output = fixture.run("validate", true, &[]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
}

#[test]
fn operator_policy_applies_to_match_tools() {
    let fixture = Fixture::new();
    // (setting, value, status allowed, sync allowed)
    for (key, value, status, sync) in [
        ("ASC_READ_ONLY", "true", true, false),
        ("ASC_TOOLSETS", "default", false, false),
        ("ASC_TOOLSETS", "signing", true, true),
        ("ASC_TOOLS_DENY", SYNC, true, false),
        ("ASC_TOOLS_DENY", STATUS, false, true),
        ("ASC_APP_ALLOWLIST", "123", true, false),
    ] {
        let mut session = fixture.serve(true, &[(key, value)]);
        let listed = names(&json!(session.tools()));
        // The app allowlist refuses calls without hiding tools.
        if key != "ASC_APP_ALLOWLIST" {
            assert_eq!(listed.contains(&STATUS.to_owned()), status, "{key}={value}");
            assert_eq!(listed.contains(&SYNC.to_owned()), sync, "{key}={value}");
        }
        let response = session.call(STATUS, json!({}));
        if status {
            assert_eq!(response["result"]["isError"], false, "{response}");
        } else {
            refused(&response, key);
        }
        if !sync {
            refused(&session.call(SYNC, appstore()), key);
        }
    }
    assert!(!fixture.ran());
}

#[tokio::test]
async fn http_neither_lists_nor_dispatches_match_tools() {
    struct Kill(Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let fixture = Fixture::new();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let root = fixture.text("project");
    let _server = Kill(
        fixture
            .command(
                "serve-http",
                true,
                &[("ASC_NOTARY_ALLOWED_DIRS", root.as_str())],
            )
            .args(["--addr", &format!("127.0.0.1:{port}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for attempt in 0.. {
        if client.get(format!("{base}/healthz")).send().await.is_ok() {
            break;
        }
        assert!(attempt < 200, "HTTP server did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let post = async |method: &str, name: &str| -> Value {
        let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
        let params = json!({"_meta":meta,"name":name,"arguments":{}});
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let request = client
            .post(format!("{base}/mcp"))
            .header("content-type", "application/json")
            .header("mcp-method", method)
            .header("mcp-name", name)
            .body(body.to_string());
        let text = request.send().await.unwrap().text().await.unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let listed = names(&post("tools/list", "").await["result"]["tools"]);
    assert!(listed.contains(&"list_apps".to_owned()));
    for name in [STATUS, SYNC] {
        assert!(!listed.contains(&name.to_owned()), "{name}");
        let response = post("tools/call", name).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }
    assert!(!fixture.ran());
}
