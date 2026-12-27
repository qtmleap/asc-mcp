//! Reading an existing Apple analytics report: request, report and instance
//! lookup with bounded pagination. Nothing here creates a report request.
use super::args::{Args, strict_date};
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashSet;
use url::Url;

pub(super) const MAX_PAGES: usize = 10;
pub(super) const MAX_REQUESTS: usize = 200;
pub(super) const MAX_INSTANCES: usize = 2000;

pub(super) const CREATE_HINT: &str = "No usable analytics report data exists yet. This tool never creates report requests; create an ONGOING analytics report request for the app (App Store Connect API POST /v1/analyticsReportRequests) and retry after Apple generates the first reports, usually within a day or two.";

/// Why a report could not be produced. `Api` is propagated as a typed MCP error.
pub(super) enum Stop {
    Pending(String),
    Unavailable(String),
    NoData(String),
    /// The requested report name is not offered; carries the offered reports.
    NotFound(Vec<Value>),
    Denied(ApiError),
    Api(anyhow::Error),
}
impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        match e.chain().find_map(|c| c.downcast_ref::<ApiError>()) {
            Some(api) if api.status == 403 => Stop::Denied(api.clone()),
            _ => Stop::Api(e),
        }
    }
}
pub(super) fn unavailable(msg: &str) -> Stop {
    Stop::Unavailable(msg.into())
}

/// Merge a finished report, or the reason there is none, into `out`.
pub(super) fn finish(mut out: Value, done: Result<Value, Stop>) -> Result<Value> {
    match done {
        Ok(report) => {
            for (k, v) in report.as_object().into_iter().flatten() {
                out[k] = v.clone()
            }
        }
        Err(Stop::Api(e)) => return Err(e),
        Err(Stop::Pending(action)) => {
            out["status"] = json!("pending");
            out["action"] = json!(action);
        }
        Err(Stop::Unavailable(reason)) => {
            out["status"] = json!("unavailable");
            out["reason"] = json!(reason);
        }
        Err(Stop::NoData(message)) => {
            out["status"] = json!("no_data");
            out["message"] = json!(message);
        }
        Err(Stop::NotFound(reports)) => {
            out["status"] = json!("report_not_found");
            out["message"] = json!(
                "Apple does not list a report with this exact name for the request; choose one of available_reports."
            );
            out["available_reports"] = Value::Array(reports);
        }
        Err(Stop::Denied(e)) => {
            out["status"] = json!("permission_denied");
            out["message"] = json!(
                "Apple denied access to analytics reports; the API key's role cannot read them."
            );
            out["error"] = e.to_json();
        }
    }
    Ok(out)
}

pub(super) fn attr<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.pointer("/attributes")?.get(key)?.as_str()
}
pub(super) fn id(item: &Value) -> Result<&str, Stop> {
    match item.get("id").and_then(Value::as_str) {
        Some(s)
            if !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')) =>
        {
            Ok(s)
        }
        _ => Err(unavailable("Apple returned a resource without a usable id")),
    }
}

/// GET a collection and follow `links.next` within page/item/cycle limits.
/// Next links must stay on the same path (the client enforces the origin).
pub(super) async fn collect(
    client: &ApiClient,
    path: &str,
    query: Vec<(String, String)>,
    max_items: usize,
) -> Result<Vec<Value>, Stop> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut response = client.request("GET", path, query, None).await?;
    for page_index in 0..MAX_PAGES {
        let Some(page) = response.get("data").and_then(Value::as_array) else {
            return Err(unavailable("Apple returned a malformed collection"));
        };
        if page.len() > max_items.saturating_sub(items.len()) {
            return Err(unavailable("the collection exceeds the item limit"));
        }
        items.extend(page.iter().cloned());
        let Some(next) = response.pointer("/links/next").and_then(Value::as_str) else {
            return Ok(items);
        };
        if page_index + 1 == MAX_PAGES {
            return Err(unavailable("the collection exceeds the page limit"));
        }
        let valid = Url::parse(next)
            .is_ok_and(|u| u.path() == path && u.fragment().is_none() && u.username().is_empty());
        if !valid || !seen.insert(next.to_owned()) {
            return Err(unavailable(
                "Apple returned an invalid or repeating pagination link",
            ));
        }
        response = client.request("GET", next, Vec::new(), None).await?;
    }
    Err(unavailable("the collection exceeds the page limit"))
}
pub(super) fn q(key: &str, value: impl Into<String>) -> (String, String) {
    (key.into(), value.into())
}

pub(super) struct Request {
    pub id: String,
    pub access: String,
}
/// The single usable analytics report request of the app.
pub(super) async fn select_request(client: &ApiClient, app_id: &str) -> Result<Request, Stop> {
    let app = resource_segment(app_id)?;
    let requests = collect(
        client,
        &format!("/v1/apps/{app}/analyticsReportRequests"),
        vec![q("limit", "200")],
        MAX_REQUESTS,
    )
    .await?;
    let access = |r: &Value| attr(r, "accessType").unwrap_or("").to_owned();
    let stopped = |r: &Value| r.pointer("/attributes/stoppedDueToInactivity") == Some(&json!(true));
    let ongoing: Vec<_> = requests.iter().filter(|r| access(r) == "ONGOING").collect();
    let active: Vec<_> = ongoing.iter().copied().filter(|r| !stopped(r)).collect();
    let snapshots: Vec<_> = requests
        .iter()
        .filter(|r| access(r) == "ONE_TIME_SNAPSHOT" && !stopped(r))
        .collect();
    let request = match (active.as_slice(), ongoing.is_empty(), snapshots.as_slice()) {
        ([one], _, _) => *one,
        ([], _, [one]) => *one,
        ([], true, []) => return Err(Stop::Pending(CREATE_HINT.into())),
        ([], false, []) => {
            return Err(Stop::Pending(format!(
                "The ONGOING analytics report request was stopped due to inactivity. {CREATE_HINT}"
            )));
        }
        _ => {
            return Err(unavailable(
                "several analytics report requests match; the request to read is ambiguous",
            ));
        }
    };
    Ok(Request {
        id: id(request)?.to_owned(),
        access: access(request),
    })
}

pub(super) struct Instance {
    pub id: String,
    pub processing: chrono::NaiveDate,
}
/// Instances of the requested granularity, newest `processingDate` first.
/// Fails early when `report_date` is later than every one of them.
pub(super) async fn instances(
    client: &ApiClient,
    report_id: &str,
    args: &Args,
) -> Result<Vec<Instance>, Stop> {
    let raw = collect(
        client,
        &format!(
            "/v1/analyticsReports/{}/instances",
            resource_segment(report_id)?
        ),
        vec![
            q("filter[granularity]", args.granularity),
            q("limit", "200"),
        ],
        MAX_INSTANCES,
    )
    .await?;
    let mut instances = Vec::new();
    for item in raw
        .iter()
        .filter(|i| attr(i, "granularity") == Some(args.granularity))
    {
        let processing = attr(item, "processingDate")
            .and_then(|s| strict_date(s.get(..10).unwrap_or("")))
            .ok_or_else(|| unavailable("an instance has no valid processingDate"))?;
        instances.push(Instance {
            id: id(item)?.to_owned(),
            processing,
        });
    }
    if instances.is_empty() {
        return Err(Stop::Pending(format!(
            "No {} instances exist yet for this report. Apple publishes instances after the report request is processed.",
            args.granularity
        )));
    }
    // The API has no sort parameter for instances: newest first, locally.
    instances.sort_by(|a, b| {
        b.processing
            .cmp(&a.processing)
            .then_with(|| b.id.cmp(&a.id))
    });
    if let Some(date) = args.report_date
        && date > instances[0].processing
    {
        return Err(Stop::NoData(format!(
            "No {} data exists for event date {date}: it is later than every instance processingDate.",
            args.granularity
        )));
    }
    Ok(instances)
}
