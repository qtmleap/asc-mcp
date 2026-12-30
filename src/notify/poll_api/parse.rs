//! Strict projection of API resources. Unreadable data is an error, so the
//! caller drops the whole domain instead of reporting a wrong state.
use crate::notify::model::{AppMeta, BuildSnap, CustomerReviewSnap, SubmissionSnap, VersionSnap};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

pub(super) fn rows(page: &Value) -> Result<&[Value]> {
    page["data"]
        .as_array()
        .map(Vec::as_slice)
        .context("API response has no data list")
}

pub(super) fn version_snap(row: &Value, app_id: &str) -> Result<VersionSnap> {
    let id = resource_id(row, "appStoreVersions")?;
    in_app(row, app_id)?;
    let state = match text(row, "appVersionState")? {
        Some(state) => state,
        None => required(row, "appStoreState")?,
    };
    Ok(VersionSnap {
        id,
        platform: text(row, "platform")?,
        version_string: text(row, "versionString")?,
        state,
    })
}

pub(super) fn submission_snap(row: &Value, app_id: &str) -> Result<SubmissionSnap> {
    let id = resource_id(row, "reviewSubmissions")?;
    in_app(row, app_id)?;
    let version_id = link(row, "appStoreVersionForReview")
        .map(|version| resource_id(version, "appStoreVersions"))
        .transpose()?;
    Ok(SubmissionSnap {
        id,
        platform: text(row, "platform")?,
        state: required(row, "state")?,
        version_id,
    })
}

pub(super) fn build_snaps(page: &Value, app_id: &str) -> Result<Vec<BuildSnap>> {
    rows(page)?
        .iter()
        .map(|row| {
            let id = resource_id(row, "builds")?;
            if id.contains(',') {
                bail!("API response has an unusable build ID");
            }
            in_app(row, app_id)?;
            let release = included(page, row, "preReleaseVersion", "preReleaseVersions")?;
            let detail = included(page, row, "buildBetaDetail", "buildBetaDetails")?;
            let review = included(
                page,
                row,
                "betaAppReviewSubmission",
                "betaAppReviewSubmissions",
            )?;
            let expired = match &row["attributes"]["expired"] {
                Value::Null => false,
                Value::Bool(expired) => *expired,
                _ => bail!("expired is not readable"),
            };
            Ok(BuildSnap {
                id,
                version: required(row, "version")?,
                marketing_version: text(release, "version")?,
                platform: text(release, "platform")?,
                uploaded_date: text(row, "uploadedDate")?.map(|d| utc(&d)).transpose()?,
                processing_state: required(row, "processingState")?,
                expired,
                internal_build_state: text(detail, "internalBuildState")?,
                external_build_state: text(detail, "externalBuildState")?,
                beta_review_state: text(review, "betaReviewState")?,
            })
        })
        .collect()
}

/// Unlike the other domains, one malformed review is skipped, so that it cannot silence all
/// others. A page about another app or without any valid review is still an error.
pub(super) fn customer_review_snaps(page: &Value, app_id: &str) -> Result<Vec<CustomerReviewSnap>> {
    let rows = rows(page)?;
    let mut reviews = Vec::with_capacity(rows.len());
    for row in rows {
        in_app(row, app_id)?;
        match customer_review_snap(row) {
            Ok(review) => reviews.push(review),
            // Fixed text: a review is untrusted and must not reach the log.
            Err(_) => {
                eprintln!("asc-mcp notify: skipped malformed customer review for app {app_id}");
            }
        }
    }
    if reviews.is_empty() && !rows.is_empty() {
        bail!("API response contains no valid customerReviews resources");
    }
    Ok(reviews)
}

fn customer_review_snap(row: &Value) -> Result<CustomerReviewSnap> {
    Ok(CustomerReviewSnap {
        id: resource_id(row, "customerReviews")?,
        rating: row["attributes"]["rating"]
            .as_u64()
            .and_then(|rating| u8::try_from(rating).ok())
            .filter(|rating| (1..=5).contains(rating))
            .context("rating is not readable")?,
        title: text(row, "title")?,
        body: text(row, "body")?,
        territory: text(row, "territory")?,
        created_date: text(row, "createdDate")?.map(|d| utc(&d)).transpose()?,
    })
}

/// Apple's offsets vary; one offset makes the dates comparable as text.
fn utc(date: &str) -> Result<String> {
    let date = DateTime::parse_from_rfc3339(date).context("a date is not readable")?;
    Ok(date
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

pub(super) fn app_meta(app: &Value) -> Result<AppMeta> {
    let id = resource_id(app, "apps")?;
    if !digits(&id) {
        bail!("API response has a non-numeric app ID");
    }
    Ok(AppMeta {
        id,
        name: text(app, "name")?,
        bundle_id: text(app, "bundleId")?,
    })
}

pub(super) fn digits(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

fn resource_id(resource: &Value, kind: &str) -> Result<String> {
    resource["id"]
        .as_str()
        .filter(|id| !id.is_empty() && resource["type"] == kind)
        .map(str::to_owned)
        .with_context(|| format!("API response lacks a valid {kind} resource"))
}

/// The to-one link of a relationship, when Apple names one.
fn link<'a>(resource: &'a Value, relationship: &str) -> Option<&'a Value> {
    Some(&resource["relationships"][relationship]["data"]).filter(|data| !data.is_null())
}

/// Fails when a resource says that it belongs to a different app.
fn in_app(resource: &Value, app_id: &str) -> Result<()> {
    if let Some(app) = link(resource, "app")
        && resource_id(app, "apps")? != app_id
    {
        bail!("API response contains another app's data");
    }
    Ok(())
}

/// The linked resource; `Null` when there is no link. A link without its
/// requested resource means the response is incomplete.
fn included<'a>(
    page: &'a Value,
    resource: &'a Value,
    relationship: &str,
    kind: &str,
) -> Result<&'a Value> {
    let Some(target) = link(resource, relationship) else {
        return Ok(&Value::Null);
    };
    let id = resource_id(target, kind)?;
    page["included"]
        .as_array()
        .and_then(|all| all.iter().find(|r| r["type"] == kind && r["id"] == id))
        .with_context(|| format!("API response does not include the {relationship} resource"))
}

/// A text attribute; blank and absent are both `None`.
fn text(resource: &Value, key: &str) -> Result<Option<String>> {
    match &resource["attributes"][key] {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.trim().to_owned()).filter(|v| !v.is_empty())),
        _ => bail!("{key} is not readable"),
    }
}

fn required(resource: &Value, key: &str) -> Result<String> {
    text(resource, key)?.with_context(|| format!("API response lacks {key}"))
}
