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

fn review(rating: u8, previous: Option<u8>) -> NotifyEvent {
    review_with(rating, previous, Some("USA"), None, None)
}

fn review_with(
    rating: u8,
    previous_rating: Option<u8>,
    territory: Option<&str>,
    title: Option<&str>,
    body: Option<&str>,
) -> NotifyEvent {
    NotifyEvent::CustomerReview {
        review_id: "r".into(),
        rating,
        previous_rating,
        territory: territory.map(str::to_owned),
        created_date: None,
        fingerprint: "fingerprint".into(),
        title_excerpt: title.map(str::to_owned),
        body_excerpt: body.map(str::to_owned),
    }
}

/// The message text of either destination.
fn body_of(kind: DestinationKind, events: Vec<NotifyEvent>, locale: Locale, body: bool) -> String {
    let payload = render_payload(&item(kind, events), locale, body);
    payload["text"]
        .as_str()
        .or_else(|| payload["embeds"][0]["description"].as_str())
        .unwrap()
        .to_owned()
}

#[test]
fn new_and_edited_reviews_are_localized_for_both_destinations() {
    use DestinationKind::{Discord, Slack};
    use Locale::{En, Ja};
    for (kind, locale, event, line) in [
        (
            Slack,
            En,
            review(5, None),
            "✅ *New review* · ★★★★★ (5/5) · USA",
        ),
        (
            Slack,
            Ja,
            review(5, None),
            "✅ *新規レビュー* · ★★★★★ (5/5) · USA",
        ),
        (
            Discord,
            En,
            review(1, None),
            "🚨 **New review** · ★☆☆☆☆ (1/5) · USA",
        ),
        (
            Discord,
            Ja,
            review(3, None),
            "🔔 **新規レビュー** · ★★★☆☆ (3/5) · USA",
        ),
        (
            Slack,
            En,
            review(5, Some(1)),
            "✅ *Edited review* · ★1 → ★5 (★★★★★) · USA",
        ),
        (
            Discord,
            Ja,
            review(2, Some(5)),
            "🚨 **編集されたレビュー** · ★5 → ★2 (★★☆☆☆) · USA",
        ),
        (
            Slack,
            Ja,
            review(4, Some(4)),
            "✅ *編集されたレビュー* · ★★★★☆ (4/5) · USA",
        ),
        (
            Discord,
            En,
            review(4, Some(4)),
            "✅ **Edited review** · ★★★★☆ (4/5) · USA",
        ),
    ] {
        let text = body_of(kind, vec![event], locale, false);
        assert!(text.contains(line), "{line} not in {text}");
        let heading = match locale {
            En => "Customer reviews",
            Ja => "カスタマーレビュー",
        };
        assert!(text.contains(heading), "{text}");
    }
}

#[test]
fn a_review_without_a_territory_ends_after_the_rating() {
    let event = review_with(5, None, None, None, None);
    let text = slack_text(
        &item(DestinationKind::Slack, vec![event]),
        Locale::En,
        false,
    );
    assert!(text.contains("★★★★★ (5/5)\n\n"), "{text}");
}

#[test]
fn rating_sets_the_severity_of_a_review() {
    for (rating, headline, color) in [
        (1, "🚨 Action needed", 0xE5484D),
        (2, "🚨 Action needed", 0xE5484D),
        (3, "🔔 Important update", 0x0A84FF),
        (4, "✅ Good news", 0x30A46C),
        (5, "✅ Good news", 0x30A46C),
    ] {
        let item = item(DestinationKind::Discord, vec![review(rating, None)]);
        let embed = render_payload(&item, Locale::En, false)["embeds"][0].clone();
        assert_eq!(embed["color"], color, "{rating} stars");
        assert_eq!(embed["title"], format!("{headline} — Demo"));
    }
}

#[test]
fn app_review_messages_stay_above_low_ratings() {
    let events = vec![review(1, None), message("words")];
    let text = slack_text(&item(DestinationKind::Slack, events), Locale::En, false);
    let messages = text.find("App Review messages").unwrap();
    assert!(messages < text.find("Customer reviews").unwrap(), "{text}");
}

#[test]
fn review_text_is_only_shown_while_disclosure_is_on() {
    for (title, body, quote) in [
        (Some("TITLE"), Some("BODY"), "\n> TITLE — BODY\n"),
        (Some("TITLE"), None, "\n> TITLE\n"),
        (None, Some("BODY"), "\n> BODY\n"),
    ] {
        for kind in [DestinationKind::Slack, DestinationKind::Discord] {
            let event = review_with(5, None, None, title, body);
            let shown = body_of(kind, vec![event.clone()], Locale::En, true);
            assert!(shown.contains(quote), "{quote} not in {shown}");
            let hidden = body_of(kind, vec![event], Locale::En, false);
            for raw in ["TITLE", "BODY", "\n>"] {
                assert!(!hidden.contains(raw), "{raw} in {hidden}");
            }
        }
    }
    let silent = body_of(
        DestinationKind::Slack,
        vec![review_with(5, None, None, Some(""), None)],
        Locale::En,
        true,
    );
    assert!(!silent.contains("\n>"), "{silent}");
}

#[test]
fn review_text_cannot_mention_link_or_format() {
    let event = review_with(
        1,
        None,
        Some("<@U1>\u{202E}"),
        Some("<!channel> *bold* ~struck~ `code` _italic_"),
        Some(
            "@everyone @here <@123> [click](https://evil.example) www.evil.example\u{202E}\nx\u{7}",
        ),
    );
    for kind in [DestinationKind::Slack, DestinationKind::Discord] {
        let text = body_of(kind, vec![event.clone()], Locale::En, true);
        for raw in [
            "<!channel>",
            "<@U1",
            "<@123",
            "@everyone",
            "@here",
            "[click]",
            "https://evil",
            "www.evil",
            "*bold*",
            "~struck~",
            "_italic_",
            "\u{202E}",
            "\u{7}",
        ] {
            // Slack has no masked links, so brackets stay as they are there.
            let slack_brackets = kind == DestinationKind::Slack && raw == "[click]";
            assert!(slack_brackets || !text.contains(raw), "{raw:?} in {text}");
        }
    }
    let discord = render_payload(
        &item(DestinationKind::Discord, vec![event.clone()]),
        Locale::En,
        true,
    );
    assert_eq!(discord["allowed_mentions"], json!({"parse": []}));
    let slack = body_of(DestinationKind::Slack, vec![event], Locale::En, true);
    assert!(slack.contains("&lt;!channel&gt;"), "{slack}");
    assert!(!slack.contains('`'), "{slack}");
    assert!(slack.contains("ˍitalicˍ"), "{slack}");
}

#[test]
fn review_text_is_cut_to_the_excerpt_limit() {
    let (title, body) = ("t".repeat(120), "b".repeat(500));
    let event = review_with(5, None, None, Some(&title), Some(&body));
    let text = body_of(DestinationKind::Slack, vec![event], Locale::En, true);
    let kept = "b".repeat(MAX_EXCERPT - title.len() - 3);
    assert!(text.contains(&format!("\n> {title} — {kept}…\n")), "{text}");
}

#[test]
fn many_long_reviews_stay_within_the_body_limit() {
    let long = "&".repeat(500);
    let events = vec![review_with(1, None, Some("USA"), None, Some(&long)); 200];
    for kind in [DestinationKind::Slack, DestinationKind::Discord] {
        let text = body_of(kind, events.clone(), Locale::En, true);
        assert!(text.chars().count() <= MAX_BODY_CHARS);
        assert!(text.contains("New review"), "{text}");
        assert!(text.contains("more changes"), "{text}");
        assert!(text.contains("/apps/123456"), "{text}");
    }
}
