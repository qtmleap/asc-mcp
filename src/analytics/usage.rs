//! `get_app_usage_report` and `get_app_crash_report`.
use super::{
    MAX_PARSED_ROWS, MAX_RETURNED_ROWS, WORK_TIMEOUT,
    args::{Args, object, period, strict_date},
    partition::{self, ByDate},
    source::{self, CREATE_HINT, Stop, attr, collect, id, q, unavailable},
    tsv,
};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, bail};
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const MAX_REPORTS: usize = 200;

struct Kind {
    tool: &'static str,
    /// Accepted report names, most preferred first. Detailed variants are
    /// deliberately absent.
    names: &'static [&'static str],
    metric: &'static str,
    out: &'static str,
}
const USAGE: Kind = Kind {
    tool: "get_app_usage_report",
    names: &["App Sessions Standard", "App Sessions"],
    metric: "Sessions",
    out: "sessions",
};
const CRASH: Kind = Kind {
    tool: "get_app_crash_report",
    names: &["App Crashes"],
    metric: "Crashes",
    out: "crashes",
};

fn count(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}
struct Row {
    dimensions: Map<String, Value>,
    metric: u64,
    devices: u64,
    duration: Option<u64>,
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let kind = match name {
        "get_app_usage_report" => &USAGE,
        "get_app_crash_report" => &CRASH,
        _ => return Ok(None),
    };
    let args = period(object(args, &["app_id", "report_date", "granularity"])?)?;
    let done = match tokio::time::timeout(WORK_TIMEOUT, run(client, kind, &args)).await {
        Ok(result) => result,
        Err(_) => Err(unavailable("the 120 second work time limit was exceeded")),
    };
    let out = json!({
        "status": "available",
        "tool": kind.tool,
        "app_id": args.app_id,
        "granularity": args.granularity,
        "rows": [],
        (format!("{}_total", kind.out)): null,
        "unique_devices_total": null,
        "limits": super::limits(),
    });
    source::finish(out, done).map(Some)
}

async fn run(client: &ApiClient, kind: &Kind, args: &Args) -> Result<Value, Stop> {
    let request = source::select_request(client, &args.app_id).await?;
    let reports = collect(
        client,
        &format!(
            "/v1/analyticsReportRequests/{}/reports",
            resource_segment(&request.id)?
        ),
        vec![q("filter[category]", "APP_USAGE"), q("limit", "200")],
        MAX_REPORTS,
    )
    .await?;
    let mut chosen = None;
    for name in kind.names {
        let found: Vec<_> = reports
            .iter()
            .filter(|r| attr(r, "name") == Some(*name) && attr(r, "category") == Some("APP_USAGE"))
            .collect();
        match found.as_slice() {
            [] => continue,
            [one] => chosen = Some((*name, *one)),
            _ => return Err(unavailable("several reports share the requested name")),
        }
        break;
    }
    let Some((report_name, report)) = chosen else {
        return Err(Stop::Pending(format!(
            "Apple has not generated the {} report for this request yet. {CREATE_HINT}",
            kind.names[0]
        )));
    };
    let report_id = id(report)?.to_owned();

    let instances = source::instances(client, &report_id, args).await?;
    let part = partition::select(client, args, &instances, |text, out, seen| {
        parse_segment(text, kind, &args.app_id, out, seen)
    })
    .await?;
    let wanted = part.date;

    let mut total = 0u64;
    for row in &part.rows {
        total = total
            .checked_add(row.metric)
            .ok_or_else(|| unavailable("the report total overflows"))?;
    }
    let shown = part.rows.len().min(MAX_RETURNED_ROWS);
    let rows: Vec<_> = part.rows[..shown]
        .iter()
        .map(|r| {
            let mut row = json!({
                "dimensions": r.dimensions,
                (kind.out): r.metric,
                "unique_devices": r.devices,
            });
            if let Some(d) = r.duration {
                row["total_session_duration"] = json!(d)
            }
            row
        })
        .collect();
    let age = (Utc::now().date_naive() - wanted).num_days();
    let mut warnings = vec![
        "Opt-in: only users who agreed to share data with Apple and developers are included.",
        "Privacy: Apple provides data only when events exist from at least five users, so small apps may see gaps.",
        "unique_devices is not additive across rows, so unique_devices_total is null.",
    ];
    if args.granularity == "DAILY" && age < 5 {
        warnings.push("Completeness: daily data is complete within five days; later corrections can replace this date.");
    }
    if !part.checksum_verified {
        warnings.push("Checksum: a selected segment had no checksum, so its download integrity was not verified (gzip CRC and size were still checked).");
    }
    if shown < part.rows.len() {
        warnings.push("rows are truncated; totals cover every row of the event date.");
    }
    Ok(json!({
        "status": "available",
        "report_name": report_name,
        "report_date": wanted.to_string(),
        "processing_date": part.processing.to_string(),
        "rows": rows,
        "row_count": part.rows.len(),
        "rows_truncated": shown < part.rows.len(),
        (format!("{}_total", kind.out)): total,
        "unique_devices_total": null,
        "provenance": {
            "request_id": request.id,
            "access_type": request.access,
            "report_id": report_id,
            "instance_id": part.instance,
            "segment_ids": part.segments,
            "checksum_verified": part.checksum_verified,
        },
        "warnings": warnings,
    }))
}

fn parse_segment(
    text: &str,
    kind: &Kind,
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
    let col = |name: &str| header.iter().position(|h| h == name);
    let (Some(date_col), Some(app_col), Some(device_col), Some(metric_col), Some(devices_col)) = (
        col("Date"),
        col("App Apple Identifier"),
        col("Device"),
        col(kind.metric),
        col("Unique Devices"),
    ) else {
        bail!("a segment lacks a required column")
    };
    let duration_col = col("Total Session Duration").filter(|_| kind.metric == "Sessions");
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
        if record[app_col] != app_id {
            bail!("a segment row belongs to a different app")
        }
        if record[device_col].is_empty() {
            bail!("a segment row has an empty Device")
        }
        let (Some(metric), Some(devices)) =
            (count(&record[metric_col]), count(&record[devices_col]))
        else {
            bail!("a segment row has an invalid count")
        };
        let duration = match duration_col {
            Some(i) if !record[i].is_empty() => Some(
                count(&record[i])
                    .ok_or_else(|| anyhow::anyhow!("a segment row has an invalid duration"))?,
            ),
            _ => None,
        };
        let dimensions = header
            .iter()
            .enumerate()
            .filter(|(i, _)| ![metric_col, devices_col].contains(i) && Some(*i) != duration_col)
            .map(|(i, h)| {
                let v = &record[i];
                (h.clone(), if v.is_empty() { Value::Null } else { json!(v) })
            })
            .collect();
        out.entry(day).or_default().push(Row {
            dimensions,
            metric,
            devices,
            duration,
        });
    }
    Ok(())
}
