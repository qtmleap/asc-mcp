//! Official-API context of one review submission: its items, their review states, the
//! linked App Store versions and each version's build. GET only; no cookies involved.
use super::workflow::valid_id;
use crate::{api_error::public_error, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MAX_PAGES: usize = 5;
const MAX_VERSIONS: usize = 5;
/// Documented `include` values. `appStoreVersionExperimentV2` is left out because Apple has
/// been reported to refuse it although its specification lists it.
const INCLUDE: &str = "appStoreVersion,appCustomProductPageVersion,appStoreVersionExperiment,appEvent,backgroundAssetVersion,gameCenterAchievementVersion,gameCenterActivityVersion,gameCenterChallengeVersion,gameCenterLeaderboardSetVersion,gameCenterLeaderboardVersion,inAppPurchaseVersion,subscriptionVersion,subscriptionGroupVersion";

fn pair(key: &str, value: &str) -> (String, String) {
    (key.into(), value.into())
}

/// Read a submission of `app_id`. A submission of another app is refused before its items
/// are read.
pub async fn submission_context(
    client: &ApiClient,
    app_id: &str,
    submission_id: &str,
) -> Result<Value> {
    if !super::monitor::valid_app(app_id) || !valid_id(submission_id) {
        bail!("invalid app_id or review_submission_id");
    }
    let path = format!("/v1/reviewSubmissions/{}", resource_segment(submission_id)?);
    let submission = client
        .request(
            "GET",
            &path,
            vec![pair("include", "app,appStoreVersionForReview")],
            None,
        )
        .await?;
    let data = &submission["data"];
    if data["type"] != "reviewSubmissions"
        || data["id"] != submission_id
        || data.pointer("/relationships/app/data/id") != Some(&json!(app_id))
    {
        bail!(
            "review submission does not belong to the requested app, or Apple did not confirm it"
        );
    }
    let mut reasons = Vec::new();
    let (items, included, more) = items(client, &format!("{path}/items")).await?;
    if more {
        reasons.push(format!(
            "items_truncated: only the first {MAX_PAGES} pages were read"
        ));
    }
    let mut versions = BTreeSet::new();
    if let Some(id) = data
        .pointer("/relationships/appStoreVersionForReview/data/id")
        .and_then(Value::as_str)
    {
        versions.insert(id.to_owned());
    }
    let mut out = Vec::new();
    for item in &items {
        let id = item["id"]
            .as_str()
            .context("unexpected review item shape")?;
        let target = item["relationships"].as_object().and_then(|relations| {
            relations.values().find_map(|r| {
                let data = r.get("data").filter(|d| d["id"].is_string())?;
                Some(json!({"type":data["type"],"id":data["id"]}))
            })
        });
        match &target {
            Some(t) if t["type"] == "appStoreVersions" => {
                versions.extend(t["id"].as_str().map(str::to_owned));
            }
            Some(_) => {}
            None => reasons.push(format!(
                "unknown_item_target: Apple did not say what item {id} contains"
            )),
        }
        let version_string = target.as_ref().and_then(|t| {
            included
                .iter()
                .find(|i| i["type"] == t["type"] && i["id"] == t["id"])
                .map(|i| i["attributes"]["versionString"].clone())
        });
        out.push(json!({"id":id,"state":item["attributes"]["state"],"target":target,"version_string":version_string}));
    }
    if versions.len() > MAX_VERSIONS {
        reasons.push(format!(
            "builds_truncated: only {MAX_VERSIONS} versions were checked"
        ));
    }
    let mut builds = Vec::new();
    for version in versions.iter().take(MAX_VERSIONS) {
        match build(client, version).await {
            Ok(build) => builds.push(
                json!({"version_id":version,"status":if build.is_null() {"no_build"} else {"read"},"build":build}),
            ),
            Err(e) => {
                reasons.push(format!("build_unavailable: version {version}"));
                builds.push(json!({"version_id":version,"status":"unavailable","build":null,"error":public_error(&e).0}));
            }
        }
    }
    let attributes = &data["attributes"];
    Ok(json!({"app_id":app_id,"review_submission_id":submission_id,
        "state":attributes["state"],"platform":attributes["platform"],"submitted_date":attributes["submittedDate"],
        "items":out,"builds":builds,"complete":reasons.is_empty(),"incomplete_reasons":reasons,
        "notes":["States are Apple's raw values.","A COMPLETE submission is not approval; read each item's state."]}))
}

async fn items(client: &ApiClient, path: &str) -> Result<(Vec<Value>, Vec<Value>, bool)> {
    let (mut data, mut included) = (Vec::new(), Vec::new());
    let mut next: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let page = match &next {
            None => {
                let query = vec![pair("limit", "200"), pair("include", INCLUDE)];
                client.request("GET", path, query, None).await?
            }
            Some(url) => client.request("GET", url, vec![], None).await?,
        };
        data.extend(
            page["data"]
                .as_array()
                .context("unexpected review items response")?
                .iter()
                .cloned(),
        );
        included.extend(page["included"].as_array().into_iter().flatten().cloned());
        next = next_page(&page, path)?;
        if next.is_none() {
            return Ok((data, included, false));
        }
    }
    Ok((data, included, true))
}

/// Apple's next link, only for the same resource. The client also checks its origin.
pub(crate) fn next_page(page: &Value, path: &str) -> Result<Option<String>> {
    let Some(next) = page
        .pointer("/links/next")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    else {
        return Ok(None);
    };
    if !url::Url::parse(next).is_ok_and(|u| u.path() == path) {
        bail!("pagination link targets a different resource");
    }
    Ok(Some(next.to_owned()))
}

async fn build(client: &ApiClient, version: &str) -> Result<Value> {
    let path = format!("/v1/appStoreVersions/{}/build", resource_segment(version)?);
    let fields = "version,uploadedDate,expired,processingState,usesNonExemptEncryption";
    let response = client
        .request("GET", &path, vec![pair("fields[builds]", fields)], None)
        .await?;
    match response.get("data") {
        Some(Value::Null) => Ok(Value::Null),
        Some(b) if b["type"] == "builds" && b["id"].is_string() => {
            let a = &b["attributes"];
            Ok(
                json!({"id":b["id"],"build_number":a["version"],"uploaded_date":a["uploadedDate"],"expired":a["expired"],
                "processing_state":a["processingState"],"uses_non_exempt_encryption":a["usesNonExemptEncryption"]}),
            )
        }
        _ => bail!("unexpected build response"),
    }
}
