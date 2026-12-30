//! Renders a grouped outbox item into a Slack or Discord webhook payload.
//! Every string that did not originate in this file goes through `Style::safe`.

use serde_json::{Value, json};

use super::model::{DestinationKind, Locale, NotifyEvent};
use super::state::OutboxItem;

const MAX_BODY_CHARS: usize = 3500;
const OMITTED_NOTE_RESERVE: usize = 100;
const MAX_NAME_CHARS: usize = 80;
const MAX_FIELD_CHARS: usize = 60;
const MAX_EXCERPT: usize = super::model::MAX_EXCERPT_CHARS;
const MAX_CODES: usize = 5;
const APPS_URL: &str = "https://appstoreconnect.apple.com/apps";

mod text;
use text::{Severity, Style, marker, severity};

struct Entry {
    category: usize,
    severity: Severity,
    line: String,
    excerpt: Option<String>,
}

const HEADINGS: [(&str, &str); 8] = [
    ("App Review messages", "App Review からのメッセージ"),
    ("Reviewer session", "審査確認用セッション"),
    ("App Store version", "App Store バージョン"),
    ("Review submission", "審査提出"),
    ("TestFlight build", "TestFlight ビルド"),
    ("TestFlight beta review", "TestFlight ベータ審査"),
    ("TestFlight distribution", "TestFlight 配信"),
    ("Customer reviews", "カスタマーレビュー"),
];

/// Ratings are 1 to 5; anything higher is shown as 5.
fn stars(rating: u8) -> String {
    let filled = usize::from(rating.min(5));
    format!("{}{}", "★".repeat(filled), "☆".repeat(5 - filled))
}

fn review_severity(rating: u8) -> Severity {
    match rating {
        0..=2 => Severity::Alert,
        3 => Severity::Important,
        _ => Severity::Good,
    }
}

impl Style {
    fn subject(&self, name: String, platform: &Option<String>) -> String {
        match platform {
            Some(platform) => format!("{name} · {}", self.platform(platform)),
            None => name,
        }
    }

    fn build(&self, number: &str, marketing: &Option<String>, platform: &Option<String>) -> String {
        let number = self.safe(number, MAX_FIELD_CHARS);
        let name = match marketing {
            Some(version) => format!("{} ({number})", self.safe(version, MAX_FIELD_CHARS)),
            None => format!("{} {number}", self.tr("Build", "ビルド")),
        };
        self.subject(name, platform)
    }

    /// `before → after` line; the new state is bold when the event matters.
    fn change(
        &self,
        category: usize,
        subject: String,
        from: &Option<String>,
        to: &str,
        important: bool,
    ) -> Entry {
        let level = severity(to, important);
        let before = match from {
            Some(from) => self.state(from),
            None => self.tr("(new)", "（新規）").to_owned(),
        };
        let mut after = self.state(to);
        if level != Severity::Routine {
            after = self.bold(&after);
        }
        Entry {
            category,
            severity: level,
            line: format!("{} {subject}: {before} → {after}", marker(level)),
            excerpt: None,
        }
    }

    fn entry(&self, event: &NotifyEvent, include_body: bool) -> Entry {
        use NotifyEvent as E;
        let (category, subject, from, to) = match event {
            E::AppStoreVersion {
                platform,
                version_string,
                from_state,
                to_state,
                ..
            } => {
                let name = match version_string {
                    Some(version) => self.safe(version, MAX_FIELD_CHARS),
                    None => self.tr("Version", "バージョン").to_owned(),
                };
                (
                    2,
                    self.subject(name, platform),
                    from_state,
                    to_state.as_str(),
                )
            }
            E::ReviewSubmission {
                platform,
                from_state,
                to_state,
                ..
            } => {
                let name = self.tr("Submission", "提出").to_owned();
                (
                    3,
                    self.subject(name, platform),
                    from_state,
                    to_state.as_str(),
                )
            }
            E::BuildProcessing {
                build_version: number,
                marketing_version: marketing,
                platform,
                from_state,
                to_state,
                expired,
                ..
            } => {
                let shown = if *expired { "EXPIRED" } else { to_state };
                (
                    4,
                    self.build(number, marketing, platform),
                    from_state,
                    shown,
                )
            }
            E::BetaReview {
                build_version: number,
                marketing_version: marketing,
                platform,
                from_state,
                to_state,
                ..
            } => (
                5,
                self.build(number, marketing, platform),
                from_state,
                to_state.as_str(),
            ),
            E::BetaDistribution {
                build_version: number,
                marketing_version: marketing,
                platform,
                audience,
                from_state,
                to_state,
                ..
            } => {
                let audience = match audience.as_str() {
                    "internal" => self.tr("Internal testing", "内部テスト").to_owned(),
                    "external" => self.tr("External testing", "外部テスト").to_owned(),
                    other => self.safe(other, MAX_FIELD_CHARS),
                };
                let build = self.build(number, marketing, platform);
                (
                    6,
                    format!("{build} · {audience}"),
                    from_state,
                    to_state.as_str(),
                )
            }
            E::ReviewerMessage {
                created_date,
                rejection_codes,
                body_excerpt,
                ..
            } => {
                let excerpt = body_excerpt.as_deref().filter(|_| include_body);
                return self.message(created_date.as_deref(), rejection_codes, excerpt);
            }
            E::ReviewerAuthRequired { reason } => return self.sign_in(reason.as_deref()),
            E::CustomerReview {
                rating,
                previous_rating,
                territory,
                title_excerpt,
                body_excerpt,
                ..
            } => {
                let text = [title_excerpt, body_excerpt]
                    .into_iter()
                    .filter(|_| include_body)
                    .filter_map(|part| part.as_deref())
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" — ");
                return self.customer_review(*rating, *previous_rating, territory, &text);
            }
        };
        let mut entry = self.change(category, subject, from, to, event.kind().is_important());
        if category == 3 && to == "COMPLETE" {
            entry.line.push_str(self.tr(
                " (not an approval — check the version state)",
                " （承認ではありません。バージョンの状態を確認してください）",
            ));
        }
        entry
    }

    fn message(&self, date: Option<&str>, codes: &[String], excerpt: Option<&str>) -> Entry {
        let title = self.bold(self.tr(
            "New or updated message from App Review",
            "App Review から新規または更新されたメッセージ",
        ));
        let mut line = format!("{} {title}", marker(Severity::Alert));
        if !codes.is_empty() {
            let codes: Vec<_> = codes
                .iter()
                .take(MAX_CODES)
                .map(|code| self.safe(code, MAX_FIELD_CHARS))
                .collect();
            let label = self.tr("Guidelines", "ガイドライン");
            line.push_str(&format!("\n{label}: {}", codes.join(", ")));
        }
        if let Some(date) = date {
            let label = self.tr("Sent", "送信日時");
            line.push_str(&format!("\n{label}: {}", self.safe(date, MAX_FIELD_CHARS)));
        }
        Entry {
            category: 0,
            severity: Severity::Alert,
            line,
            excerpt: excerpt
                .map(|body| self.safe(body, MAX_EXCERPT))
                .filter(|body| !body.is_empty()),
        }
    }

    fn customer_review(
        &self,
        rating: u8,
        previous: Option<u8>,
        territory: &Option<String>,
        text: &str,
    ) -> Entry {
        let level = review_severity(rating);
        let title = match previous {
            None => self.tr("New review", "新規レビュー"),
            Some(_) => self.tr("Edited review", "編集されたレビュー"),
        };
        let score = match previous {
            Some(previous) if previous != rating => {
                format!("★{previous} → ★{rating} ({})", stars(rating))
            }
            _ => format!("{} ({rating}/5)", stars(rating)),
        };
        let mut line = format!("{} {} · {score}", marker(level), self.bold(title));
        if let Some(territory) = territory {
            line.push_str(&format!(" · {}", self.safe(territory, MAX_FIELD_CHARS)));
        }
        Entry {
            category: 7,
            severity: level,
            line,
            excerpt: Some(self.safe(text, MAX_EXCERPT)).filter(|text| !text.is_empty()),
        }
    }

    fn sign_in(&self, reason: Option<&str>) -> Entry {
        let title = self.bold(self.tr("Apple sign-in required", "Apple への再ログインが必要"));
        let detail = self.tr(
            "App Review monitoring needs you to sign in again on the asc-mcp server.",
            "App Review の監視を続けるには asc-mcp サーバーで再ログインしてください。",
        );
        let mut line = format!("{} {title}\n{detail}", marker(Severity::Alert));
        if let Some(reason) = reason {
            let label = self.tr("Reason", "理由");
            line.push_str(&format!(
                "\n{label}: {}",
                self.safe(reason, MAX_FIELD_CHARS)
            ));
        }
        Entry {
            category: 1,
            severity: Severity::Alert,
            line,
            excerpt: None,
        }
    }
}

/// Joins entries under category headings without exceeding `budget` characters.
/// The most urgent categories and lines come first, so they survive truncation.
fn grouped(style: &Style, mut entries: Vec<Entry>, budget: usize) -> String {
    let mut best = [Severity::Routine; HEADINGS.len()];
    for entry in &entries {
        best[entry.category] = best[entry.category].min(entry.severity);
    }
    entries.sort_by_key(|e| (best[e.category], e.category, e.severity));

    let budget = budget.saturating_sub(OMITTED_NOTE_RESERVE);
    let (mut body, mut used, mut omitted, mut last) = (String::new(), 0, 0, None);
    for entry in entries {
        let mut block = String::new();
        if last != Some(entry.category) {
            let (en, ja) = HEADINGS[entry.category];
            block = format!("\n\n{}", style.bold(style.tr(en, ja)));
        }
        block = format!("{block}\n{}", entry.line);
        let quoted = entry.excerpt.map(|text| format!("{block}\n> {text}"));
        let fits = |text: &String| used + text.chars().count() <= budget;
        match quoted.filter(fits).or_else(|| Some(block).filter(fits)) {
            Some(block) => {
                used += block.chars().count();
                body.push_str(&block);
                last = Some(entry.category);
            }
            None => omitted += 1,
        }
    }
    if omitted > 0 {
        body.push_str(&match style.locale {
            Locale::En => format!("\n\n…and {omitted} more changes"),
            Locale::Ja => format!("\n\nほか {omitted} 件の変更があります"),
        });
    }
    body
}

/// Renders a grouped `OutboxItem` into a Slack or Discord JSON payload.
pub fn render_payload(item: &OutboxItem, locale: Locale, include_message_body: bool) -> Value {
    let style = Style {
        kind: item.dest_kind,
        locale,
    };
    let entries: Vec<Entry> = item
        .events
        .iter()
        .map(|event| style.entry(event, include_message_body))
        .collect();
    let top = entries
        .iter()
        .map(|e| e.severity)
        .min()
        .unwrap_or(Severity::Routine);

    // Only an all-digit ID may become part of the link.
    let app_id = item
        .app_id
        .as_deref()
        .filter(|id| !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit()));
    let url = match app_id {
        Some(id) => format!("{APPS_URL}/{id}"),
        None => APPS_URL.to_owned(),
    };
    let app = match item.app_name.as_deref().or(item.bundle_id.as_deref()) {
        Some(name) => style.safe(name, MAX_NAME_CHARS),
        None => match app_id {
            Some(id) => format!("App {id}"),
            None => "asc-mcp".to_owned(),
        },
    };
    let headline = match top {
        Severity::Alert => style.tr("Action needed", "対応が必要です"),
        Severity::Good => style.tr("Good news", "進展がありました"),
        Severity::Important => style.tr("Important update", "重要な更新"),
        Severity::Routine => style.tr("Update", "更新"),
    };
    let icon = match top {
        Severity::Routine => "ℹ️",
        other => marker(other),
    };
    let title = format!("{icon} {headline} — {app}");

    let detected = chrono::DateTime::from_timestamp(item.created_at, 0);
    let time = match &detected {
        Some(at) => at.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => style.tr("unknown", "不明").to_owned(),
    };
    let footer = format!(
        "\n\n{}: {time}\n{}",
        style.tr("Detected", "検知日時"),
        style.link(
            &url,
            style.tr("Open in App Store Connect", "App Store Connect で開く")
        ),
    );
    let bundle = match (&item.app_name, &item.bundle_id) {
        (Some(_), Some(id)) => format!("\n{}", style.safe(id, MAX_NAME_CHARS)),
        _ => String::new(),
    };
    let header = match style.kind {
        DestinationKind::Slack => format!("{}{bundle}", style.bold(&title)),
        DestinationKind::Discord => bundle.trim_start().to_owned(),
    };
    let budget = MAX_BODY_CHARS - header.chars().count() - footer.chars().count();
    let body = format!("{header}{}{footer}", grouped(&style, entries, budget));
    let body = body.trim_start();

    match style.kind {
        DestinationKind::Slack => json!({
            "text": body,
            "unfurl_links": false,
            "unfurl_media": false,
        }),
        DestinationKind::Discord => {
            let color = match top {
                Severity::Alert => 0xE5484D,
                Severity::Good => 0x30A46C,
                Severity::Important => 0x0A84FF,
                Severity::Routine => 0x8B8D98,
            };
            let mut embed = json!({
                "title": title,
                "description": body,
                "url": url,
                "color": color,
            });
            if let Some(at) = detected {
                embed["timestamp"] = at.to_rfc3339().into();
            }
            json!({
                "embeds": [embed],
                "allowed_mentions": {"parse": []},
            })
        }
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
