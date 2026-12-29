//! Copies live customer reviews into the local history. Every read of Apple
//! shares one deadline, each app is committed in its own transaction, and
//! nothing is ever written to Apple.
use crate::{
    api_error::{ApiError, public_error},
    api_tools::resource_segment,
    client::ApiClient,
    review_store::{
        AppSyncCommit, CommitOutcome, IncomingReview, MAX_LATE_RESPONSE_REFRESHES, ResponseUpdate,
        ReviewHistoryStore, SyncLease, SyncStateRow, normalize_timestamp,
    },
};
use anyhow::{Context, Error, Result, anyhow, bail};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{Duration, Instant, timeout_at},
};
use url::Url;

/// Apps one call syncs; the rest are named in `not_synced_app_ids`.
const MAX_SYNC_APPS: usize = 100;
const MAX_APP_LIST_PAGES: usize = 10;
const CONCURRENCY: usize = 4;
/// Safely under the dispatch timeout of a tool call.
const SYNC_BUDGET: Duration = Duration::from_secs(120);
/// Kept back from the budget to commit what was fetched.
const COMMIT_RESERVE: Duration = Duration::from_secs(3);
/// An incremental sync is allowed only this long after a full one.
const FULL_SYNC_DAYS: i64 = 7;
/// How far behind the newest stored review an incremental sync keeps reading.
const OVERLAP_DAYS: i64 = 7;
const MAX_ERROR_CHARS: usize = 500;
const MAX_REVIEW_ID_CHARS: usize = 128;

/// When a sync that starts now must stop reading Apple.
pub(super) fn fetch_deadline() -> Instant {
    Instant::now() + SYNC_BUDGET - COMMIT_RESERVE
}

pub(super) struct Request {
    /// `None` lists every app of the account.
    pub app_ids: Option<Vec<String>>,
    pub full: bool,
    pub max_pages: usize,
    pub fetch_deadline: Instant,
}

pub(super) struct Report {
    pub synced_at: String,
    pub complete: bool,
    pub apps: Vec<Value>,
    pub totals: Value,
    pub errors: Vec<Value>,
    pub not_synced_app_ids: Vec<String>,
    /// Why apps are missing, when they are.
    pub notes: Vec<String>,
}

#[derive(Clone)]
struct App {
    id: String,
    name: Option<String>,
    bundle_id: Option<String>,
}

enum Outcome {
    Synced(Value),
    Failed(String),
    NotSynced,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) async fn run(
    client: &ApiClient,
    store: &ReviewHistoryStore,
    request: Request,
) -> Result<Report> {
    let deadline = request.fetch_deadline;
    let (mut targets, listed_all) = match &request.app_ids {
        Some(ids) => (named_apps(client, ids, deadline).await?, true),
        None => all_apps(client, deadline).await?,
    };
    let ids: Vec<String> = targets.iter().map(|app| app.id.clone()).collect();
    let states = store.get_sync_states(&ids).await?;
    // Never synced first, then the stalest, so partial runs reach every app.
    targets.sort_by_cached_key(|app| {
        let synced = states
            .get(&app.id)
            .and_then(|state| state.last_synced_at.clone());
        (synced, app.id.clone())
    });
    let over_cap = targets.split_off(targets.len().min(MAX_SYNC_APPS));

    let permits = Arc::new(Semaphore::new(CONCURRENCY));
    // The HTTP status that stopped the queue, or 0.
    let stop = Arc::new(AtomicU16::new(0));
    let mut tasks = JoinSet::new();
    let mut finished = Vec::new();
    for (position, app) in targets.into_iter().enumerate() {
        // Taken before spawning, so apps start in queue order.
        let permit = permits.clone().acquire_owned().await?;
        if stop.load(Ordering::SeqCst) != 0 || Instant::now() >= deadline {
            finished.push((position, app.id, Outcome::NotSynced));
            continue;
        }
        let worker = Worker {
            client: client.clone(),
            store: store.clone(),
            stop: stop.clone(),
            full: request.full,
            max_pages: request.max_pages,
            deadline,
        };
        tasks.spawn(async move {
            let _permit = permit;
            let outcome = worker.sync(&app).await;
            (position, app.id, outcome)
        });
    }
    // Dropping the set, as a cancelled call does, aborts the workers.
    while let Some(joined) = tasks.join_next().await {
        finished.push(joined.context("a review sync task failed")?);
    }
    finished.sort_by_key(|(position, _, _)| *position);

    let (mut apps, mut errors, mut not_synced) = (Vec::new(), Vec::new(), Vec::new());
    for (_, app_id, outcome) in finished {
        match outcome {
            Outcome::Synced(report) => apps.push(report),
            Outcome::Failed(error) => errors.push(json!({"app_id":app_id,"error":error})),
            Outcome::NotSynced => not_synced.push(app_id),
        }
    }

    let mut notes = Vec::new();
    match stop.load(Ordering::SeqCst) {
        401 => notes.push(
            "App Store Connect answered HTTP 401, so no further apps were started. Check the API key."
                .to_owned(),
        ),
        429 => notes.push(
            "App Store Connect answered HTTP 429 (rate limit), so no further apps were started. Try again later."
                .to_owned(),
        ),
        _ => {}
    }
    if Instant::now() >= deadline {
        notes.push(
            "The sync time budget ran out. Run the sync again to read the remaining reviews."
                .to_owned(),
        );
    }
    if !over_cap.is_empty() {
        notes.push(format!(
            "One call syncs at most {MAX_SYNC_APPS} apps, stalest first. Run it again for the rest."
        ));
        not_synced.extend(over_cap.into_iter().map(|app| app.id));
    }
    if !listed_all {
        notes.push(
            "The app list was not read to its end; pass app_ids to sync specific apps.".to_owned(),
        );
    }

    let sum = |key: &str| apps.iter().filter_map(|app| app[key].as_u64()).sum::<u64>();
    let totals = json!({
        "apps_synced":apps.len(),
        "apps_failed":errors.len(),
        "new_reviews":sum("new_reviews"),
        "updated_reviews":sum("updated_reviews"),
        "removed_reviews":sum("removed_reviews"),
        "rating_changes":sum("rating_changes"),
        "unanswered_count":sum("unanswered_count"),
    });
    let complete = listed_all
        && errors.is_empty()
        && not_synced.is_empty()
        && apps.iter().all(|app| {
            app["history_complete"] == true
                && app["hit_page_limit"] == false
                && app["hit_deadline"] == false
                && app["late_response_refresh_truncated"] == false
        });
    Ok(Report {
        synced_at: now(),
        complete,
        apps,
        totals,
        errors,
        not_synced_app_ids: not_synced,
        notes,
    })
}

/// A GET that gives up at `deadline`; `None` when it did.
async fn get(
    client: &ApiClient,
    target: &str,
    query: Vec<(String, String)>,
    deadline: Instant,
) -> Result<Option<Value>> {
    if Instant::now() >= deadline {
        return Ok(None);
    }
    match timeout_at(deadline, client.request("GET", target, query, None)).await {
        Ok(result) => result.map(Some),
        Err(_) => Ok(None),
    }
}

fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn unexpected_page() -> Error {
    anyhow!("Apple returned an unexpected next page")
}

/// One listing read page by page. Only a missing or null `links.next` ends it.
/// Any other value is checked before it is followed: same origin and path, only
/// known parameters, the filters of the first page unchanged, one cursor, and no
/// page or cursor seen before.
struct Listing {
    origin: url::Origin,
    path: String,
    required: &'static [(&'static str, &'static str)],
    allowed: &'static [&'static str],
    seen_urls: HashSet<String>,
    seen_cursors: HashSet<String>,
    /// `None` once the last page was read.
    next: Option<(String, Vec<(String, String)>)>,
}

impl Listing {
    fn apps(client: &ApiClient) -> Self {
        Self::new(
            client,
            "/v1/apps".into(),
            pairs(&[("limit", "200"), ("fields[apps]", "name,bundleId")]),
            &[],
            &["cursor", "limit", "fields[apps]"],
        )
    }

    fn reviews(client: &ApiClient, path: String) -> Self {
        Self::new(
            client,
            path,
            pairs(&[
                ("include", "response"),
                ("sort", "-createdDate"),
                ("limit", "200"),
            ]),
            &[("include", "response"), ("sort", "-createdDate")],
            &["cursor", "limit", "include", "sort"],
        )
    }

    fn unanswered(client: &ApiClient, path: String) -> Self {
        Self::new(
            client,
            path,
            pairs(&[
                ("exists[publishedResponse]", "false"),
                ("include", "response"),
                ("sort", "-createdDate"),
                ("limit", "200"),
            ]),
            &[
                ("exists[publishedResponse]", "false"),
                ("include", "response"),
                ("sort", "-createdDate"),
            ],
            &[
                "cursor",
                "limit",
                "include",
                "sort",
                "exists[publishedResponse]",
            ],
        )
    }

    fn new(
        client: &ApiClient,
        path: String,
        first: Vec<(String, String)>,
        required: &'static [(&'static str, &'static str)],
        allowed: &'static [&'static str],
    ) -> Self {
        Self {
            origin: client.origin().origin(),
            next: Some((path.clone(), first)),
            path,
            required,
            allowed,
            seen_urls: HashSet::new(),
            seen_cursors: HashSet::new(),
        }
    }

    fn has_next(&self) -> bool {
        self.next.is_some()
    }

    /// The next page; `None` when the deadline passed before it arrived.
    async fn page(&mut self, client: &ApiClient, deadline: Instant) -> Result<Option<Value>> {
        let Some((target, query)) = self.next.clone() else {
            return Ok(None);
        };
        let Some(page) = get(client, &target, query, deadline).await? else {
            return Ok(None);
        };
        // A broken link taken for the end would let a full scan mark every
        // unread review as removed.
        let next = match page.get("links") {
            None => None,
            Some(links) => links.as_object().ok_or_else(unexpected_page)?.get("next"),
        };
        self.next = match next {
            None | Some(Value::Null) => None,
            Some(Value::String(link)) => {
                self.accept(link)?;
                Some((link.clone(), Vec::new()))
            }
            Some(_) => return Err(unexpected_page()),
        };
        Ok(Some(page))
    }

    fn accept(&mut self, link: &str) -> Result<()> {
        let url = Url::parse(link).map_err(|_| unexpected_page())?;
        if url.origin() != self.origin
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.path() != self.path
        {
            return Err(unexpected_page());
        }
        let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        let values = |name: &str| -> Vec<String> {
            query
                .iter()
                .filter(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .collect()
        };
        let unknown = query
            .iter()
            .any(|(key, _)| self.allowed.iter().all(|known| *known != key.as_str()));
        let cursors = values("cursor");
        let [cursor] = cursors.as_slice() else {
            return Err(unexpected_page());
        };
        if unknown
            || cursor.trim().is_empty()
            || self
                .required
                .iter()
                .any(|(name, value)| values(name) != [*value])
        {
            return Err(unexpected_page());
        }
        let repeated =
            !self.seen_urls.insert(link.to_owned()) || !self.seen_cursors.insert(cursor.clone());
        if repeated {
            bail!("Apple repeated a next page");
        }
        Ok(())
    }
}

fn app_of(resource: &Value) -> Option<App> {
    let id = resource["id"].as_str().filter(|id| {
        (1..=32).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
    })?;
    let text = |name: &str| resource["attributes"][name].as_str().map(str::to_owned);
    Some(App {
        id: id.to_owned(),
        name: text("name"),
        bundle_id: text("bundleId"),
    })
}

/// The requested apps with their names when Apple gives them. A rejected key or
/// a rate limit is an error, so that no review is read after it.
async fn named_apps(client: &ApiClient, ids: &[String], deadline: Instant) -> Result<Vec<App>> {
    let mut found = HashMap::new();
    for chunk in ids.chunks(200) {
        let filter = chunk.join(",");
        let query = pairs(&[
            ("filter[id]", filter.as_str()),
            ("fields[apps]", "name,bundleId"),
            ("limit", "200"),
        ]);
        // Names are a convenience; other failures leave the reviews readable.
        match get(client, "/v1/apps", query, deadline).await {
            Ok(Some(page)) => {
                for app in page["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(app_of)
                {
                    found.insert(app.id.clone(), app);
                }
            }
            Err(error) if matches!(status_of(&error), Some(401 | 429)) => return Err(error),
            Ok(None) | Err(_) => {}
        }
    }
    Ok(ids
        .iter()
        .map(|id| {
            found.remove(id).unwrap_or_else(|| App {
                id: id.clone(),
                name: None,
                bundle_id: None,
            })
        })
        .collect())
}

/// Every app of the account, and whether the listing was read to its end.
async fn all_apps(client: &ApiClient, deadline: Instant) -> Result<(Vec<App>, bool)> {
    let mut listing = Listing::apps(client);
    let (mut apps, mut seen) = (Vec::new(), HashSet::new());
    for _ in 0..MAX_APP_LIST_PAGES {
        let Some(page) = listing.page(client, deadline).await? else {
            break;
        };
        for app in page["data"]
            .as_array()
            .context("unexpected apps response")?
            .iter()
            .filter_map(app_of)
        {
            if seen.insert(app.id.clone()) {
                apps.push(app);
            }
        }
        if !listing.has_next() {
            return Ok((apps, true));
        }
    }
    Ok((apps, false))
}

fn included_responses(document: &Value) -> HashMap<&str, &Value> {
    document["included"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "customerReviewResponses")
        .filter_map(|item| Some((item["id"].as_str()?, &item["attributes"])))
        .collect()
}

fn timestamp(value: &Value) -> Option<String> {
    normalize_timestamp(value.as_str()?).ok()
}

fn parse_review(resource: &Value, responses: &HashMap<&str, &Value>) -> Result<IncomingReview> {
    let id = resource["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("unexpected customer review shape")?;
    // The same bound `acknowledge_customer_reviews` puts on an ID, so every
    // stored review can be acknowledged and fits a trimmed result.
    if id.chars().count() > MAX_REVIEW_ID_CHARS || id.chars().any(char::is_control) {
        bail!("unexpected customer review ID");
    }
    let attributes = &resource["attributes"];
    let rating = attributes["rating"]
        .as_i64()
        .filter(|rating| (1..=5).contains(rating))
        .context("unexpected customer review rating")?;
    let text = |name: &str| attributes[name].as_str().map(str::to_owned);
    let created = timestamp(&attributes["createdDate"]);
    let response = match resource
        .pointer("/relationships/response/data/id")
        .and_then(Value::as_str)
    {
        None => ResponseUpdate::Cleared,
        Some(link) => match responses.get(link) {
            Some(response) => ResponseUpdate::Present {
                id: link.to_owned(),
                body: response["responseBody"].as_str().map(str::to_owned),
                state: response["state"].as_str().map(str::to_owned),
                last_modified: timestamp(&response["lastModifiedDate"]),
            },
            None => ResponseUpdate::LinkOnly {
                id: link.to_owned(),
            },
        },
    };
    Ok(IncomingReview {
        review_id: id.to_owned(),
        rating,
        title: text("title"),
        body: text("body"),
        reviewer_nickname: text("reviewerNickname"),
        territory: text("territory"),
        created_at_is_fallback: created.is_none(),
        created_at: created.unwrap_or_else(now),
        response,
    })
}

fn parse_page(document: &Value) -> Result<Vec<IncomingReview>> {
    let responses = included_responses(document);
    document["data"]
        .as_array()
        .context("unexpected customer reviews response")?
        .iter()
        .map(|resource| parse_review(resource, &responses))
        .collect()
}

/// Keeps one record per review from a list ordered freshest first.
fn merge(reviews: Vec<IncomingReview>) -> Vec<IncomingReview> {
    let mut merged: Vec<IncomingReview> = Vec::with_capacity(reviews.len());
    let mut positions = HashMap::new();
    for review in reviews {
        let Some(&position) = positions.get(&review.review_id) else {
            positions.insert(review.review_id.clone(), merged.len());
            merged.push(review);
            continue;
        };
        // An older read may still carry the details of the same response.
        let details = matches!(
            (&merged[position].response, &review.response),
            (ResponseUpdate::LinkOnly { id }, ResponseUpdate::Present { id: older, .. }) if id == older
        );
        if details {
            merged[position].response = review.response;
        }
    }
    merged
}

fn needs_full(prior: Option<&SyncStateRow>, at: DateTime<Utc>) -> bool {
    let Some(prior) = prior else { return true };
    let recent = prior
        .last_full_sync_at
        .as_deref()
        .and_then(|last| DateTime::parse_from_rfc3339(last).ok())
        .is_some_and(|last| {
            at.signed_duration_since(last.with_timezone(&Utc)) <= TimeDelta::days(FULL_SYNC_DAYS)
        });
    !recent
        || prior.newest_created_at.is_none()
        || (!prior.history_complete && prior.covered_since.is_none())
}

/// Whether a page lies far enough behind the newest stored review to stop
/// there, provided the store already has all of it.
fn behind_overlap(reviews: &[IncomingReview], prior: &SyncStateRow) -> bool {
    if reviews.iter().any(|review| review.created_at_is_fallback) {
        return false;
    }
    let cutoff = prior
        .newest_created_at
        .as_deref()
        .and_then(|newest| DateTime::parse_from_rfc3339(newest).ok())
        .map(|newest| {
            (newest.with_timezone(&Utc) - TimeDelta::days(OVERLAP_DAYS))
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        });
    let oldest = reviews.iter().map(|review| &review.created_at).min();
    let (Some(cutoff), Some(oldest)) = (cutoff, oldest) else {
        return false;
    };
    // Partial history stays contiguous only while inside the covered range.
    let covered = prior.history_complete
        || prior
            .covered_since
            .as_ref()
            .is_some_and(|since| oldest >= since);
    *oldest < cutoff && covered
}

fn status_of(error: &Error) -> Option<u16> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ApiError>())
        .map(|api| api.status)
}

/// Public text of a failure, bounded for storage and output.
fn describe(error: &Error) -> String {
    public_error(error)
        .0
        .chars()
        .take(MAX_ERROR_CHARS)
        .collect()
}

/// The late-response pass of an incremental sync.
#[derive(Default)]
struct CatchUp {
    unanswered: Vec<IncomingReview>,
    refreshed: Vec<IncomingReview>,
    removed: Vec<String>,
    truncated: bool,
    error: Option<String>,
}

struct Worker {
    client: ApiClient,
    store: ReviewHistoryStore,
    stop: Arc<AtomicU16>,
    full: bool,
    max_pages: usize,
    deadline: Instant,
}

impl Worker {
    /// A rejected key or a rate limit stops apps that have not started.
    fn note_status(&self, error: &Error) {
        if let Some(status @ (401 | 429)) = status_of(error) {
            self.stop.store(status, Ordering::SeqCst);
        }
    }

    async fn sync(&self, app: &App) -> Outcome {
        if self.stop.load(Ordering::SeqCst) != 0 || Instant::now() >= self.deadline {
            return Outcome::NotSynced;
        }
        let claim = self
            .store
            .begin_app_sync(&app.id, app.name.clone(), app.bundle_id.clone())
            .await;
        let lease = match claim {
            Ok(lease) => lease,
            Err(error) => return Outcome::Failed(describe(&error)),
        };
        let generation = lease.generation;
        match self.sync_claimed(app, lease).await {
            Ok(outcome) => outcome,
            Err(error) => {
                self.note_status(&error);
                let message = describe(&error);
                // The failure above is the one to report, whatever this says.
                let _ = self
                    .store
                    .record_app_sync_error(
                        &app.id,
                        generation,
                        app.name.clone(),
                        app.bundle_id.clone(),
                        &message,
                    )
                    .await;
                Outcome::Failed(message)
            }
        }
    }

    async fn sync_claimed(&self, app: &App, lease: SyncLease) -> Result<Outcome> {
        let full = self.full || needs_full(lease.prior.as_ref(), Utc::now());
        let path = format!("/v1/apps/{}/customerReviews", resource_segment(&app.id)?);
        let mut listing = Listing::reviews(&self.client, path.clone());
        let mut main = Vec::new();
        let mut pages = 0;
        let (mut natural_end, mut stopped_early) = (false, false);
        let (mut hit_page_limit, mut hit_deadline) = (false, false);
        loop {
            let Some(page) = listing.page(&self.client, self.deadline).await? else {
                hit_deadline = true;
                break;
            };
            pages += 1;
            let reviews = parse_page(&page)?;
            let known = match lease.prior.as_ref() {
                Some(prior) if !full && listing.has_next() && behind_overlap(&reviews, prior) => {
                    self.store.has_unchanged_page(&app.id, &reviews).await?
                }
                _ => false,
            };
            main.extend(reviews);
            if !listing.has_next() {
                natural_end = true;
                break;
            }
            if known {
                stopped_early = true;
                break;
            }
            if pages >= self.max_pages {
                hit_page_limit = true;
                break;
            }
        }
        if pages == 0 {
            return Ok(Outcome::NotSynced);
        }
        let late = if stopped_early {
            self.catch_up(app, path, &main).await?
        } else {
            CatchUp::default()
        };

        // Freshest reads first.
        let mut reviews = late.refreshed;
        reviews.extend(late.unanswered);
        reviews.extend(main);
        let mut reviews = merge(reviews);
        // Taken at commit time, not at the start of the call, so it dates the
        // write. The store orders changes against `as_of` with its own clock.
        let synced_at = now();
        for review in reviews.iter_mut().filter(|r| r.created_at_is_fallback) {
            review.created_at = synced_at.clone();
        }
        let fetched = reviews.len();
        let commit = AppSyncCommit {
            app_id: app.id.clone(),
            claimed_generation: lease.generation,
            app_name: app.name.clone(),
            bundle_id: app.bundle_id.clone(),
            reviews,
            explicitly_removed_ids: late.removed,
            synced_at,
            full_scan_completed: full && natural_end,
            hit_page_limit,
            hit_deadline,
        };
        let stats = match self.store.commit_app_sync(commit).await? {
            CommitOutcome::Committed(stats) => stats,
            CommitOutcome::Superseded => {
                return Ok(Outcome::Failed(
                    "superseded by a newer concurrent sync".into(),
                ));
            }
        };
        let mut report = serde_json::to_value(stats)?;
        report["app_id"] = json!(app.id);
        report["app_name"] = json!(app.name);
        report["bundle_id"] = json!(app.bundle_id);
        report["sync_mode"] = json!(if full { "full" } else { "incremental" });
        report["pages_fetched"] = json!(pages);
        report["reviews_fetched"] = json!(fetched);
        report["hit_page_limit"] = json!(hit_page_limit);
        report["hit_deadline"] = json!(hit_deadline);
        report["late_response_refresh_truncated"] = json!(late.truncated);
        if let Some(error) = late.error {
            report["late_response_error"] = json!(error);
        }
        Ok(Outcome::Synced(report))
    }

    /// Finds responses published since older reviews were read. Apple failures
    /// only mark the pass as cut short, so the main pages are still committed.
    async fn catch_up(&self, app: &App, path: String, main: &[IncomingReview]) -> Result<CatchUp> {
        let mut late = CatchUp::default();
        let mut listing = Listing::unanswered(&self.client, path);
        let mut natural_end = false;
        for _ in 0..self.max_pages {
            let page = listing.page(&self.client, self.deadline).await;
            match page.and_then(|page| page.map(|page| parse_page(&page)).transpose()) {
                Ok(Some(reviews)) => late.unanswered.extend(reviews),
                Ok(None) => break,
                Err(error) => {
                    self.note_status(&error);
                    late.error = Some(describe(&error));
                    break;
                }
            }
            if !listing.has_next() {
                natural_end = true;
                break;
            }
        }
        if !natural_end {
            late.truncated = true;
            return Ok(late);
        }
        let ids = |reviews: &[IncomingReview]| -> HashSet<String> {
            reviews.iter().map(|r| r.review_id.clone()).collect()
        };
        let (candidates, more) = self
            .store
            .find_stale_unanswered_review_ids(
                &app.id,
                &ids(&late.unanswered),
                &ids(main),
                MAX_LATE_RESPONSE_REFRESHES,
            )
            .await?;
        late.truncated = more;
        for id in candidates.into_iter().take(MAX_LATE_RESPONSE_REFRESHES) {
            match self.refresh(&id).await {
                Ok(Some(review)) => late.refreshed.push(review),
                Ok(None) => {
                    late.truncated = true;
                    break;
                }
                Err(error) if status_of(&error) == Some(404) => late.removed.push(id),
                Err(error) => {
                    self.note_status(&error);
                    late.truncated = true;
                    late.error = Some(describe(&error));
                    if matches!(status_of(&error), Some(401 | 429)) {
                        break;
                    }
                }
            }
        }
        Ok(late)
    }

    /// One stored review read again; `None` when the deadline passed.
    async fn refresh(&self, id: &str) -> Result<Option<IncomingReview>> {
        let path = format!("/v1/customerReviews/{}", resource_segment(id)?);
        let query = pairs(&[("include", "response")]);
        let Some(document) = get(&self.client, &path, query, self.deadline).await? else {
            return Ok(None);
        };
        let review = parse_review(&document["data"], &included_responses(&document))?;
        if review.review_id != id {
            bail!("unexpected customer review response");
        }
        Ok(Some(review))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::{Method::GET, MockServer};

    fn state(last_full: &str) -> SyncStateRow {
        SyncStateRow {
            app_id: "1".into(),
            kind: "customer_reviews".into(),
            app_name: None,
            bundle_id: None,
            last_synced_at: Some(last_full.into()),
            last_full_sync_at: Some(last_full.into()),
            newest_created_at: Some("2026-12-20T00:00:00.000Z".into()),
            covered_since: Some("2026-01-01T00:00:00.000Z".into()),
            history_complete: true,
            sync_generation: 1,
            total_synced: 1,
            last_error: None,
        }
    }

    #[test]
    fn a_full_scan_is_due_after_seven_days_or_without_coverage() {
        let at = DateTime::parse_from_rfc3339("2026-12-30T00:00:00.000Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(needs_full(None, at));
        assert!(!needs_full(Some(&state("2026-12-23T00:00:00.000Z")), at));
        assert!(needs_full(Some(&state("2026-12-22T23:59:59.999Z")), at));
        let mut partial = state("2026-12-29T00:00:00.000Z");
        partial.history_complete = false;
        assert!(!needs_full(Some(&partial), at));
        partial.covered_since = None;
        assert!(needs_full(Some(&partial), at));
    }

    #[test]
    fn next_links_must_continue_the_same_listing_without_loops() {
        let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
        let path = "/v1/apps/1/customerReviews";
        let good = |cursor: &str| {
            format!("http://127.0.0.1:1{path}?cursor={cursor}&include=response&sort=-createdDate")
        };
        let mut listing = Listing::reviews(&client, path.into());
        listing.accept(&good("a")).unwrap();
        listing.accept(&good("b")).unwrap();
        assert!(listing.accept(&good("a")).is_err());
        assert!(listing.accept(&format!("{}&limit=2", good("b"))).is_err());
        for bad in [
            good("c").replace("127.0.0.1:1", "127.0.0.1:2"),
            good("c").replace("http://", "http://user@"),
            good("c").replace("apps/1", "apps/2"),
            good("c").replace("include=response", "include=app"),
            good("c").replace("&sort=-createdDate", ""),
            format!("{}&filter%5Brating%5D=1", good("c")),
            format!("{}#part", good("c")),
            "/relative".into(),
            good(""),
            good("%20"),
            good("c").replace("cursor=c&", ""),
            good("c&cursor=d"),
            good("c&cursor=c"),
        ] {
            assert!(listing.accept(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn the_deadline_commits_the_fetched_prefix_as_partial_history() {
        let mock = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let next = format!(
            "{}/v1/apps/1/customerReviews?cursor=p2&include=response&sort=-createdDate",
            mock.base_url()
        );
        mock.mock(|when, then| {
            when.method(GET).path("/v1/apps");
            then.json_body(json!({"data":[{"type":"apps","id":"1"}]}));
        });
        mock.mock(|when, then| {
            when.method(GET)
                .path("/v1/apps/1/customerReviews")
                .query_param_missing("cursor");
            then.json_body(json!({"data":[{"type":"customerReviews","id":"r1",
                "attributes":{"rating":5,"createdDate":"2026-12-01T00:00:00Z"}}],
                "links":{"next":next}}));
        });
        mock.mock(|when, then| {
            when.method(GET)
                .path("/v1/apps/1/customerReviews")
                .query_param("cursor", "p2");
            then.delay(Duration::from_secs(20))
                .json_body(json!({"data":[]}));
        });
        let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
        let store = ReviewHistoryStore::from_path(
            dir.path().join("reviews.sqlite3"),
            client.review_history_fingerprint(),
        );
        let request = |budget| Request {
            app_ids: Some(vec!["1".into()]),
            full: false,
            max_pages: 10,
            fetch_deadline: Instant::now() + budget,
        };

        let report = run(&client, &store, request(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(report.apps[0]["hit_deadline"], true);
        assert_eq!(report.apps[0]["history_complete"], false);
        assert_eq!(report.apps[0]["total_stored"], 1);
        assert!(!report.complete);

        let report = run(&client, &store, request(Duration::ZERO)).await.unwrap();
        assert_eq!(report.not_synced_app_ids, ["1"]);
        assert!(report.apps.is_empty());
        assert!(!report.complete);
    }
}
