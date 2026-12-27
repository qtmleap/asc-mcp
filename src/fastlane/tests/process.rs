//! The real runner against shell scripts that stand in for Fastlane.
use super::*;
use std::time::{Duration, Instant};

const SENTINELS: [&str; 4] = [
    "sentinel-password",
    "eyJhbGciOiJFUzI1NiJ9.sentinel.jwt",
    "https://user:pass@git.example/repo.git",
    "-----BEGIN PRIVATE KEY-----",
];

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A zombie that a container's init never reaps counts as gone.
fn alive(pid: i32) -> bool {
    if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
        return !stat.contains(") Z ");
    }
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn pid(fixture: &Fixture, name: &str) -> Option<i32> {
    let text = fs::read_to_string(fixture.path("log").join(name)).ok()?;
    text.strip_suffix('\n')?.parse().ok()
}

async fn sync(cfg: &Config) -> Result<Value> {
    let value = handle_with(cfg, true, SYNC, &sync_request()).await?;
    Ok(value.expect("handled"))
}

#[tokio::test]
async fn a_clean_run_gets_a_private_environment_and_leaves_no_files() {
    let mut fixture = Fixture::with_script(
        "env > \"$LOG/env\"; pwd > \"$LOG/pwd\"; find . -type f > \"$LOG/files\"\n\
         printf '%s\\n' \"$@\" > \"$LOG/args\"; echo key > \"$TMPDIR/decrypted.p12\"",
    );
    fixture.set("MATCH_PASSWORD", "sentinel-password");
    let cfg = fixture.config().unwrap();
    assert_eq!(sync(&cfg).await.unwrap()["status"], "completed");
    let log = |name: &str| fs::read_to_string(fixture.path("log").join(name)).unwrap();
    assert_eq!(log("files"), "./fastlane/Matchfile\n");
    assert!(log("args").starts_with("match\nappstore\n--platform\nios\n--storage_mode\ngit\n"));
    assert!(log("pwd").trim_end().ends_with("/work"));
    let env = log("env");
    assert!(env.contains("GIT_TERMINAL_PROMPT=0"));
    assert!(env.contains("MATCH_PASSWORD=sentinel-password"));
    // Inherited from cargo by this test process, but not by the child.
    assert!(!env.contains("CARGO"));
    assert_eq!(fixture.leftovers(), 0);
}

#[tokio::test]
async fn output_never_reaches_a_result_or_an_error() {
    let lines: String = SENTINELS
        .iter()
        .map(|s| format!("echo '{s}'; echo '{s}' >&2\n"))
        .collect();
    for exit in [0, 1] {
        let fixture = Fixture::with_script(&format!("{lines}exit {exit}"));
        let cfg = fixture.config().unwrap();
        let text = match sync(&cfg).await {
            Ok(value) => value.to_string(),
            Err(error) => format!("{error} {error:?}"),
        };
        let status = handle_with(&cfg, true, STATUS, &json!({})).await.unwrap();
        let text = format!("{text}{}", status.unwrap());
        for sentinel in SENTINELS {
            assert!(!text.contains(sentinel), "exit {exit}: {text}");
        }
        assert_eq!(text.contains("fastlane_failed"), exit == 1);
    }
}

#[tokio::test]
async fn a_late_keychain_error_on_stderr_fails_a_clean_exit() {
    let fixture = Fixture::with_script(
        "i=0; while [ $i -lt 3000 ]; do echo 'a long and harmless line of ordinary output'; i=$((i+1)); done\n\
         echo 'security: SecKeychainItemImport: failed' >&2; exit 0",
    );
    let cfg = fixture.config().unwrap();
    assert_eq!(code(sync(&cfg).await), ErrorCode::KeychainImportFailed);
}

#[tokio::test]
async fn an_executable_that_cannot_start_is_a_launch_failure() {
    let fixture = Fixture::new();
    write(&fixture.path("bin/fastlane"), "#!/no/such/interpreter\n");
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(fixture.path("bin/fastlane"), mode).unwrap();
    let cfg = fixture.config().unwrap();
    assert_eq!(code(sync(&cfg).await), ErrorCode::FastlaneLaunchFailed);
    assert_eq!(fixture.leftovers(), 0);
}

const TREE: &str = "sleep 300 &\necho $! > \"$LOG/child\"; echo $$ > \"$LOG/leader\"\n\
                    echo key > \"$TMPDIR/decrypted.p12\"; wait";
/// `sleep` inherits the ignored signal, so only `SIGKILL` ends either process.
const STUBBORN: &str = "trap '' TERM\nsleep 300 &\necho $! > \"$LOG/child\"; echo $$ > \"$LOG/leader\"\n\
                        while :; do sleep 1; done";

async fn assert_stopped(fixture: &Fixture, cfg: &Config, status: &str) {
    let pids = ["leader", "child"].map(|name| pid(fixture, name).expect(name));
    until("the process group must be gone", || {
        !pids.iter().any(|pid| alive(*pid))
    })
    .await;
    assert_eq!(fixture.leftovers(), 0);
    let value = handle_with(cfg, true, STATUS, &json!({})).await.unwrap();
    let value = value.unwrap();
    assert_eq!(value["in_progress"], false);
    assert_eq!(value["last_run"]["status"], status);
}

#[tokio::test]
async fn dropping_the_request_stops_the_group_and_releases_the_lock() {
    for (script, grace) in [(TREE, 5_000), (STUBBORN, 200)] {
        let fixture = Fixture::with_script(script);
        let cfg = fixture
            .config()
            .unwrap()
            .with_limits(Duration::from_secs(60), Duration::from_millis(grace));
        let request = tokio::spawn({
            let cfg = cfg.clone();
            async move { sync(&cfg).await }
        });
        until("the script must start", || {
            pid(&fixture, "leader").is_some()
        })
        .await;
        assert_eq!(code(sync(&cfg).await), ErrorCode::MatchBusy);
        // This is what the stdio loop does on `notifications/cancelled`.
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(20), cfg.wait_idle())
            .await
            .unwrap();
        assert_stopped(&fixture, &cfg, "cancelled").await;
    }
}

#[tokio::test]
async fn a_timeout_escalates_to_kill_and_is_reported() {
    let fixture = Fixture::with_script(STUBBORN);
    let cfg = fixture
        .config()
        .unwrap()
        .with_limits(Duration::from_secs(5), Duration::from_millis(200));
    assert_eq!(code(sync(&cfg).await), ErrorCode::Timeout);
    assert_stopped(&fixture, &cfg, "timed_out").await;
}

#[test]
fn a_runtime_shutdown_kills_the_group_and_removes_the_files() {
    let fixture = Fixture::with_script(TREE);
    let cfg = fixture.config().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let running = cfg.clone();
        tokio::spawn(async move { sync(&running).await });
        until("the script must start", || {
            pid(&fixture, "leader").is_some()
        })
        .await;
    });
    drop(runtime);
    let started = Instant::now();
    for name in ["leader", "child"] {
        let pid = pid(&fixture, name).unwrap();
        while alive(pid) {
            assert!(started.elapsed() < Duration::from_secs(20), "{name}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert_eq!(fixture.leftovers(), 0);
}
