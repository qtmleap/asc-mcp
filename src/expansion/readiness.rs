//! `check_submission_readiness`: a GET-only preflight for App Store submission.
//! Anything that cannot be read or interpreted is `unknown`, never `pass`.
mod commerce;
mod declarations;
mod fetch;
mod metadata;
mod release;
mod report;
mod screenshots;
mod store;
mod submissions;

pub use report::apply_app_privacy;

use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

pub const NAME: &str = "check_submission_readiness";

/// Validated arguments and the identity of the version being checked.
struct Target {
    app_id: String,
    version_id: String,
    supports_ipad: Option<bool>,
    supports_watch: Option<bool>,
    /// `resource_segment` forms, safe to place in a path.
    app_segment: String,
    version_segment: String,
}

pub fn tools() -> Vec<Value> {
    vec![json!({
        "name": NAME,
        "description": "Read-only preflight before submit_app_for_review. Reports pass, fail or unknown for build, export compliance, localizations, text limits, screenshots, review contact and demo account, age rating, categories, content rights, price, availability, privacy policy URL, App Privacy, commerce items and open submissions, each with fixing tools. App Privacy requires a permitted reviewer session and stays unknown without a verified result. Sends only GET requests.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "app_id": {"type": "string", "description": "App Store Connect app ID"},
                "version_id": {"type": "string", "description": "App Store version ID of that app"},
                "supports_ipad": {"type": "boolean", "description": "iOS only. Whether the build runs on iPad; the public API cannot tell. Omitted and no iPad screenshots: unknown."},
                "supports_apple_watch": {"type": "boolean", "description": "iOS only. Whether the build includes a watch app; the public API cannot tell. Omitted and no watch screenshots: unknown."}
            },
            "required": ["app_id", "version_id"],
            "additionalProperties": false
        },
        "annotations": {"title": "Check Submission Readiness", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}
    })]
}

fn parse(args: &Value) -> Result<Target> {
    const KNOWN: [&str; 4] = [
        "app_id",
        "version_id",
        "supports_ipad",
        "supports_apple_watch",
    ];
    let map = args
        .as_object()
        .ok_or_else(|| anyhow!("arguments must be an object"))?;
    if let Some(key) = map.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        bail!("unknown argument: {key}");
    }
    let id = |key: &str| -> Result<(String, String)> {
        let value = map
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty() && v.len() <= 128)
            .ok_or_else(|| anyhow!("{key} must be a non-empty string"))?;
        Ok((value.to_owned(), resource_segment(value)?))
    };
    let flag = |key: &str| -> Result<Option<bool>> {
        map.get(key)
            .filter(|v| !v.is_null())
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| anyhow!("{key} must be a boolean"))
            })
            .transpose()
    };
    let (app_id, app_segment) = id("app_id")?;
    let (version_id, version_segment) = id("version_id")?;
    Ok(Target {
        app_id,
        version_id,
        supports_ipad: flag("supports_ipad")?,
        supports_watch: flag("supports_apple_watch")?,
        app_segment,
        version_segment,
    })
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    if name != NAME {
        return Ok(None);
    }
    let target = parse(args)?;
    // Without the version there is no target to report on, so errors propagate.
    let document = client
        .request(
            "GET",
            &format!("/v1/appStoreVersions/{}", target.version_segment),
            vec![("include".into(), "app,build,appStoreReviewDetail".into())],
            None,
        )
        .await?;
    let version = &document["data"];
    if version["id"].as_str() != Some(&target.version_id) {
        bail!("App Store Connect did not return the requested version");
    }
    let owner = version["relationships"]["app"]["data"]["id"].as_str();
    if owner.is_some_and(|id| id != target.app_id) {
        bail!("version_id does not belong to app_id");
    }
    let platform = version["attributes"]["platform"].as_str();

    let app = fetch::get(client, &format!("/v1/apps/{}", target.app_segment), &[]).await;
    let mut checks = Vec::new();
    checks.push(release::version_state(version, owner.is_some()));
    checks.push(release::copyright(version));
    let (build_check, compliance, build) = release::build(client, &document).await;
    checks.push(build_check);
    checks.push(compliance);

    let texts = metadata::Texts::load(client, &target, platform, &app).await;
    checks.push(texts.localizations());
    checks.push(texts.text_limits(&document));
    checks.push(screenshots::check(client, &target, platform, &texts).await);
    checks.push(declarations::review_details(&document));
    let (age, categories) = declarations::app_info(client, &texts).await;
    checks.push(age);
    checks.push(categories);
    checks.push(declarations::content_rights(&app));
    checks.push(store::price(client, &target).await);
    checks.push(store::availability(client, &target).await);
    checks.push(texts.privacy_policy(platform));
    checks.push(report::app_privacy());
    let (open, commerce) = commerce::check(client, &target, platform).await;
    checks.push(commerce);
    checks.push(open);

    let app_data = app.data();
    let identity = json!({
        "app": {
            "id": target.app_id,
            "name": app_data.map(|a| a["attributes"]["name"].clone()),
            "bundle_id": app_data.map(|a| a["attributes"]["bundleId"].clone()),
        },
        "version": {
            "id": target.version_id,
            "version_string": version["attributes"]["versionString"],
            "platform": platform,
            "state": release::state_of(version),
        },
        "build": build,
    });
    Ok(Some(report::assemble(identity, checks)))
}
