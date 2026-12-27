//! Localized text: completeness, length limits and privacy policy.
use super::{
    Target,
    fetch::{self, Fetch},
    report::Check,
};
use crate::client::ApiClient;
use serde_json::Value;

const TEXT_FIX: &[&str] = &[
    "update_version_localization",
    "create_version_localization",
    "update_app_info_localization",
    "create_app_info_localization",
];
/// Apple's documented character limits (not part of the OpenAPI schema).
const VERSION_LIMITS: [(&str, usize); 4] = [
    ("description", 4000),
    ("keywords", 100),
    ("promotionalText", 170),
    ("whatsNew", 4000),
];
const INFO_LIMITS: [(&str, usize); 2] = [("name", 30), ("subtitle", 30)];
const NOTES_LIMIT: usize = 4000;

pub struct Texts {
    pub primary_locale: Option<String>,
    pub versions: Result<Vec<Value>, String>,
    pub app_info: Result<Value, String>,
    info: Result<Vec<Value>, String>,
    /// `Ok(true)` when an earlier version was released, so `whatsNew` is required.
    is_update: Result<bool, String>,
}

fn locale(item: &Value) -> &str {
    item["attributes"]["locale"].as_str().unwrap_or("?")
}

/// Characters in an attribute, untrimmed because Apple counts them all.
fn length(resource: &Value, key: &str) -> Result<usize, String> {
    fetch::text(resource, key)?;
    Ok(resource["attributes"][key]
        .as_str()
        .map_or(0, |v| v.chars().count()))
}

/// A localization without a locale was not read, rather than left empty.
fn readable(items: Vec<Value>) -> Result<Vec<Value>, String> {
    if items.iter().all(|i| i["attributes"]["locale"].is_string()) {
        Ok(items)
    } else {
        Err("a localization has no readable attributes".into())
    }
}

/// The app info that goes with the next submission rather than the live one.
async fn editable_app_info(client: &ApiClient, target: &Target) -> Result<Value, String> {
    let path = format!("/v1/apps/{}/appInfos", target.app_segment);
    let mut infos = fetch::list(client, &path, &[("include", "primaryCategory")]).await?;
    if infos.len() > 1 {
        infos.retain(|info| {
            let attributes = &info["attributes"];
            let state = attributes["state"]
                .as_str()
                .or_else(|| attributes["appStoreState"].as_str());
            state.is_some_and(|s| {
                !matches!(
                    s,
                    "READY_FOR_DISTRIBUTION" | "READY_FOR_SALE" | "REPLACED_WITH_NEW_INFO"
                )
            })
        });
    }
    if infos.len() == 1 {
        Ok(infos.remove(0))
    } else {
        Err("could not identify the editable app info".into())
    }
}

async fn released_before(
    client: &ApiClient,
    target: &Target,
    platform: Option<&str>,
) -> Result<bool, String> {
    let platform = platform.ok_or("version platform is not readable")?;
    let path = format!("/v1/apps/{}/appStoreVersions", target.app_segment);
    let versions = fetch::list(client, &path, &[("filter[platform]", platform)]).await?;
    let mut readable = true;
    for version in &versions {
        let id = fetch::id_of(version, "appStoreVersions");
        if id == Some(&target.version_id) {
            continue;
        }
        match (id, super::release::state_of(version)) {
            (
                Some(_),
                Some(
                    "READY_FOR_DISTRIBUTION"
                    | "READY_FOR_SALE"
                    | "REPLACED_WITH_NEW_VERSION"
                    | "REMOVED_FROM_SALE"
                    | "DEVELOPER_REMOVED_FROM_SALE",
                ),
            ) => return Ok(true),
            (Some(_), Some(_)) => {}
            _ => readable = false,
        }
    }
    if readable {
        Ok(false)
    } else {
        Err("an earlier version has no readable state".into())
    }
}

impl Texts {
    pub async fn load(
        client: &ApiClient,
        target: &Target,
        platform: Option<&str>,
        app: &Fetch,
    ) -> Self {
        let primary_locale = app
            .data()
            .and_then(|a| a["attributes"]["primaryLocale"].as_str())
            .map(str::to_owned);
        let path = format!(
            "/v1/appStoreVersions/{}/appStoreVersionLocalizations",
            target.version_segment
        );
        let versions = fetch::list(client, &path, &[]).await.and_then(readable);
        let app_info = editable_app_info(client, target).await;
        let info = match &app_info {
            Ok(value) => {
                match fetch::child("/v1/appInfos", &value["id"], "/appInfoLocalizations") {
                    Ok(path) => fetch::list(client, &path, &[]).await.and_then(readable),
                    Err(reason) => Err(reason),
                }
            }
            Err(reason) => Err(reason.clone()),
        };
        Self {
            primary_locale,
            versions,
            app_info,
            info,
            is_update: released_before(client, target, platform).await,
        }
    }

    pub fn localizations(&self) -> Check {
        let mut check = Check::new("localizations", TEXT_FIX);
        if self.primary_locale.is_none() {
            check.unknown("the app's primary locale is not readable");
        }
        match &self.versions {
            Err(reason) => check.unknown(reason.clone()),
            Ok(items) => self.version_fields(items, &mut check),
        }
        match &self.info {
            Err(reason) => check.unknown(reason.clone()),
            Ok(items) => {
                for item in items {
                    match fetch::text(item, "name") {
                        Ok("") => check.fail(format!("{}: app name is empty", locale(item))),
                        Ok(_) => {}
                        Err(reason) => check.unknown(format!("{}: {reason}", locale(item))),
                    }
                }
                for version in self.versions.iter().flatten() {
                    if !items.iter().any(|i| locale(i) == locale(version)) {
                        check.fail(format!(
                            "{}: no app info localization (name)",
                            locale(version)
                        ));
                    }
                }
            }
        }
        check
    }

    fn version_fields(&self, items: &[Value], check: &mut Check) {
        if items.is_empty() {
            check.fail("the version has no localizations");
        } else if let Some(primary) = &self.primary_locale
            && !items.iter().any(|i| locale(i) == primary)
        {
            check.fail(format!("{primary}: primary locale has no localization"));
        }
        for item in items {
            for key in ["description", "keywords", "supportUrl"] {
                match fetch::text(item, key) {
                    Ok("") => check.fail(format!("{}: {key} is empty", locale(item))),
                    Ok(_) => {}
                    Err(reason) => check.unknown(format!("{}: {reason}", locale(item))),
                }
            }
            match (fetch::text(item, "whatsNew"), &self.is_update) {
                (Err(reason), _) => check.unknown(format!("{}: {reason}", locale(item))),
                (Ok(""), Ok(true)) => check.fail(format!("{}: whatsNew is empty", locale(item))),
                (Ok(""), Err(reason)) => check.unknown(format!(
                    "{}: cannot tell whether whatsNew is required: {reason}",
                    locale(item)
                )),
                (Ok(_), _) => {}
            }
        }
    }

    pub fn text_limits(&self, document: &Value) -> Check {
        let mut check = Check::new(
            "text_limits",
            &[
                "update_version_localization",
                "update_app_info_localization",
                "update_app_store_review_detail",
            ],
        );
        for (source, limits) in [
            (&self.versions, VERSION_LIMITS.as_slice()),
            (&self.info, INFO_LIMITS.as_slice()),
        ] {
            match source {
                Err(reason) => check.unknown(reason.clone()),
                Ok(items) => {
                    for item in items {
                        for (key, max) in limits {
                            match length(item, key) {
                                Err(reason) => check.unknown(format!("{}: {reason}", locale(item))),
                                Ok(length) if length > *max => check.fail(format!(
                                    "{}: {key} has {length} characters (limit {max})",
                                    locale(item)
                                )),
                                Ok(_) => {}
                            }
                        }
                    }
                }
            }
        }
        match fetch::included(document, "appStoreReviewDetail") {
            Err(reason) => check.unknown(reason),
            Ok(None) => {}
            Ok(Some(detail)) if !detail["attributes"].is_object() => {
                check.unknown("review detail attributes are not readable")
            }
            Ok(Some(detail)) => match length(detail, "notes") {
                Err(reason) => check.unknown(format!("review {reason}")),
                Ok(length) if length > NOTES_LIMIT => check.fail(format!(
                    "review notes have {length} characters (limit {NOTES_LIMIT})"
                )),
                Ok(_) => {}
            },
        }
        check
    }

    pub fn privacy_policy(&self, platform: Option<&str>) -> Check {
        let mut check = Check::new(
            "privacy_policy_url",
            &[
                "update_app_info_localization",
                "create_app_info_localization",
            ],
        );
        // tvOS shows the policy text on screen instead of following a link.
        let key = match platform {
            Some("TV_OS") => "privacyPolicyText",
            Some(_) => "privacyPolicyUrl",
            None => {
                check.unknown("version platform is not readable");
                return check;
            }
        };
        let Some(primary) = &self.primary_locale else {
            check.unknown("the app's primary locale is not readable");
            return check;
        };
        match &self.info {
            Err(reason) => check.unknown(reason.clone()),
            Ok(items) => {
                if !items.iter().any(|i| locale(i) == primary) {
                    check.fail(format!("{primary}: no app info localization"));
                }
                for item in items {
                    let value = match fetch::text(item, key) {
                        Ok(value) => value,
                        Err(reason) => {
                            check.unknown(format!("{}: {reason}", locale(item)));
                            continue;
                        }
                    };
                    if value.is_empty() {
                        if locale(item) == primary {
                            check.fail(format!("{primary}: {key} is empty"));
                        }
                    } else if key == "privacyPolicyUrl"
                        && !url::Url::parse(value)
                            .is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
                    {
                        check.fail(format!("{}: {key} is not a web URL", locale(item)));
                    }
                }
            }
        }
        check
    }
}
