use super::*;
use crate::notify::model::EventKind;

fn item(kind: DestinationKind, events: Vec<NotifyEvent>) -> OutboxItem {
    OutboxItem {
        delivery_id: "delivery".into(),
        dest_hash: "hash".into(),
        dest_kind: kind,
        app_id: Some("123456".into()),
        app_name: Some("Demo".into()),
        bundle_id: None,
        events,
        created_at: 0,
        attempts: 0,
        next_attempt_at: 0,
    }
}

fn version(from: &str, to: &str) -> NotifyEvent {
    NotifyEvent::AppStoreVersion {
        kind: EventKind::AppStoreVersion,
        version_id: "v".into(),
        platform: Some("IOS".into()),
        version_string: Some("1.2.0".into()),
        from_state: Some(from.into()),
        to_state: to.into(),
    }
}

fn submission(to: &str) -> NotifyEvent {
    NotifyEvent::ReviewSubmission {
        kind: EventKind::ReviewSubmission,
        submission_id: "s".into(),
        platform: None,
        version_id: None,
        from_state: Some("IN_REVIEW".into()),
        to_state: to.into(),
    }
}

fn message(body: &str) -> NotifyEvent {
    NotifyEvent::ReviewerMessage {
        message_id: "m".into(),
        thread_id: "t".into(),
        submission_id: "s".into(),
        created_date: None,
        rejection_codes: vec!["2.1.0".into()],
        body_excerpt: Some(body.into()),
    }
}

fn distribution(audience: &str, to: &str) -> NotifyEvent {
    NotifyEvent::BetaDistribution {
        build_id: "b".into(),
        build_version: "45".into(),
        marketing_version: Some("1.2.0".into()),
        platform: Some("MAC_OS".into()),
        audience: audience.into(),
        from_state: None,
        to_state: to.into(),
    }
}

fn slack_text(item: &OutboxItem, locale: Locale, body: bool) -> String {
    render_payload(item, locale, body)["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn shows_before_and_after_with_link_and_time() {
    let item = item(
        DestinationKind::Slack,
        vec![version("IN_REVIEW", "REJECTED")],
    );
    let text = slack_text(&item, Locale::En, false);
    assert!(text.starts_with("*🚨 Action needed — Demo*"), "{text}");
    assert!(
        text.contains("1.2.0 · iOS: In review → *Rejected*"),
        "{text}"
    );
    assert!(text.contains("Detected: 1970-01-01 00:00 UTC"), "{text}");
    assert!(
        text.contains("<https://appstoreconnect.apple.com/apps/123456|Open in App Store Connect>"),
        "{text}"
    );
}

#[test]
fn non_numeric_app_id_never_reaches_the_link() {
    let mut item = item(DestinationKind::Slack, vec![version("A", "B")]);
    item.app_id = Some("1|https://evil.example".into());
    let text = slack_text(&item, Locale::En, false);
    assert!(!text.contains("evil"), "{text}");
    assert!(text.contains("<https://appstoreconnect.apple.com/apps|"));
}

#[test]
fn slack_text_cannot_mention_or_link() {
    let body = "<!channel> @here <https://evil.example|x> www.evil.example\u{202E}";
    let mut item = item(DestinationKind::Slack, vec![message(body)]);
    item.app_name = Some("<@U123> & co".into());
    let text = slack_text(&item, Locale::En, true);
    for raw in ["<!channel>", "<@U123>", "@here", "https://evil", "www.evil"] {
        assert!(!text.contains(raw), "{raw} in {text}");
    }
    assert!(!text.contains('\u{202E}'));
    assert!(text.contains("&lt;!channel&gt;"), "{text}");
    assert!(text.contains("&amp; co"), "{text}");
}

#[test]
fn discord_disables_mentions_and_masked_links() {
    let body = "@everyone <@123> [click](https://evil.example)";
    let item = item(DestinationKind::Discord, vec![message(body)]);
    let payload = render_payload(&item, Locale::En, true);
    assert_eq!(payload["allowed_mentions"], json!({"parse": []}));
    let description = payload["embeds"][0]["description"].as_str().unwrap();
    for raw in ["@everyone", "<@123", "[click]", "https://evil"] {
        assert!(!description.contains(raw), "{raw} in {description}");
    }
    assert_eq!(
        payload["embeds"][0]["url"],
        "https://appstoreconnect.apple.com/apps/123456"
    );
}

#[test]
fn excerpt_follows_current_disclosure() {
    let item = item(DestinationKind::Slack, vec![message("private words")]);
    assert!(slack_text(&item, Locale::En, true).contains("> private words"));
    let hidden = slack_text(&item, Locale::En, false);
    assert!(!hidden.contains("private words"));
    assert!(hidden.contains("Guidelines: 2.1.0"), "{hidden}");
}

#[test]
fn completed_submission_is_not_called_approval() {
    let item = item(DestinationKind::Slack, vec![submission("COMPLETE")]);
    let en = slack_text(&item, Locale::En, false);
    assert!(en.contains("Submission completed"), "{en}");
    assert!(en.contains("not an approval"), "{en}");
    assert!(!en.contains("✅"), "{en}");
    let ja = slack_text(&item, Locale::Ja, false);
    assert!(ja.contains("提出処理が完了"), "{ja}");
    assert!(ja.contains("承認ではありません"), "{ja}");
}

#[test]
fn localizes_distribution_audiences() {
    let events = vec![
        distribution("internal", "IN_BETA_TESTING"),
        distribution("external", "MISSING_EXPORT_COMPLIANCE"),
    ];
    let item = item(DestinationKind::Slack, events);
    let text = slack_text(&item, Locale::Ja, false);
    assert!(text.contains("TestFlight 配信"), "{text}");
    assert!(
        text.contains("1.2.0 (45) · macOS · 内部テスト: （新規） → *テスト中*"),
        "{text}"
    );
    let external = text.find("外部テスト").unwrap();
    assert!(external < text.find("内部テスト").unwrap(), "{text}");
}

#[test]
fn urgent_events_survive_truncation() {
    let mut events = vec![submission("IN_REVIEW"); 200];
    events.push(version("IN_REVIEW", "REJECTED"));
    for kind in [DestinationKind::Slack, DestinationKind::Discord] {
        let payload = render_payload(&item(kind, events.clone()), Locale::En, false);
        let body = payload["text"]
            .as_str()
            .or_else(|| payload["embeds"][0]["description"].as_str())
            .unwrap();
        assert!(body.chars().count() <= MAX_BODY_CHARS);
        assert!(body.contains("Rejected"), "{body}");
        assert!(body.contains("more changes"), "{body}");
        assert!(body.contains("/apps/123456"), "{body}");
    }
}

#[test]
fn oversized_excerpt_keeps_the_message_line() {
    let events = vec![message(&"&".repeat(500)); 3];
    let item = item(DestinationKind::Slack, events);
    let text = slack_text(&item, Locale::En, true);
    assert!(text.chars().count() <= MAX_BODY_CHARS);
    assert_eq!(text.matches("message from App Review").count(), 3);
}

#[test]
fn auth_alert_without_an_app() {
    let event = NotifyEvent::ReviewerAuthRequired { reason: None };
    let mut item = item(DestinationKind::Slack, vec![event]);
    item.app_id = None;
    item.app_name = None;
    let text = slack_text(&item, Locale::Ja, false);
    assert!(text.contains("対応が必要です — asc-mcp"), "{text}");
    assert!(text.contains("再ログイン"), "{text}");
}
