//! Offline tests. Every fixture sets its own `fastlane` script; the installed
//! Fastlane, the keychain and the network are never touched.
use super::{command::*, config::*, error::ErrorCode, scan::Signals, *};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsString,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

mod process;
mod requests;
mod scanning;
mod startup;

const MATCHFILE: &str =
    "git_url(\"git@git.example:certs.git\")\napp_identifier([\"com.example\"])\n";

/// A server environment with a Matchfile, a fake executable and a private
/// parent for run directories.
struct Fixture {
    dir: tempfile::TempDir,
    env: BTreeMap<String, String>,
    supported: bool,
}

impl Fixture {
    fn new() -> Self {
        Self::with_script("exit 99")
    }

    /// `script` runs for `match`; `--version` answers like Fastlane does.
    fn with_script(script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["project", "bin", "runs", "log", "home"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let mut fixture = Self {
            dir,
            env: BTreeMap::new(),
            supported: true,
        };
        write(&fixture.path("project/Matchfile"), MATCHFILE);
        fixture.install(&format!(
            "LOG='{}'\n{script}",
            fixture.path("log").display()
        ));
        for (name, value) in [
            ("ASC_FASTLANE_MATCH_ENABLED", "true".to_owned()),
            (
                "ASC_FASTLANE_MATCH_MATCHFILE",
                fixture.text("project/Matchfile"),
            ),
            ("ASC_FASTLANE_MATCH_BIN", fixture.text("bin/fastlane")),
            ("HOME", fixture.text("home")),
        ] {
            fixture.set(name, &value);
        }
        fixture
    }

    fn install(&self, script: &str) {
        let source = self.path("bin/source");
        write(
            &source,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then\n  printf 'fastlane installation at path:\\n/x/fastlane-1.0.0/bin/fastlane\\n---\\nfastlane 2.243.0\\n'\n  exit 0\nfi\n{script}\n"
            ),
        );
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
        // `cp` keeps this process from ever holding a writable descriptor of
        // the script, which a concurrent fork could turn into ETXTBSY.
        let copied = std::process::Command::new("/bin/cp")
            .arg("-p")
            .args([&source, &self.path("bin/fastlane")])
            .status()
            .unwrap();
        assert!(copied.success());
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn text(&self, relative: &str) -> String {
        self.path(relative).to_str().unwrap().to_owned()
    }

    fn set(&mut self, name: &str, value: &str) -> &mut Self {
        self.env.insert(name.to_owned(), value.to_owned());
        self
    }

    fn config(&self) -> Result<Config> {
        let host = Host {
            supported: self.supported,
            default_bins: vec![self.text("bin/missing/fastlane")],
            temp_base: self.path("runs"),
        };
        Config::from_lookup(|name| Ok(self.env.get(name).cloned()), host)
    }

    /// Run directories that still exist.
    fn leftovers(&self) -> usize {
        fs::read_dir(self.path("runs")).unwrap().count()
    }
}

fn write(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

/// What the runner was asked to run, seen while its directory existed.
struct Call {
    args: Vec<String>,
    env: BTreeMap<&'static str, OsString>,
    cwd: PathBuf,
    program: PathBuf,
    files: BTreeMap<String, Vec<u8>>,
    modes: BTreeMap<String, u32>,
}

/// Answers `--version` with `version` and other calls from a queue. Starts no
/// process.
#[derive(Default)]
struct FakeRunner {
    version: Mutex<Option<String>>,
    /// Runs once, while the version probe is in progress.
    on_probe: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    outcomes: Mutex<VecDeque<CommandOutcome>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeRunner {
    fn new(version: &str, outcomes: &[CommandOutcome]) -> Arc<Self> {
        let runner = Self {
            outcomes: Mutex::new(outcomes.iter().copied().collect()),
            ..Self::default()
        };
        runner.set_version(version);
        Arc::new(runner)
    }

    fn set_version(&self, version: &str) {
        *self.version.lock().unwrap() = Some(version.to_owned());
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

fn exited(success: bool, output: &str) -> CommandOutcome {
    CommandOutcome::Exited {
        success,
        signals: Signals::of(output),
    }
}

fn walk(root: &Path, dir: &Path, call: &mut Call) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let mode = fs::metadata(&path).unwrap().mode() & 0o777;
        call.modes.insert(name.clone(), mode);
        if path.is_dir() {
            walk(root, &path, call);
        } else {
            call.files.insert(name, fs::read(&path).unwrap());
        }
    }
}

impl CommandRunner for FakeRunner {
    async fn run(
        &self,
        spec: CommandSpec,
        _cancel: CancellationToken,
    ) -> Result<CommandOutcome, ErrorCode> {
        let mut call = Call {
            args: spec.args,
            env: spec.env.into_iter().collect(),
            cwd: spec.cwd.clone(),
            program: spec.program,
            files: BTreeMap::new(),
            modes: BTreeMap::new(),
        };
        let root = spec.cwd.parent().unwrap();
        call.modes
            .insert(String::new(), fs::metadata(root).unwrap().mode() & 0o777);
        walk(root, root, &mut call);
        let probe = call.args == ["--version"];
        self.calls.lock().unwrap().push(call);
        if probe {
            if let Some(hook) = self.on_probe.lock().unwrap().take() {
                hook();
            }
            let version = self.version.lock().unwrap().clone();
            let version = version.expect("unexpected version probe");
            return Ok(exited(true, &format!("fastlane {version}\n")));
        }
        let next = self.outcomes.lock().unwrap().pop_front();
        Ok(next.expect("unexpected command"))
    }
}

fn sync_request() -> Value {
    json!({"type": "appstore", "platform": "ios"})
}

async fn call(cfg: &Config, runner: &Arc<FakeRunner>, name: &str, args: Value) -> Result<Value> {
    dispatch(cfg, true, runner.clone(), name, &args)
        .await
        .map(|value| value.expect("handled"))
}

fn code(result: Result<Value>) -> ErrorCode {
    let error = result.expect_err("must fail");
    *error.downcast_ref().unwrap_or_else(|| panic!("{error}"))
}
