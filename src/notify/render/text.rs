//! Severity, localized labels and the escaping of untrusted text.

use serde_json::Value;

use crate::notify::model::{DestinationKind, Locale};
use crate::output::redact;

const MAX_FIELD_CHARS: usize = super::MAX_FIELD_CHARS;

/// Ordered from most to least urgent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Severity {
    Alert,
    Good,
    Important,
    Routine,
}

pub(super) fn marker(severity: Severity) -> &'static str {
    match severity {
        Severity::Alert => "🚨",
        Severity::Good => "✅",
        Severity::Important => "🔔",
        Severity::Routine => "•",
    }
}

/// `A` alert, `G` good news, `N` ranked by the event kind alone.
#[rustfmt::skip]
const STATES: &[(&str, char, &str, &str)] = &[
    ("ACCEPTED", 'G', "Accepted", "承認済み"),
    ("APPROVED", 'G', "Approved", "承認済み"),
    ("BETA_APPROVED", 'G', "Beta approved", "ベータ承認済み"),
    ("BETA_REJECTED", 'A', "Beta rejected", "ベータ審査で却下"),
    ("CANCELING", 'N', "Canceling", "取り消し中"),
    ("COMPLETE", 'N', "Submission completed", "提出処理が完了"),
    ("COMPLETING", 'N', "Completing", "完了処理中"),
    ("DEVELOPER_REJECTED", 'N', "Removed by developer", "デベロッパが取り下げ"),
    ("DEVELOPER_REMOVED_FROM_SALE", 'N', "Removed from sale by developer", "デベロッパが配信停止"),
    ("EXPIRED", 'N', "Expired", "期限切れ"),
    ("FAILED", 'A', "Processing failed", "処理失敗"),
    ("INVALID", 'A', "Invalid", "無効"),
    ("INVALID_BINARY", 'A', "Invalid binary", "無効なバイナリ"),
    ("IN_BETA_REVIEW", 'N', "In beta review", "ベータ審査中"),
    ("IN_BETA_TESTING", 'G', "Testing", "テスト中"),
    ("IN_EXPORT_COMPLIANCE_REVIEW", 'N', "Export compliance in review", "輸出コンプライアンス確認中"),
    ("IN_REVIEW", 'N', "In review", "審査中"),
    ("METADATA_REJECTED", 'A', "Metadata rejected", "メタデータが却下"),
    ("MISSING_EXPORT_COMPLIANCE", 'A', "Missing export compliance", "輸出コンプライアンス情報が未入力"),
    ("PENDING_APPLE_RELEASE", 'N', "Pending Apple release", "Apple のリリース待ち"),
    ("PENDING_CONTRACT", 'N', "Pending contract", "契約の締結待ち"),
    ("PENDING_DEVELOPER_RELEASE", 'G', "Approved, waiting for your release", "承認済み・手動リリース待ち"),
    ("PREPARE_FOR_SUBMISSION", 'N', "Preparing for submission", "提出準備中"),
    ("PROCESSING", 'N', "Processing", "処理中"),
    ("PROCESSING_EXCEPTION", 'A', "Processing exception", "処理エラー"),
    ("PROCESSING_FOR_APP_STORE", 'N', "Processing for the App Store", "App Store 向けに処理中"),
    ("PROCESSING_FOR_DISTRIBUTION", 'N', "Processing for distribution", "配信向けに処理中"),
    ("READY_FOR_BETA_SUBMISSION", 'N', "Ready to submit for beta review", "ベータ審査に提出可能"),
    ("READY_FOR_BETA_TESTING", 'N', "Ready to test", "テスト可能"),
    ("READY_FOR_DISTRIBUTION", 'G', "Ready for distribution", "配信可能"),
    ("READY_FOR_REVIEW", 'N', "Ready for review", "審査に提出可能"),
    ("READY_FOR_SALE", 'G', "Ready for sale", "販売中"),
    ("REJECTED", 'A', "Rejected", "却下"),
    ("REMOVED_FROM_SALE", 'A', "Removed from sale", "配信停止"),
    ("REPLACED_WITH_NEW_VERSION", 'N', "Replaced by a new version", "新しいバージョンに置き換え"),
    ("UNRESOLVED_ISSUES", 'A', "Unresolved issues", "未解決の問題あり"),
    ("VALID", 'G', "Processed", "処理完了"),
    ("WAITING_FOR_BETA_REVIEW", 'N', "Waiting for beta review", "ベータ審査待ち"),
    ("WAITING_FOR_EXPORT_COMPLIANCE", 'N', "Waiting for export compliance", "輸出コンプライアンス待ち"),
    ("WAITING_FOR_REVIEW", 'N', "Waiting for review", "審査待ち"),
];

pub(super) fn severity(state: &str, important: bool) -> Severity {
    match STATES.iter().find(|row| row.0 == state).map(|row| row.1) {
        Some('A') => Severity::Alert,
        Some('G') => Severity::Good,
        _ if important => Severity::Important,
        _ => Severity::Routine,
    }
}

pub(super) struct Style {
    pub(super) kind: DestinationKind,
    pub(super) locale: Locale,
}

impl Style {
    pub(super) fn tr<'a>(&self, en: &'a str, ja: &'a str) -> &'a str {
        match self.locale {
            Locale::En => en,
            Locale::Ja => ja,
        }
    }

    pub(super) fn bold(&self, text: &str) -> String {
        match self.kind {
            DestinationKind::Slack => format!("*{text}*"),
            DestinationKind::Discord => format!("**{text}**"),
        }
    }

    pub(super) fn link(&self, url: &str, label: &str) -> String {
        match self.kind {
            DestinationKind::Slack => format!("<{url}|{label}>"),
            DestinationKind::Discord => format!("[{label}]({url})"),
        }
    }

    /// Redacts, flattens to one line, truncates, then removes every way the
    /// text could become a mention, a link or markup.
    pub(super) fn safe(&self, raw: &str, max: usize) -> String {
        let mut value = Value::String(raw.to_owned());
        redact::redact(&mut value, &redact::Policy::default());
        let visible: String = value
            .as_str()
            .unwrap_or_default()
            .chars()
            .filter(|c| {
                !matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}'
                    | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}')
            })
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let mut text = visible.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().count() > max {
            text = text.chars().take(max).chain(['…']).collect();
        }

        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match (self.kind, c) {
                (DestinationKind::Slack, '&') => out.push_str("&amp;"),
                (DestinationKind::Slack, '<') => out.push_str("&lt;"),
                (DestinationKind::Slack, '>') => out.push_str("&gt;"),
                (DestinationKind::Slack, '*') => out.push('∗'),
                (DestinationKind::Slack, '~') => out.push('∼'),
                // Slack cannot escape `_`, so a look-alike replaces it.
                (DestinationKind::Slack, '_') => out.push('ˍ'),
                (DestinationKind::Slack, '`') => out.push('\''),
                (
                    DestinationKind::Discord,
                    '\\' | '*' | '_' | '~' | '`' | '|' | '<' | '>' | '[' | ']',
                ) => out.extend(['\\', c]),
                _ => out.push(c),
            }
            // A zero-width space stops mentions, scheme URLs and bare domains.
            let next = chars.peek();
            if c == '@'
                || (c == ':' && next == Some(&'/'))
                || (matches!(c, '.' | '。' | '．' | '｡') && next.is_some_and(|n| n.is_alphabetic()))
            {
                out.push('\u{200B}');
            }
        }
        out
    }

    pub(super) fn state(&self, code: &str) -> String {
        match STATES.iter().find(|row| row.0 == code) {
            Some((_, _, en, ja)) => self.tr(en, ja).to_owned(),
            None => self.safe(code, MAX_FIELD_CHARS),
        }
    }

    pub(super) fn platform(&self, platform: &str) -> String {
        match platform {
            "IOS" => "iOS".into(),
            "MAC_OS" => "macOS".into(),
            "TV_OS" => "tvOS".into(),
            "VISION_OS" => "visionOS".into(),
            other => self.safe(other, MAX_FIELD_CHARS),
        }
    }
}
