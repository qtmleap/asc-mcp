//! Screenshot coverage per required display type and upload state.
use super::{Target, fetch, metadata::Texts, report::Check};
use crate::client::ApiClient;
use serde_json::Value;
use tokio::task::JoinSet;

const FIX: &[&str] = &[
    "list_screenshot_sets",
    "create_screenshot_set",
    "upload_app_screenshot",
    "delete_screenshot",
];
/// Either satisfies the iPhone requirement. `APP_IPHONE_DUO` is optional until
/// April 2027 and does not replace them; its uploads are still checked.
const IPHONE: &[&str] = &["APP_IPHONE_67", "APP_IPHONE_65"];
const IPAD: &[&str] = &["APP_IPAD_PRO_3GEN_129", "APP_IPAD_PRO_129"];

/// Display types with at least one screenshot, after reporting broken uploads.
async fn populated(
    client: &ApiClient,
    localization: &Value,
    check: &mut Check,
) -> Result<Vec<String>, String> {
    let locale = localization["attributes"]["locale"].as_str().unwrap_or("?");
    let path = fetch::child(
        "/v1/appStoreVersionLocalizations",
        &localization["id"],
        "/appScreenshotSets",
    )?;
    // Sets are read concurrently so many locales stay within the call timeout.
    let mut pending = JoinSet::new();
    for (index, set) in fetch::list(client, &path, &[])
        .await?
        .into_iter()
        .enumerate()
    {
        let kind = set["attributes"]["screenshotDisplayType"]
            .as_str()
            .ok_or("screenshot set has no display type")?
            .to_owned();
        let path = fetch::child("/v1/appScreenshotSets", &set["id"], "/appScreenshots")?;
        let client = client.clone();
        pending.spawn(async move { (index, kind, fetch::list(&client, &path, &[]).await) });
    }
    let mut sets = pending.join_all().await;
    sets.sort_by_key(|set| set.0);
    let mut types = Vec::new();
    for (_, kind, shots) in sets {
        let shots = shots?;
        if shots.len() > 10 {
            check.fail(format!("{locale} {kind}: more than 10 screenshots"));
        }
        for shot in &shots {
            match shot["attributes"]["assetDeliveryState"]["state"].as_str() {
                Some("COMPLETE") => {}
                Some("UPLOAD_COMPLETE") => {
                    check.unknown(format!("{locale} {kind}: a screenshot is still processing"))
                }
                Some(state) => check.fail(format!("{locale} {kind}: a screenshot is {state}")),
                None => check.unknown(format!("{locale} {kind}: screenshot state is not readable")),
            }
        }
        if !shots.is_empty() {
            types.push(kind);
        }
    }
    Ok(types)
}

fn require(types: &[String], accepted: &[&str], label: &str, locale: &str, check: &mut Check) {
    if !types.iter().any(|t| accepted.contains(&t.as_str())) {
        check.fail(format!(
            "{locale}: no {label} screenshots ({})",
            accepted.join(" or ")
        ));
    }
}

fn platform_requirements(
    target: &Target,
    platform: &str,
    types: &[String],
    locale: &str,
    check: &mut Check,
) {
    match platform {
        "IOS" => {
            require(types, IPHONE, "iPhone", locale, check);
            match target.supports_ipad {
                Some(true) => require(types, IPAD, "iPad", locale, check),
                Some(false) => {}
                None if types.iter().any(|t| IPAD.contains(&t.as_str())) => {}
                None => check.unknown(format!(
                    "{locale}: no iPad screenshots; pass supports_ipad to say whether they are required"
                )),
            }
            let watch = types.iter().any(|t| t.starts_with("APP_WATCH_"));
            match target.supports_watch {
                Some(true) if !watch => {
                    check.fail(format!("{locale}: no Apple Watch screenshots"))
                }
                None if !watch => check.unknown(format!(
                    "{locale}: no Apple Watch screenshots; pass supports_apple_watch to say whether they are required"
                )),
                _ => {}
            }
        }
        "MAC_OS" => require(types, &["APP_DESKTOP"], "Mac", locale, check),
        "TV_OS" => require(types, &["APP_APPLE_TV"], "Apple TV", locale, check),
        "VISION_OS" => require(
            types,
            &["APP_APPLE_VISION_PRO"],
            "Apple Vision Pro",
            locale,
            check,
        ),
        other => check.unknown(format!("no screenshot rules for platform {other}")),
    }
}

/// Locales without screenshots fall back to the primary locale, so required
/// types are enforced there; every existing upload must still be complete.
pub async fn check(
    client: &ApiClient,
    target: &Target,
    platform: Option<&str>,
    texts: &Texts,
) -> Check {
    let mut check = Check::new("screenshots", FIX);
    let localizations = match &texts.versions {
        Ok(items) => items,
        Err(reason) => {
            check.unknown(reason.clone());
            return check;
        }
    };
    let mut primary_seen = false;
    for localization in localizations {
        let locale = localization["attributes"]["locale"].as_str();
        let primary = locale.is_some() && locale == texts.primary_locale.as_deref();
        primary_seen |= primary;
        match populated(client, localization, &mut check).await {
            Err(reason) => check.unknown(reason),
            Ok(types) if primary => match platform {
                Some(platform) => platform_requirements(
                    target,
                    platform,
                    &types,
                    locale.unwrap_or("?"),
                    &mut check,
                ),
                None => check.unknown("version platform is not readable"),
            },
            Ok(_) => {}
        }
    }
    if !primary_seen {
        check.unknown("the primary locale localization was not found");
    }
    check
}
