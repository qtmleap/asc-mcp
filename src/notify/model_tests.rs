use super::model::*;
use serde_json::json;

fn build() -> BuildSnap {
    BuildSnap {
        id: "b1".into(),
        version: "42".into(),
        marketing_version: Some("1.2".into()),
        platform: Some("IOS".into()),
        uploaded_date: Some("2026-01-01T00:00:00Z".into()),
        processing_state: "VALID".into(),
        expired: false,
        internal_build_state: None,
        external_build_state: None,
        beta_review_state: None,
    }
}

#[test]
fn event_names_round_trip_and_match_the_stored_form() {
    for kind in EventFilter::all()
        .0
        .into_iter()
        .chain([EventKind::BuildExpired])
    {
        assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
        assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
    }
    assert_eq!(EventKind::BuildExpired.as_str(), "build_expired");
    assert_eq!(EventKind::CustomerReview.as_str(), "customer_review");
    assert_eq!(EventFilter::all().0.len(), 11);
    assert_eq!(EventKind::parse("Beta_Distribution"), None);
    assert_eq!(EventKind::parse(""), None);
}

#[test]
fn important_preset_leaves_out_routine_events() {
    let important = EventFilter::important();
    for routine in [
        EventKind::AppStoreVersionMinor,
        EventKind::ReviewSubmission,
        EventKind::BuildActivity,
    ] {
        assert!(!important.allows(routine));
        assert!(EventFilter::all().allows(routine));
    }
    assert!(important.allows(EventKind::BetaDistribution));
    assert!(important.allows(EventKind::CustomerReview));
    assert_eq!(important.0.len(), 8);
}

#[test]
fn neither_preset_includes_build_expiry() {
    assert!(!EventFilter::all().allows(EventKind::BuildExpired));
    assert!(!EventFilter::important().allows(EventKind::BuildExpired));
    assert!(!EventKind::BuildExpired.is_important());
    // Processing uploads are a separate kind that `all` still includes.
    assert!(EventFilter::all().allows(EventKind::BuildActivity));
}

#[test]
fn an_expiry_queued_as_build_activity_counts_as_build_expired() {
    for (expired, expected) in [
        (true, EventKind::BuildExpired),
        (false, EventKind::BuildActivity),
    ] {
        let stored = json!({
            "type": "build_processing",
            "kind": "build_activity",
            "build_id": "b1",
            "build_version": "42",
            "marketing_version": null,
            "platform": null,
            "from_state": "PROCESSING",
            "to_state": "PROCESSING",
            "expired": expired,
        });
        let event: NotifyEvent = serde_json::from_value(stored).unwrap();
        assert_eq!(event.kind(), expected, "expired: {expired}");
    }
}

#[test]
fn beta_distribution_event_has_its_kind_and_stored_shape() {
    let event = NotifyEvent::BetaDistribution {
        build_id: "b1".into(),
        build_version: "42".into(),
        marketing_version: None,
        platform: None,
        audience: "internal".into(),
        from_state: None,
        to_state: "IN_BETA_TESTING".into(),
    };
    assert_eq!(event.kind(), EventKind::BetaDistribution);
    let stored = serde_json::to_value(&event).unwrap();
    assert_eq!(stored["type"], "beta_distribution");
    assert_eq!(stored["audience"], "internal");
    assert_eq!(
        serde_json::from_value::<NotifyEvent>(stored).unwrap(),
        event
    );
}

#[test]
fn strip_body_removes_only_the_excerpt() {
    let message = |body_excerpt| NotifyEvent::ReviewerMessage {
        message_id: "m1".into(),
        thread_id: "t1".into(),
        submission_id: "s1".into(),
        created_date: None,
        rejection_codes: vec!["2.1".into()],
        body_excerpt,
    };
    let mut event = message(Some("text".into()));
    event.strip_body();
    assert_eq!(event, message(None));
}

fn customer_review(previous_rating: Option<u8>, fingerprint: &str) -> NotifyEvent {
    NotifyEvent::CustomerReview {
        review_id: "r1".into(),
        rating: 4,
        previous_rating,
        territory: Some("JPN".into()),
        created_date: Some("2026-01-01T00:00:00Z".into()),
        fingerprint: fingerprint.into(),
        title_excerpt: Some("title".into()),
        body_excerpt: Some("body".into()),
    }
}

#[test]
fn customer_review_event_has_its_kind_and_stored_shape() {
    let event = customer_review(Some(1), "f1");
    assert_eq!(event.kind(), EventKind::CustomerReview);
    let stored = serde_json::to_value(&event).unwrap();
    assert_eq!(stored["type"], "customer_review");
    assert_eq!(stored["previous_rating"], 1);
    assert_eq!(
        serde_json::from_value::<NotifyEvent>(stored).unwrap(),
        event
    );
}

#[test]
fn strip_body_removes_both_customer_review_excerpts() {
    let mut event = customer_review(None, "f1");
    event.strip_body();
    let mut expected = serde_json::to_value(customer_review(None, "f1")).unwrap();
    expected["title_excerpt"] = json!(null);
    expected["body_excerpt"] = json!(null);
    assert_eq!(serde_json::to_value(event).unwrap(), expected);
}

#[test]
fn outbox_dedup_key_separates_apps_changes_and_revisions() {
    let key = |previous, fingerprint| {
        customer_review(previous, fingerprint)
            .outbox_dedup_key(Some("7"))
            .unwrap()
    };
    assert_eq!(key(None, "f1"), "customer_review:7:r1:new:f1");
    assert_eq!(key(Some(1), "f1"), "customer_review:7:r1:edit:f1");
    // The rating before the edit does not make it a different revision.
    assert_eq!(key(Some(2), "f1"), key(Some(1), "f1"));
    assert_ne!(key(Some(1), "f2"), key(Some(1), "f1"));
    let other_app = customer_review(None, "f1").outbox_dedup_key(Some("8"));
    assert_ne!(other_app, Some(key(None, "f1")));
    let auth = NotifyEvent::ReviewerAuthRequired { reason: None };
    assert_eq!(auth.outbox_dedup_key(Some("7")), None);
    assert_eq!(auth.customer_review_id(), None);
    assert_eq!(customer_review(None, "f1").customer_review_id(), Some("r1"));
}

#[test]
fn a_build_is_unresolved_only_while_apple_is_working_on_it() {
    assert!(!build().is_unresolved());
    let mut uploading = build();
    uploading.processing_state = "PROCESSING".into();
    assert!(uploading.is_unresolved());
    uploading.expired = true;
    assert!(!uploading.is_unresolved());

    for (state, expected) in [
        ("WAITING_FOR_BETA_REVIEW", true),
        ("BETA_APPROVED", true),
        ("IN_BETA_TESTING", false),
        ("READY_FOR_BETA_SUBMISSION", false),
        ("BETA_REJECTED", false),
    ] {
        let mut external = build();
        external.external_build_state = Some(state.into());
        assert_eq!(external.is_unresolved(), expected, "{state}");
    }
    let mut internal = build();
    internal.internal_build_state = Some("IN_EXPORT_COMPLIANCE_REVIEW".into());
    assert!(internal.is_unresolved());
    let mut review = build();
    review.beta_review_state = Some("IN_REVIEW".into());
    assert!(review.is_unresolved());
    review.beta_review_state = Some("APPROVED".into());
    assert!(!review.is_unresolved());
}

#[test]
fn a_build_stored_without_the_internal_state_still_loads() {
    let mut stored = serde_json::to_value(build()).unwrap();
    stored
        .as_object_mut()
        .unwrap()
        .remove("internal_build_state");
    assert_eq!(
        serde_json::from_value::<BuildSnap>(stored).unwrap(),
        build()
    );
    assert_eq!(json!(Locale::Ja), "ja");
}

#[test]
fn excerpt_turns_html_into_one_plain_line() {
    for (html, expected) in [
        ("<p>Hello,</p>\n<p>W<b>or</b>ld</p>", "Hello, World"),
        ("a<br/>b&nbsp;&nbsp;c\u{0}\u{7}", "a b c"),
        (
            "&lt;b&gt; &amp;lt; &quot;x&quot; &#39;y&#x27;",
            "<b> &lt; \"x\" 'y'",
        ),
        ("x<script>alert('</p>')</script>y", "x y"),
        ("x <!-- hidden > --> y", "x y"),
        ("<a title=\"1 > 0\" href='#'>link</a>", "link"),
        ("1 < 2 & 3 &unknown; &", "1 < 2 & 3 &unknown; &"),
        ("safe\u{202E}evil", "safeevil"),
        ("text <a href=\"https://example.test", "text"),
        ("", ""),
    ] {
        assert_eq!(html_to_plain_excerpt(html, 500), expected, "{html:?}");
    }
}

#[test]
fn excerpt_counts_characters_not_bytes() {
    assert_eq!(html_to_plain_excerpt("審査結果", 4), "審査結果");
    assert_eq!(html_to_plain_excerpt("審査結果です", 4), "審査結…");
    assert_eq!(html_to_plain_excerpt("ab cd", 4), "ab…");
    assert_eq!(html_to_plain_excerpt("ab", 0), "");
}

#[test]
fn excerpt_redacts_secrets_before_it_is_cut() {
    crate::output::remember("model-test-secret-value");
    let text = html_to_plain_excerpt("key model-test-<i>secret</i>-value end", 500);
    assert_eq!(text, "key [REDACTED by asc-mcp] end");
    let cut = html_to_plain_excerpt("key model-test-secret-value end", 12);
    assert!(!cut.contains("model-test"), "{cut}");
}

#[test]
fn plain_excerpt_cleans_text_without_reading_it_as_markup() {
    for (raw, expected) in [
        ("  Great\n\n\tapp \u{3000} ", "Great app"),
        ("1 < 2 & <b>x</b> &amp;", "1 < 2 & <b>x</b> &amp;"),
        ("safe\u{202E}evil\u{0}\u{7}\u{2066}", "safeevil"),
        (" \u{200F} ", ""),
        ("", ""),
    ] {
        assert_eq!(plain_text_excerpt(raw, 500), expected, "{raw:?}");
    }
    assert_eq!(plain_text_excerpt("とても良い", 5), "とても良い");
    assert_eq!(plain_text_excerpt("とても良いです", 5), "とても良…");
}

#[test]
fn plain_excerpt_redacts_secrets_before_it_is_cut() {
    crate::output::remember("model-plain-secret-value");
    let text = plain_text_excerpt("key model-plain-\u{202E}secret-value end", 500);
    assert_eq!(text, "key [REDACTED by asc-mcp] end");
    let cut = plain_text_excerpt("key model-plain-secret-value end", 12);
    assert!(!cut.contains("model-plain"), "{cut}");
}
