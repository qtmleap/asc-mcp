//! `get_analytics_report`: any report of the app's existing analytics report
//! request, chosen by exact name, with the same download bounds, checksum and
//! event-date rules as the usage and crash tools. No totals unless requested.
use super::{
    MAX_PARSED_ROWS, WORK_TIMEOUT,
    args::{Args, object, period, strict_date},
    partition::{self, ByDate},
    source::{self, CREATE_HINT, Stop, attr, collect, id, q, unavailable},
    table::{SHAPE_ARGUMENTS, Shape},
    tsv,
};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, bail};
use chrono::Utc;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

const MAX_REPORTS: usize = 1_000;
const CATEGORIES: &[&str] = &[
    "APP_USAGE",
    "APP_STORE_ENGAGEMENT",
    "COMMERCE",
    "FRAMEWORK_USAGE",
    "PERFORMANCE",
];
const APP_COLUMN: &str = "App Apple Identifier";

struct Row {
    header: Arc<Vec<String>>,
    cells: Vec<String>,
}
struct Selection {
    name: String,
    category: Option<String>,
    shape: Shape,
}

pub async fn report(client: &ApiClient, args: &Value) -> Result<Value> {
    let mut known = vec![
        "app_id",
        "report_name",
        "category",
        "report_date",
        "granularity",
    ];
    known.extend(SHAPE_ARGUMENTS);
    let object = object(args, &known)?;
    let args = period(object)?;
    let name = match object.get("report_name").and_then(Value::as_str) {
        Some(s) if !s.is_empty() && s.len() <= 200 => s.to_owned(),
        _ => bail!("report_name is required (at most 200 characters)"),
    };
    let category = match object.get("category") {
        None => None,
        Some(v) => match v.as_str().filter(|s| CATEGORIES.contains(s)) {
            Some(s) => Some(s.to_owned()),
            None => bail!("category must be one of {}", CATEGORIES.join(", ")),
        },
    };
    let selection = Selection {
        name,
        category,
        shape: Shape::parse(object)?,
    };
    let done = match tokio::time::timeout(WORK_TIMEOUT, run(client, &args, &selection)).await {
        Ok(result) => result,
        Err(_) => Err(unavailable("the 120 second work time limit was exceeded")),
    };
    let out = json!({
        "status": "available",
        "tool": "get_analytics_report",
        "app_id": args.app_id,
        "report_name": selection.name,
        "granularity": args.granularity,
        "limits": super::limits(),
    });
    source::finish(out, done)
}

async fn run(client: &ApiClient, args: &Args, selection: &Selection) -> Result<Value, Stop> {
    let request = source::select_request(client, &args.app_id).await?;
    let mut query = vec![q("limit", "200")];
    if let Some(category) = &selection.category {
        query.push(q("filter[category]", category.as_str()));
    }
    let reports = collect(
        client,
        &format!(
            "/v1/analyticsReportRequests/{}/reports",
            resource_segment(&request.id)?
        ),
        query,
        MAX_REPORTS,
    )
    .await?;
    let in_category = |r: &&Value| {
        selection
            .category
            .as_deref()
            .is_none_or(|c| attr(r, "category") == Some(c))
    };
    let found: Vec<_> = reports
        .iter()
        .filter(in_category)
        .filter(|r| attr(r, "name") == Some(selection.name.as_str()))
        .collect();
    let report = match found.as_slice() {
        [one] => *one,
        [] => {
            let offered: Vec<Value> = reports
                .iter()
                .filter(in_category)
                .filter_map(|r| {
                    Some(json!({"name":attr(r, "name")?,"category":attr(r, "category")}))
                })
                .collect();
            return Err(if offered.is_empty() {
                Stop::Pending(format!(
                    "Apple has not generated any matching report for this request yet. {CREATE_HINT}"
                ))
            } else {
                Stop::NotFound(offered)
            });
        }
        _ => return Err(unavailable("several reports share the requested name")),
    };
    let report_id = id(report)?.to_owned();
    let instances = source::instances(client, &report_id, args)
        .await
        .map_err(not_zero)?;
    let part = partition::select(client, args, &instances, |text, out, seen| {
        parse_segment(text, &args.app_id, out, seen)
    })
    .await
    .map_err(not_zero)?;

    let header = part.rows[0].header.clone();
    if part.rows.iter().any(|r| r.header != header) {
        return Err(unavailable(
            "segments of one instance have different columns",
        ));
    }
    let rows: Vec<&[String]> = part.rows.iter().map(|r| r.cells.as_slice()).collect();
    // Column mistakes are caller errors, not report unavailability.
    let mut out = selection.shape.render(&header, &rows).map_err(Stop::Api)?;
    let mut warnings = vec![
        "Privacy: Apple omits data below its thresholds, so a missing row is not zero.",
        "Unique-count columns are not additive and are never summed.",
    ];
    if args.granularity == "DAILY" && (Utc::now().date_naive() - part.date).num_days() < 5 {
        warnings.push("Completeness: daily data is complete within five days; later corrections can replace this date.");
    }
    if !part.checksum_verified {
        warnings.push("Checksum: a selected segment had no checksum, so its download integrity was not verified (gzip CRC and size were still checked).");
    }
    if !header.iter().any(|h| h == APP_COLUMN) {
        warnings.push("This report has no app identifier column; rows come from this app's report request but were not checked individually.");
    }
    out["report_date"] = json!(part.date.to_string());
    out["processing_date"] = json!(part.processing.to_string());
    out["category"] = json!(attr(report, "category"));
    out["provenance"] = json!({
        "request_id": request.id,
        "access_type": request.access,
        "report_id": report_id,
        "instance_id": part.instance,
        "segment_ids": part.segments,
        "checksum_verified": part.checksum_verified,
    });
    out["warnings"] = json!(warnings);
    Ok(out)
}

fn not_zero(stop: Stop) -> Stop {
    match stop {
        Stop::NoData(message) => Stop::NoData(format!(
            "{message} Missing data may also be withheld by Apple's privacy threshold; it is not zero."
        )),
        other => other,
    }
}

fn parse_segment(
    text: &str,
    app_id: &str,
    out: &mut ByDate<Row>,
    rows_seen: &mut usize,
) -> Result<()> {
    let mut reader = tsv::Reader::new(text);
    let Some(header) = reader.next_record()? else {
        bail!("a segment is empty")
    };
    let mut seen = HashSet::new();
    if !header
        .iter()
        .all(|h| !h.is_empty() && h.len() <= 128 && seen.insert(h.as_str()))
    {
        bail!("a segment has an empty or duplicate column header")
    }
    let Some(date_col) = header.iter().position(|h| h == "Date") else {
        bail!("this report has no Date column and cannot be read by event date")
    };
    let app_col = header.iter().position(|h| h == APP_COLUMN);
    let header = Arc::new(header);
    while let Some(record) = reader.next_record()? {
        if record.len() == 1 && record[0].is_empty() {
            continue;
        }
        if record.len() != header.len() {
            bail!("a segment row has the wrong number of columns")
        }
        *rows_seen += 1;
        if *rows_seen > MAX_PARSED_ROWS {
            bail!("the row limit was exceeded")
        }
        let Some(day) = strict_date(&record[date_col]) else {
            bail!("a segment row has an invalid Date")
        };
        if app_col.is_some_and(|i| record[i] != app_id) {
            bail!("a segment row belongs to a different app")
        }
        out.entry(day).or_default().push(Row {
            header: header.clone(),
            cells: record,
        });
    }
    Ok(())
}
