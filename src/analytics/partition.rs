//! Segment download and event-date partition selection, shared by every
//! analytics report. The row type and segment parser belong to the caller.
use super::{
    args::Args,
    download,
    source::{Instance, Stop, attr, collect, id, q, unavailable},
};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::Result;
use chrono::NaiveDate;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const MAX_SEGMENTS_PER_INSTANCE: usize = 200;
pub(super) const MAX_SEGMENTS: usize = 400;
pub(super) const MAX_COMPRESSED: u64 = 32 * 1024 * 1024;
pub(super) const MAX_EXPANDED: u64 = 64 * 1024 * 1024;

pub(super) type ByDate<R> = BTreeMap<NaiveDate, Vec<R>>;

#[derive(Default)]
struct Budget {
    segments: usize,
    compressed: u64,
    expanded: u64,
    rows: usize,
}
pub(super) struct Partition<R> {
    pub date: NaiveDate,
    ambiguous: bool,
    pub checksum_verified: bool,
    pub processing: NaiveDate,
    pub instance: String,
    pub segments: Vec<String>,
    pub rows: Vec<R>,
}

/// Find the event date partition to report. `instances` are newest first.
/// `parse` adds one segment's rows to the map and counts them in its last
/// argument, enforcing its own row limit.
pub(super) async fn select<R, P>(
    client: &ApiClient,
    args: &Args,
    instances: &[Instance],
    parse: P,
) -> Result<Partition<R>, Stop>
where
    R: Send,
    P: Fn(&str, &mut ByDate<R>, &mut usize) -> Result<()> + Send + Sync,
{
    let requested = args.report_date;
    let http = download::client().map_err(unavailable)?;
    let mut budget = Budget::default();
    // Only the one partition that can still win is retained. An instance
    // processed on day P cannot hold event dates after P, which bounds the search.
    let mut best: Option<Partition<R>> = None;
    for instance in instances {
        let stop = match (requested, &best) {
            (Some(d), b) => {
                instance.processing < d
                    || b.as_ref()
                        .is_some_and(|b| instance.processing < b.processing)
            }
            (None, Some(b)) => {
                instance.processing < b.date
                    || (instance.processing == b.date && instance.processing < b.processing)
            }
            (None, None) => false,
        };
        if stop {
            break;
        }
        let (mut by_date, segments, verified) =
            load_instance(client, &http, &parse, instance, &mut budget).await?;
        if by_date
            .keys()
            .next_back()
            .is_some_and(|d| *d > instance.processing)
        {
            return Err(unavailable(
                "a row has an event Date after its instance processingDate",
            ));
        }
        // Pick this instance's single candidate before comparing, so overlaps
        // on older dates never matter.
        let picked = match requested {
            Some(d) => by_date.remove(&d).map(|rows| (d, rows)),
            None => by_date.into_iter().next_back(),
        };
        let Some((date, rows)) = picked else { continue };
        match &mut best {
            Some(b) if date == b.date && instance.processing == b.processing => {
                if requested.is_some() {
                    return Err(unavailable(
                        "two instances with the same processingDate both contain the event date",
                    ));
                }
                b.ambiguous = true;
            }
            Some(b) if date <= b.date => {}
            slot => {
                *slot = Some(Partition {
                    date,
                    ambiguous: false,
                    checksum_verified: verified,
                    processing: instance.processing,
                    instance: instance.id.clone(),
                    segments,
                    rows,
                });
            }
        }
    }
    let Some(part) = best else {
        return Err(match requested {
            Some(d) => Stop::NoData(format!(
                "No {} data exists for event date {d}; it may be outside Apple's history or not generated yet.",
                args.granularity
            )),
            None => Stop::NoData("The report instances contain no rows.".into()),
        });
    };
    if part.ambiguous {
        return Err(unavailable(
            "two instances with the same processingDate both contain the event date",
        ));
    }
    Ok(part)
}

/// Download and parse every segment of one instance. All-or-nothing: any
/// failure makes the whole call unavailable.
async fn load_instance<R, P>(
    client: &ApiClient,
    http: &reqwest::Client,
    parse: &P,
    instance: &Instance,
    budget: &mut Budget,
) -> Result<(ByDate<R>, Vec<String>, bool), Stop>
where
    P: Fn(&str, &mut ByDate<R>, &mut usize) -> Result<()>,
{
    let segments = collect(
        client,
        &format!(
            "/v1/analyticsReportInstances/{}/segments",
            resource_segment(&instance.id)?
        ),
        vec![q("limit", "200")],
        MAX_SEGMENTS_PER_INSTANCE,
    )
    .await?;
    if segments.is_empty() {
        return Err(unavailable("an instance has no segments"));
    }
    let mut by_date = ByDate::new();
    let mut ids = Vec::new();
    let mut verified = true;
    for segment in &segments {
        budget.segments += 1;
        if budget.segments > MAX_SEGMENTS {
            return Err(unavailable("the segment limit was exceeded"));
        }
        ids.push(id(segment)?.to_owned());
        let size = segment
            .pointer("/attributes/sizeInBytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| unavailable("a segment has no valid sizeInBytes"))?;
        budget.compressed = budget.compressed.saturating_add(size);
        if budget.compressed > MAX_COMPRESSED {
            return Err(unavailable("the compressed download limit was exceeded"));
        }
        let url =
            attr(segment, "url").ok_or_else(|| unavailable("a segment has no download URL"))?;
        let url = download::validate_url(url, client.offline_origin()).map_err(unavailable)?;
        let bytes = download::fetch(http, url, size)
            .await
            .map_err(unavailable)?;
        match attr(segment, "checksum").filter(|s| !s.is_empty()) {
            Some(sum) => download::verify_checksum(&bytes, sum).map_err(unavailable)?,
            None => verified = false,
        }
        let plain =
            download::gunzip(&bytes, MAX_EXPANDED - budget.expanded).map_err(unavailable)?;
        budget.expanded += plain.len() as u64;
        let text =
            String::from_utf8(plain).map_err(|_| unavailable("a segment is not valid UTF-8"))?;
        parse(&text, &mut by_date, &mut budget.rows)
            .map_err(|e| Stop::Unavailable(e.to_string()))?;
    }
    Ok((by_date, ids, verified))
}
