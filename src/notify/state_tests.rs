use super::*;
use std::fs;

fn build(id: &str, uploaded: Option<&str>, processing: &str) -> BuildSnap {
    BuildSnap {
        id: id.into(),
        version: "1".into(),
        marketing_version: None,
        platform: None,
        uploaded_date: uploaded.map(Into::into),
        processing_state: processing.into(),
        expired: false,
        internal_build_state: None,
        external_build_state: None,
        beta_review_state: None,
    }
}

fn builds(items: impl IntoIterator<Item = BuildSnap>) -> AppState {
    AppState {
        builds: Some(BuildDomainState {
            watermark: None,
            items: items.into_iter().map(|b| (b.id.clone(), b)).collect(),
        }),
        ..AppState::default()
    }
}

fn outbox_item(index: usize, reason: &str) -> OutboxItem {
    OutboxItem {
        delivery_id: format!("delivery-{index}"),
        dest_hash: "hash".into(),
        dest_kind: DestinationKind::Slack,
        app_id: None,
        app_name: None,
        bundle_id: None,
        events: vec![NotifyEvent::ReviewerAuthRequired {
            reason: Some(reason.into()),
        }],
        created_at: index as i64,
        attempts: 0,
        next_attempt_at: 0,
    }
}

fn versions(count: usize) -> BTreeMap<String, VersionSnap> {
    (0..count)
        .map(|index| {
            let id = format!("v{index}");
            let snap = VersionSnap {
                id: id.clone(),
                platform: None,
                version_string: None,
                state: "IN_REVIEW".into(),
            };
            (id, snap)
        })
        .collect()
}

fn store() -> (tempfile::TempDir, NotifyStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = NotifyStore::new(dir.path().join("state"));
    (dir, store)
}

#[test]
fn missing_file_loads_as_a_fresh_state() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    let state = store.load(&lock).unwrap();
    assert_eq!(state.version, STATE_VERSION);
    assert!(state.apps.is_empty() && state.outbox.is_empty());
}

#[test]
fn save_then_load_round_trips_baseline_outbox_and_latch() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    let mut app = builds([build("b1", Some("2026-01-01T00:00:00Z"), "PROCESSING")]);
    app.name = Some("App".into());
    app.versions = Some(BTreeMap::new());
    let mut state = NotifyState {
        apps: BTreeMap::from([("1".into(), app)]),
        outbox: vec![outbox_item(1, "two_factor")],
        reviewer_auth: ReviewerAuthState {
            alerted: true,
            alerted_generation: Some("g".into()),
            alerted_reason: None,
        },
        rate_limited_until: BTreeMap::from([("hash".into(), 7)]),
        ..NotifyState::default()
    };
    store.save(&lock, &mut state).unwrap();
    assert_eq!(state.version, STATE_VERSION);
    let loaded = store.load(&lock).unwrap();
    assert_eq!(loaded, state);
    // An empty baseline and a never-read domain must stay distinguishable.
    assert_eq!(loaded.apps["1"].versions, Some(BTreeMap::new()));
    assert_eq!(loaded.apps["1"].submissions, None);
}

#[test]
fn state_without_rate_limits_omits_the_field_and_loads() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    store.save(&lock, &mut NotifyState::default()).unwrap();
    let text = fs::read_to_string(store.path()).unwrap();
    assert!(!text.contains("rate_limited_until"));
    assert!(store.load(&lock).unwrap().rate_limited_until.is_empty());
}

#[test]
fn builds_saved_without_an_internal_state_still_load() {
    let mut value = serde_json::to_value(build("b", None, "VALID")).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .remove("internal_build_state");
    let snap: BuildSnap = serde_json::from_value(value).unwrap();
    assert_eq!(snap.internal_build_state, None);
}

fn customer_reviews(count: usize) -> BTreeMap<String, CustomerReviewBaselineEntry> {
    (0..count)
        .map(|index| {
            let entry = CustomerReviewBaselineEntry {
                rating: 5,
                fingerprint: "f".repeat(64),
                created_date: (index % 2 == 0).then(|| "2026-01-01T00:00:00Z".into()),
            };
            (format!("r{index}"), entry)
        })
        .collect()
}

#[test]
fn a_file_from_before_customer_reviews_loads_with_that_domain_unread() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    atomic_json(&store.path(), &serde_json::Value::Null).unwrap();
    let legacy = r#"{"version":1,"apps":{"1":{"name":"App","bundle_id":null,"versions":{},
        "submissions":null,"builds":null,"reviewer_messages":{}}}}"#;
    fs::write(store.path(), legacy).unwrap();
    let mut state = store.load(&lock).unwrap();
    assert_eq!(state.apps["1"].customer_reviews, None);
    assert!(!state.apps["1"].customer_reviews_saturated);
    assert_eq!(state.apps["1"].versions, Some(BTreeMap::new()));

    // Read but empty, unread, and filled stay distinguishable.
    for domain in [Some(BTreeMap::new()), None, Some(customer_reviews(2))] {
        let app = state.apps.get_mut("1").unwrap();
        app.customer_reviews_saturated = domain.as_ref().is_some_and(|known| !known.is_empty());
        app.customer_reviews = domain;
        store.save(&lock, &mut state).unwrap();
        assert_eq!(store.load(&lock).unwrap(), state);
    }
}

#[test]
fn lock_is_exclusive_and_released_on_drop() {
    let (_dir, store) = store();
    let held = store.try_lock().unwrap().unwrap();
    assert!(store.try_lock().unwrap().is_none());
    drop(held);
    assert!(store.try_lock().unwrap().is_some());
}

#[test]
fn unusable_files_are_errors_that_do_not_quote_their_contents() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    for (body, expected) in [
        ("{not json SECRET", "notify_state_invalid"),
        (r#"{"SECRET":1}"#, "notify_state_version_unsupported"),
        (r#"{"version":2}"#, "notify_state_version_unsupported"),
        (r#"{"version":1,"SECRET":1}"#, "notify_state_invalid"),
    ] {
        atomic_json(&store.path(), &serde_json::Value::Null).unwrap();
        fs::write(store.path(), body).unwrap();
        let error = format!("{:#}", store.load(&lock).unwrap_err());
        assert_eq!(error, expected);
        assert_eq!(fs::read_to_string(store.path()).unwrap(), body);
    }
}

#[test]
fn oversized_file_is_refused() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    atomic_json(&store.path(), &serde_json::Value::Null).unwrap();
    fs::write(store.path(), vec![b' '; MAX_STATE_BYTES + 1]).unwrap();
    let error = store.load(&lock).unwrap_err().to_string();
    assert!(error.starts_with("notify_state_unreadable"), "{error}");
}

#[cfg(unix)]
#[test]
fn file_is_private_and_symlinks_or_shared_modes_are_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    store.save(&lock, &mut NotifyState::default()).unwrap();
    let mode = fs::metadata(store.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    fs::set_permissions(store.path(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.load(&lock).is_err());

    fs::remove_file(store.path()).unwrap();
    symlink(dir.path().join("missing"), store.path()).unwrap();
    assert!(store.load(&lock).is_err());
}

#[test]
fn outbox_cap_drops_the_oldest_items() {
    let mut state = NotifyState {
        outbox: (0..MAX_OUTBOX_ITEMS + 3)
            .map(|i| outbox_item(i, "r"))
            .collect(),
        ..NotifyState::default()
    };
    state.prune_to_bounds();
    assert_eq!(state.outbox.len(), MAX_OUTBOX_ITEMS);
    assert_eq!(state.outbox[0].delivery_id, "delivery-3");
}

#[test]
fn build_cap_evicts_resolved_then_oldest_by_instant() {
    let mut items: Vec<_> = (0..MAX_BUILDS_PER_APP - 1)
        .map(|i| build(&format!("new{i:03}"), Some("2026-06-01T00:00:00Z"), "VALID"))
        .collect();
    items.push(build("pending", Some("2020-01-01T00:00:00Z"), "PROCESSING"));
    items.push(build("undated", None, "VALID"));
    // Later as text, but the earliest of the resolved instants.
    items.push(build("offset", Some("2026-06-01T01:00:00+09:00"), "VALID"));
    items.push(build("old", Some("2026-05-30T00:00:00Z"), "VALID"));
    let mut state = NotifyState {
        apps: BTreeMap::from([("1".into(), builds(items))]),
        ..NotifyState::default()
    };
    state.prune_to_bounds();
    let kept = &state.apps["1"].builds.as_ref().unwrap().items;
    assert_eq!(kept.len(), MAX_BUILDS_PER_APP);
    assert!(kept.contains_key("pending") && kept.contains_key("undated"));
    assert!(!kept.contains_key("old") && !kept.contains_key("offset"));
}

#[test]
fn unresolved_ids_are_newest_first_and_skip_apps_without_any() {
    let state = NotifyState {
        apps: BTreeMap::from([
            (
                "1".into(),
                builds([
                    build("a-old", Some("2026-01-01T00:00:00Z"), "PROCESSING"),
                    build("b-new", Some("2026-01-02T00:00:00Z"), "PROCESSING"),
                    build("done", Some("2026-01-03T00:00:00Z"), "VALID"),
                ]),
            ),
            ("2".into(), builds([build("done", None, "VALID")])),
            ("3".into(), AppState::default()),
        ]),
        ..NotifyState::default()
    };
    assert_eq!(
        state.unresolved_build_ids(),
        BTreeMap::from([("1".to_owned(), vec!["b-new".to_owned(), "a-old".to_owned()])])
    );
}

#[test]
fn size_bound_trims_a_dominant_outbox_before_any_baseline() {
    let mut state = NotifyState {
        apps: BTreeMap::from([(
            "1".into(),
            AppState {
                versions: Some(versions(5)),
                ..AppState::default()
            },
        )]),
        outbox: (0..20).map(|i| outbox_item(i, &"x".repeat(1000))).collect(),
        ..NotifyState::default()
    };
    state.prune_to(10_000);
    assert!(json_len(&state) <= 10_000);
    assert!(state.apps["1"].versions.is_some());
    assert_eq!(state.outbox.last().unwrap().delivery_id, "delivery-19");
    assert!(!state.outbox.is_empty() && state.outbox.len() < 20);
}

#[test]
fn size_bound_forgets_the_largest_domain_whole_and_keeps_the_rest() {
    let mut state = NotifyState {
        apps: BTreeMap::from([
            (
                "big".into(),
                AppState {
                    versions: Some(versions(200)),
                    reviewer_messages: Some(BTreeMap::new()),
                    ..AppState::default()
                },
            ),
            (
                "small".into(),
                AppState {
                    versions: Some(versions(3)),
                    ..AppState::default()
                },
            ),
        ]),
        outbox: vec![outbox_item(1, "r")],
        ..NotifyState::default()
    };
    state.prune_to(10_000);
    assert!(json_len(&state) <= 10_000);
    assert_eq!(state.apps["big"].versions, None);
    assert!(state.apps["big"].reviewer_messages.is_some());
    assert_eq!(state.apps["small"].versions.as_ref().unwrap().len(), 3);
    assert_eq!(state.outbox.len(), 1);
}

#[test]
fn size_bound_forgets_customer_reviews_whole() {
    let app = AppState {
        versions: Some(versions(3)),
        reviewer_messages: Some(BTreeMap::new()),
        customer_reviews: Some(customer_reviews(200)),
        customer_reviews_saturated: true,
        ..AppState::default()
    };
    let mut state = NotifyState {
        apps: BTreeMap::from([("1".into(), app)]),
        ..NotifyState::default()
    };
    state.prune_to(10_000);
    assert!(json_len(&state) <= 10_000);
    let app = &state.apps["1"];
    assert_eq!(app.customer_reviews, None);
    assert!(!app.customer_reviews_saturated);
    assert!(app.versions.is_some() && app.reviewer_messages.is_some());
}

#[test]
fn oversized_state_is_saved_within_the_limit() {
    let (_dir, store) = store();
    let lock = store.try_lock().unwrap().unwrap();
    let mut state = NotifyState {
        outbox: (0..12)
            .map(|i| outbox_item(i, &"x".repeat(1024 * 1024)))
            .collect(),
        ..NotifyState::default()
    };
    store.save(&lock, &mut state).unwrap();
    assert!(fs::metadata(store.path()).unwrap().len() <= MAX_STATE_BYTES as u64);
    assert_eq!(store.load(&lock).unwrap(), state);
}
