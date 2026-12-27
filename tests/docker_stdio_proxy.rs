//! The Docker stdio bridge and the Compose settings that it relies on.
#![cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

#[test]
fn stdio_proxy_python_suite_passes() {
    let suite = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/script/docker/mcp_stdio_proxy_test.py"
    );
    let output = Command::new("python3")
        .args(["-B", suite])
        .output()
        .expect("python3 is required");
    let report = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{report}");
}

#[test]
fn compose_allows_only_a_private_tmp() {
    let compose = include_str!("../compose.yaml");
    for expected in [
        "ASC_NOTARY_ALLOWED_DIRS: ${ASC_NOTARY_ALLOWED_DIRS:-/tmp}\n",
        "- /tmp:size=2g,mode=1777\n",
        "target: /run/asc-mcp\n        read_only: true\n",
    ] {
        assert!(compose.contains(expected), "{expected}");
    }
    assert_eq!(compose.matches("type: bind").count(), 2);
}
