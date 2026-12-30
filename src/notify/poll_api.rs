//! Read-only public API poll for webhook notifications.
//!
//! A domain is `Some` only after a complete, well-formed read scoped to one app;
//! anything else stays `None`, so a partial read can never look like a change.
use super::model::{
    ApiAppPoll, ApiPollResult, AppMeta, BuildSnap, CustomerReviewSnap, MAX_APPS, SubmissionSnap,
    VersionSnap,
};
use crate::{api_error::ApiError, client::ApiClient};
use anyhow::{Result, anyhow, bail};
use parse::{
    app_meta, build_snaps, customer_review_snaps, digits, rows, submission_snap, version_snap,
};
use reqwest::Url;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

mod parse;

const MAX_PAGES: usize = 20;
const MAX_COLLECTION_BYTES: usize = 8 * 1024 * 1024;
const APP_TIMEOUT: Duration = Duration::from_secs(55);
/// Page size of the build reads and the most IDs one follow-up asks for.
const BUILD_LIMIT: usize = 50;
/// Follow-up reads per app; together they cover every build the state can track.
const MAX_FOLLOW_UPS: usize = 2;
const REVIEW_LIMIT: usize = 50;
const MAX_REVIEW_PAGES: usize = 2;
/// The most customer reviews one poll reads per app, newest first.
pub(super) const REVIEW_WINDOW_SIZE: usize = REVIEW_LIMIT * MAX_REVIEW_PAGES;
const APPS: &str = "/v1/apps";
const BUILDS: &str = "/v1/builds";
const BUILD_INCLUDE: &str = "preReleaseVersion,buildBetaDetail,betaAppReviewSubmission";

/// Polls the configured apps, or every visible app when none are configured.
/// Never fails as a whole: apps and domains that could not be read are left out.
/// Customer reviews are requested only when `poll_customer_reviews` is set.
pub async fn poll_public_api(
    client: &ApiClient,
    configured_app_ids: &[String],
    tracked_unresolved_builds: &BTreeMap<String, Vec<String>>,
    poll_customer_reviews: bool,
) -> ApiPollResult {
    poll_within(
        client,
        configured_app_ids,
        tracked_unresolved_builds,
        poll_customer_reviews,
        APP_TIMEOUT,
    )
    .await
}

async fn poll_within(
    client: &ApiClient,
    configured: &[String],
    tracked: &BTreeMap<String, Vec<String>>,
    poll_customer_reviews: bool,
    limit: Duration,
) -> ApiPollResult {
    let mut result = ApiPollResult::default();
    // `None` metadata still has to be read, under that app's own deadline.
    let targets: Vec<(String, Option<AppMeta>)> = if configured.is_empty() {
        match within(Instant::now() + limit, list_apps(client)).await {
            Ok(apps) => apps
                .into_iter()
                .map(|app| (app.id.clone(), Some(app)))
                .collect(),
            Err(error) => {
                report("the app list", &error);
                return result;
            }
        }
    } else {
        configured.iter().map(|id| (id.clone(), None)).collect()
    };
    for (id, listed) in targets.into_iter().take(MAX_APPS) {
        let deadline = Instant::now() + limit;
        let app = match listed {
            Some(app) => app,
            None => match within(deadline, fetch_app(client, &id)).await {
                Ok(app) => app,
                Err(error) => {
                    report(&format!("app {id}"), &error);
                    if halts(&error) {
                        break;
                    }
                    continue;
                }
            },
        };
        let unresolved = tracked.get(&id).map(Vec::as_slice).unwrap_or_default();
        let (versions, submissions, builds, reviews) = tokio::join!(
            within(deadline, fetch_versions(client, &id)),
            within(deadline, fetch_submissions(client, &id)),
            within(deadline, fetch_builds(client, &id, unresolved)),
            async {
                if !poll_customer_reviews {
                    return None;
                }
                Some(within(deadline, fetch_customer_reviews(client, &id)).await)
            },
        );
        let mut halt = false;
        let (customer_reviews, saturated) = reviews
            .and_then(|reviews| settle(&id, "customer reviews", reviews, &mut halt))
            .unzip();
        let poll = ApiAppPoll {
            versions: settle(&id, "versions", versions, &mut halt),
            submissions: settle(&id, "submissions", submissions, &mut halt),
            builds: settle(&id, "builds", builds, &mut halt),
            customer_reviews,
            customer_reviews_saturated: saturated.unwrap_or_default(),
        };
        result.apps.push(app);
        result.per_app.insert(id, poll);
        if halt {
            break;
        }
    }
    result
}

async fn within<T>(deadline: Instant, read: impl Future<Output = Result<T>>) -> Result<T> {
    match timeout_at(deadline, read).await {
        Ok(result) => result,
        Err(_) => bail!("App Store Connect did not respond in time"),
    }
}

fn settle<T>(app_id: &str, domain: &str, read: Result<T>, halt: &mut bool) -> Option<T> {
    match read {
        Ok(value) => Some(value),
        Err(error) => {
            report(&format!("{domain} of app {app_id}"), &error);
            *halt |= halts(&error);
            None
        }
    }
}

/// `error` is a sanitized `ApiError` or fixed text, never a response body.
fn report(what: &str, error: &anyhow::Error) {
    eprintln!("asc-mcp notify: could not read {what}: {error}");
}

/// A rejected key or a rate limit applies to every app, so asking on is useless.
fn halts(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|api| matches!(api.status, 401 | 429))
}

/// One GET, counted against the byte budget of its collection.
async fn read(
    client: &ApiClient,
    path: &str,
    query: &[(&str, &str)],
    bytes: &mut usize,
) -> Result<Value> {
    let query = query
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    let response = client.raw_request("GET", path, query, None).await?;
    *bytes = bytes.saturating_add(response.body.len());
    if *bytes > MAX_COLLECTION_BYTES {
        bail!("the collection exceeds the size limit");
    }
    serde_json::from_slice(&response.body).map_err(|_| anyhow!("API response is not JSON"))
}

/// The next page of the same collection. An unusable link is an error, not the end.
fn next_page(page: &Value, path: &str) -> Result<Option<String>> {
    let next = match &page["links"] {
        Value::Null => return Ok(None),
        Value::Object(links) => links.get("next").unwrap_or(&Value::Null),
        _ => bail!("API response has unreadable links"),
    };
    let next = match next {
        Value::Null => return Ok(None),
        Value::String(next) => next,
        _ => bail!("API response has an unreadable next link"),
    };
    // The client checks the origin; here the link must not leave this app.
    let same_path = Url::parse("https://relative.invalid")
        .and_then(|base| base.join(next))
        .is_ok_and(|url| url.path() == path);
    if !same_path {
        bail!("the next link leaves the requested collection");
    }
    Ok(Some(next.clone()))
}

/// Every row of a collection, or an error when any part of it is unreadable.
async fn collect(client: &ApiClient, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>> {
    let (mut items, mut bytes) = (Vec::new(), 0);
    let (mut target, mut query) = (path.to_owned(), query);
    for _ in 0..MAX_PAGES {
        let page = read(client, &target, query, &mut bytes).await?;
        items.extend_from_slice(rows(&page)?);
        match next_page(&page, path)? {
            Some(next) => target = next,
            None => return Ok(items),
        }
        // The next link already carries the query.
        query = &[];
    }
    bail!("the collection has more pages than one poll reads")
}

async fn list_apps(client: &ApiClient) -> Result<Vec<AppMeta>> {
    let mut apps = collect(client, APPS, &[("limit", "200")])
        .await?
        .iter()
        .map(app_meta)
        .collect::<Result<Vec<_>>>()?;
    // A stable order keeps the same apps under the cap on every poll.
    apps.sort_by(|a, b| (a.id.len(), &a.id).cmp(&(b.id.len(), &b.id)));
    apps.dedup_by(|a, b| a.id == b.id);
    Ok(apps)
}

async fn fetch_app(client: &ApiClient, id: &str) -> Result<AppMeta> {
    if !digits(id) {
        bail!("the app ID is not numeric");
    }
    let document = read(client, &format!("{APPS}/{id}"), &[], &mut 0).await?;
    let app = app_meta(&document["data"])?;
    if app.id != id {
        bail!("API response is about another app");
    }
    Ok(app)
}

async fn fetch_versions(client: &ApiClient, app_id: &str) -> Result<Vec<VersionSnap>> {
    let path = format!("{APPS}/{app_id}/appStoreVersions");
    let rows = collect(client, &path, &[("limit", "200")]).await?;
    rows.iter().map(|row| version_snap(row, app_id)).collect()
}

async fn fetch_submissions(client: &ApiClient, app_id: &str) -> Result<Vec<SubmissionSnap>> {
    let path = format!("{APPS}/{app_id}/reviewSubmissions");
    let query = [("include", "appStoreVersionForReview"), ("limit", "200")];
    let rows = collect(client, &path, &query).await?;
    rows.iter()
        .map(|row| submission_snap(row, app_id))
        .collect()
}

/// The newest builds plus the tracked unresolved ones that are no longer among them.
/// A tracked build Apple does not return any more is left out.
async fn fetch_builds(
    client: &ApiClient,
    app_id: &str,
    unresolved: &[String],
) -> Result<Vec<BuildSnap>> {
    let limit = BUILD_LIMIT.to_string();
    let mut bytes = 0;
    let query = [
        ("filter[app]", app_id),
        ("sort", "-uploadedDate"),
        ("include", BUILD_INCLUDE),
        ("limit", limit.as_str()),
    ];
    let page = read(client, BUILDS, &query, &mut bytes).await?;
    let mut builds = build_snaps(&page, app_id)?;
    let mut seen: HashSet<&str> = HashSet::new();
    let missing: Vec<&str> = unresolved
        .iter()
        .map(String::as_str)
        .filter(|id| builds.iter().all(|build| build.id != *id) && seen.insert(*id))
        .collect();
    if missing.len() > BUILD_LIMIT * MAX_FOLLOW_UPS {
        bail!("too many unresolved builds to follow up");
    }
    for ids in missing.chunks(BUILD_LIMIT) {
        let csv = ids.join(",");
        let query = [
            ("filter[id]", csv.as_str()),
            ("include", BUILD_INCLUDE),
            ("limit", limit.as_str()),
        ];
        let page = read(client, BUILDS, &query, &mut bytes).await?;
        let found = build_snaps(&page, app_id)?;
        // These IDs came from this app's own builds, so nothing else may appear.
        if found.iter().any(|build| !ids.contains(&build.id.as_str())) {
            bail!("the build follow-up returned a build that was not requested");
        }
        if next_page(&page, BUILDS)?.is_some() {
            bail!("the build follow-up is incomplete");
        }
        builds.extend(found);
    }
    Ok(builds)
}

/// The most recent reviews, at most `REVIEW_WINDOW_SIZE`, and whether they filled
/// that window, so that older ones may exist. Older pages stay unread by design,
/// but a failure within the window drops the whole read.
async fn fetch_customer_reviews(
    client: &ApiClient,
    app_id: &str,
) -> Result<(Vec<CustomerReviewSnap>, bool)> {
    let path = format!("{APPS}/{app_id}/customerReviews");
    let limit = REVIEW_LIMIT.to_string();
    let first = [("sort", "-createdDate"), ("limit", limit.as_str())];
    let (mut reviews, mut row_count, mut bytes) = (Vec::new(), 0, 0);
    let (mut target, mut query) = (path.clone(), first.as_slice());
    let mut saturated = false;
    for _ in 0..MAX_REVIEW_PAGES {
        let page = read(client, &target, query, &mut bytes).await?;
        // Skipped rows count too: they take up room in the window.
        row_count += rows(&page)?.len();
        reviews.extend(customer_review_snaps(&page, app_id)?);
        let next = next_page(&page, &path)?;
        let full = row_count >= REVIEW_WINDOW_SIZE;
        saturated = full || next.is_some();
        match next {
            Some(next) if !full => target = next,
            _ => break,
        }
        // The next link already carries the query.
        query = &[];
    }
    // Apple may ignore the requested page size.
    reviews.truncate(REVIEW_WINDOW_SIZE);
    Ok((reviews, saturated))
}

#[cfg(test)]
#[path = "poll_api_tests.rs"]
mod tests;
