//! Messages that Apple returned without a sender, body or date, followed through the diff.
use super::*;
use crate::notify::{
    DestinationKind, EventFilter, Locale, NotifyConfig,
    config::Destination,
    diff::apply_poll,
    model::{NotifyEvent, PollBundle},
    rules::StatusRules,
    state::NotifyState,
};

fn config() -> NotifyConfig {
    NotifyConfig {
        destinations: vec![Destination::for_test(
            DestinationKind::Slack,
            "https://hooks.example.com/x",
        )],
        app_ids: Vec::new(),
        locale: Locale::En,
        events: EventFilter::all(),
        status_rules: StatusRules::default(),
        include_message_body: false,
        poll_interval: Duration::from_secs(300),
    }
}
fn listing(messages: &[Value]) -> Value {
    json!({"data":messages,"included":actors()})
}
/// One poll of app 1 against a server that holds only this conversation.
async fn read(messages: Value, include_status: bool) -> ReviewerPollResult {
    let f = fixture();
    f.versions("1", 200);
    f.submissions("1", 200);
    f.thread("1", messages);
    f.poll(&["1"], include_status).await
}
/// IDs of the messages that this poll would notify about.
fn apply(state: &mut NotifyState, reviewer: ReviewerPollResult) -> Vec<String> {
    let poll = PollBundle {
        api: None,
        reviewer: Some(reviewer),
    };
    apply_poll(state, &poll, &config(), 0);
    let events = state.outbox.drain(..).flat_map(|item| item.events);
    events
        .map(|event| match event {
            NotifyEvent::ReviewerMessage { message_id, .. } => message_id,
            other => panic!("unexpected event: {other:?}"),
        })
        .collect()
}
/// The Apple message `m`, each time with another part missing.
fn partial_listings() -> Vec<(&'static str, Value)> {
    let complete = message("m", "apple");
    let mut cases = Vec::new();
    let mut add = |name, edit: fn(&mut Value)| {
        let mut response = listing(&[message("old", "apple"), complete.clone()]);
        edit(&mut response);
        cases.push((name, response));
    };
    add("no sender relationship", |r| {
        r["data"][1]
            .as_object_mut()
            .unwrap()
            .remove("relationships");
    });
    add("null sender", |r| {
        r["data"][1]["relationships"]["fromActor"]["data"] = Value::Null;
    });
    add("sender not included", |r| {
        r["data"][1]["relationships"]["fromActor"]["data"]["id"] = json!("gone");
    });
    add("sender without attributes", |r| {
        r["included"][0]
            .as_object_mut()
            .unwrap()
            .remove("attributes");
    });
    add("null body", |r| {
        r["data"][1]["attributes"]["messageBody"] = Value::Null;
    });
    add("no body", |r| {
        let attributes = r["data"][1]["attributes"].as_object_mut().unwrap();
        attributes.remove("messageBody");
    });
    add("no date", |r| {
        let attributes = r["data"][1]["attributes"].as_object_mut().unwrap();
        attributes.remove("createdDate");
    });
    cases
}

#[tokio::test]
async fn a_known_message_that_loses_and_regains_a_part_is_not_reported() {
    let complete = listing(&[message("old", "apple"), message("m", "apple")]);
    for (name, partial) in partial_listings() {
        let mut state = NotifyState::default();
        assert!(apply(&mut state, read(complete.clone(), false).await).is_empty());
        let baseline = state.apps["1"].reviewer_messages.clone();
        assert_eq!(baseline.as_ref().unwrap().len(), 2, "{name}");

        let out = read(partial, false).await;
        assert!(out.messages.is_empty(), "{name}");
        // The session answered, so this must not look like an outage.
        assert_eq!(out.auth, ReviewerAuthOutcome::VerifiedOk, "{name}");
        assert!(apply(&mut state, out).is_empty(), "{name}");
        assert_eq!(state.apps["1"].reviewer_messages, baseline, "{name}");

        let restored = read(complete.clone(), false).await;
        assert!(apply(&mut state, restored).is_empty(), "{name}");
        assert_eq!(state.apps["1"].reviewer_messages, baseline, "{name}");
    }
}

#[tokio::test]
async fn a_partial_first_read_records_status_but_no_message_baseline() {
    let complete = listing(&[message("old", "apple"), message("m", "apple")]);
    for (name, partial) in partial_listings() {
        let mut state = NotifyState::default();
        let out = read(partial, true).await;
        assert!(out.app_status.contains_key("1"), "{name}");
        assert!(apply(&mut state, out).is_empty(), "{name}");
        let app = &state.apps["1"];
        assert!(
            app.versions.is_some() && app.submissions.is_some(),
            "{name}"
        );
        assert!(app.reviewer_messages.is_none(), "{name}");

        // The first complete read is the silent one.
        let restored = read(complete.clone(), true).await;
        assert!(apply(&mut state, restored).is_empty(), "{name}");
        let baseline = state.apps["1"].reviewer_messages.as_ref().unwrap();
        assert_eq!(baseline.len(), 2, "{name}");
    }
}

#[tokio::test]
async fn a_message_first_seen_partially_is_reported_once_it_is_complete() {
    let old = listing(&[message("old", "apple")]);
    let complete = listing(&[message("old", "apple"), message("m", "apple")]);
    for (name, partial) in partial_listings() {
        let mut state = NotifyState::default();
        apply(&mut state, read(old.clone(), false).await);
        assert!(apply(&mut state, read(partial, false).await).is_empty());
        let restored = read(complete.clone(), false).await;
        assert_eq!(apply(&mut state, restored), ["m"], "{name}");
        let again = read(complete.clone(), false).await;
        assert!(apply(&mut state, again).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn stated_non_apple_senders_never_make_a_read_partial() {
    let mut others = ["dev", "user", "new"].map(|actor| message(actor, actor));
    for other in &mut others {
        other["attributes"] = json!({});
    }
    let mut messages = vec![message("m", "apple")];
    messages.extend(others);
    let out = read(listing(&messages), false).await;
    assert_eq!(out.messages["1"].len(), 1);
    assert_eq!(out.messages["1"][0].id, "m");
}

#[tokio::test]
async fn a_partial_app_does_not_withhold_another_app() {
    let f = fixture();
    f.submissions("1", 200);
    f.thread("1", listing(&[message("m", "not-included")]));
    f.app("2");
    let out = f.poll(&["1", "2"], false).await;
    assert_eq!(out.messages.keys().collect::<Vec<_>>(), ["2"]);
}
