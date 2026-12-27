use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    source: PathBuf,
    root: PathBuf,
}
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("credentials/session.cookie");
    atomic_json(&source, &json!({"cookies":[]})).unwrap();
    let root = dir.path().join("state");
    ensure_root(&root).unwrap();
    Fixture {
        _dir: dir,
        source,
        root,
    }
}
impl Fixture {
    fn write(&self, state: State, reason: Option<Reason>) -> String {
        let generation = source_generation(&self.source).unwrap();
        let status = Status {
            version: 1,
            state,
            generation: generation.clone(),
            checked_at: 0,
            retry_after: 0,
            reason,
            request_stamp: None,
        };
        atomic_json(
            &self.root.join(STATUS),
            &serde_json::to_value(status).unwrap(),
        )
        .unwrap();
        generation
    }
    fn inspect(&self) -> RenewalAttention {
        inspect_attention(&self.source, &self.root).unwrap()
    }
}

#[test]
fn only_a_typed_user_action_for_the_current_source_needs_attention() {
    let f = fixture();
    assert_eq!(f.inspect(), RenewalAttention::None);
    let generation = f.write(State::NeedsUser, Some(Reason::TwoFactor));
    assert_eq!(
        f.inspect(),
        RenewalAttention::NeedsUser {
            generation,
            reason: Some("Apple verification required".into()),
        }
    );
    // A new login makes the old status irrelevant.
    atomic_json(&f.source, &json!({"cookies":[],"new-login":true})).unwrap();
    assert_eq!(f.inspect(), RenewalAttention::None);
}

#[test]
fn cooldowns_and_refused_reads_are_transient() {
    let f = fixture();
    for (state, reason) in [
        (State::NeedsUser, Some(Reason::ReadRefused)),
        (State::RetryLater, Some(Reason::ReadRefused)),
        (State::RetryLater, Some(Reason::Network)),
        (State::Busy, None),
    ] {
        f.write(state, reason);
        assert_eq!(f.inspect(), RenewalAttention::Transient, "{state:?}");
    }
    f.write(State::Ready, None);
    assert_eq!(f.inspect(), RenewalAttention::None);
}

#[test]
fn inspection_changes_nothing_and_rejects_malformed_status() {
    let f = fixture();
    f.write(State::RetryLater, Some(Reason::Network));
    let before = fs::read(f.root.join(STATUS)).unwrap();
    f.inspect();
    assert_eq!(fs::read(f.root.join(STATUS)).unwrap(), before);
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 1);
    atomic_json(&f.root.join(STATUS), &json!({"state":"needs_user"})).unwrap();
    assert!(inspect_attention(&f.source, &f.root).is_err());
}
