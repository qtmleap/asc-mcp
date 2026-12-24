//! The server must not exit while a cancelled run is still cleaning up.
use super::*;
use std::time::Instant;

/// Like Fastlane, removes its decrypted files on SIGTERM, which takes a moment.
const SLOW_CLEANUP: &str = r#"#!/bin/sh
log='@LOG@'
if [ "$1" != match ]; then
  printf 'fastlane 2.237.0\n'
  exit 0
fi
trap '/bin/sleep 1; echo done > "$log/cleaned"; exit 1' TERM
pwd > "$log/pwd"
echo ready > "$log/ready"
/bin/sleep 30 &
wait
"#;

fn until(child: &mut Child, what: &str, mut done: impl FnMut(&mut Child) -> bool) {
    let started = Instant::now();
    while !done(child) {
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{what}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn eof_after_a_cancellation_waits_for_the_clean_up() {
    let fixture = Fixture::new();
    let script = SLOW_CLEANUP.replace("@LOG@", &fixture.text("log"));
    fixture.write("bin/fastlane", &script, 0o700);
    let mut child = fixture
        .command("serve", true, &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let init = json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}});
    let call = json!({"name":SYNC,"arguments":appstore()});
    for (id, method, params) in [(1, "initialize", init), (2, "tools/call", call)] {
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(stdin, "{message}").unwrap();
    }
    let ready = fixture.path("log/ready");
    until(&mut child, "the run did not start", |_| ready.exists());

    let cancel =
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}});
    writeln!(stdin, "{cancel}").unwrap();
    drop(stdin);
    until(&mut child, "the server did not exit", |child| {
        child.try_wait().unwrap().is_some()
    });

    assert!(child.wait().unwrap().success());
    assert!(
        fixture.path("log/cleaned").exists(),
        "Fastlane was killed during its clean-up"
    );
    let staged = fs::read_to_string(fixture.path("log/pwd")).unwrap();
    assert!(!std::path::Path::new(staged.trim()).exists());
}
