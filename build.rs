//! Embeds the source commit as the `ASC_MCP_GIT_COMMIT` compile-time variable.
//!
//! An explicit `ASC_MCP_GIT_COMMIT` in the build environment (the Docker build
//! argument) wins; otherwise the commit comes from this checkout's Git data.
//! The value is a full commit hash, optionally suffixed `-dirty`, or `unknown`.
//! Provenance never fails the build.

use std::{env, path::Path, process::Command};

const NAME: &str = "ASC_MCP_GIT_COMMIT";
const UNKNOWN: &str = "unknown";
/// Everything compiled into the binary; also scopes the `-dirty` check.
const INPUTS: [&str; 5] = ["build.rs", "Cargo.toml", "Cargo.lock", "src", "data"];

fn main() {
    println!("cargo:rerun-if-env-changed={NAME}");
    let root = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let root = Path::new(&root);
    for input in INPUTS.iter().filter(|input| root.join(input).exists()) {
        println!("cargo:rerun-if-changed={input}");
    }
    watch_git(root);
    let supplied = env::var(NAME).unwrap_or_default();
    let commit = match supplied.trim() {
        "" | UNKNOWN => from_git(root),
        value if is_commit(value) => Some(value.to_ascii_lowercase()),
        _ => {
            println!("cargo:warning={NAME} is not a commit hash; reporting {UNKNOWN}");
            None
        }
    };
    println!(
        "cargo:rustc-env={NAME}={}",
        commit.as_deref().unwrap_or(UNKNOWN)
    );
}

fn is_commit(value: &str) -> bool {
    let hash = value.strip_suffix("-dirty").unwrap_or(value);
    (7..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Runs Git only when `root` is itself a checkout, so that a source archive
/// unpacked inside another repository never reports that repository's commit.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    if !root.join(".git").exists() {
        return None;
    }
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn from_git(root: &Path) -> Option<String> {
    let head = git(root, &["rev-parse", "--verify", "HEAD"]).filter(|h| is_commit(h))?;
    let mut status = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    status.extend(INPUTS);
    // An unreadable status must not pass for a clean tree.
    let changes = git(root, &status)?;
    let suffix = if changes.is_empty() { "" } else { "-dirty" };
    Some(format!("{head}{suffix}"))
}

/// Re-run after commits, checkouts and staging, including in linked worktrees.
fn watch_git(root: &Path) {
    let mut names = vec!["HEAD", "index", "packed-refs", "logs/HEAD"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    names.extend(git(root, &["symbolic-ref", "-q", "HEAD"]));
    for name in names {
        let Some(path) = git(root, &["rev-parse", "--git-path", &name]) else {
            continue;
        };
        // Watching a missing path would re-run the script on every build.
        if root.join(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}
