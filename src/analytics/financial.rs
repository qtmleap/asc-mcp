//! Sales and finance report bodies: bounded gunzip and strict TSV parsing.
//! Any corrupt, oversized or irregular input is an error, never partial data.
//! Parsing assumes no column names and recognizes only finance `Total_*`
//! trailer lines; which columns may be summed is a heuristic in `rules.rs`.
use super::{download, table::Shape, tsv};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub const MAX_COMPRESSED: usize = 16 * 1024 * 1024;
pub const MAX_EXPANDED: u64 = 32 * 1024 * 1024;
pub const MAX_ROWS: usize = 100_000;
const MAX_TRAILER: usize = 16;

struct Report {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    trailer: Map<String, Value>,
}

fn parse(text: &str, finance: bool) -> Result<Report> {
    let mut reader = tsv::Reader::plain(text);
    let Some(header) = reader.next_record()? else {
        bail!("the report is empty")
    };
    let mut seen = HashSet::new();
    if header.len() < 2
        || !header
            .iter()
            .all(|h| !h.is_empty() && h.len() <= 128 && seen.insert(h.as_str()))
    {
        bail!("unsupported report layout: the first line is not a column header")
    }
    let mut report = Report {
        rows: Vec::new(),
        trailer: Map::new(),
        header,
    };
    let mut line = 1;
    while let Some(mut record) = reader.next_record()? {
        line += 1;
        if record.iter().all(String::is_empty) {
            continue;
        }
        if finance && record[0].starts_with("Total_") {
            let value = record.get(1).cloned().unwrap_or_default();
            if report.trailer.len() == MAX_TRAILER
                || report
                    .trailer
                    .insert(record.swap_remove(0), json!(value))
                    .is_some()
            {
                bail!("unsupported report layout: unexpected total lines")
            }
            continue;
        }
        while record.len() > report.header.len() && record.last().is_some_and(String::is_empty) {
            record.pop();
        }
        if !report.trailer.is_empty() || record.len() != report.header.len() {
            bail!("unsupported report layout: line {line} does not match the column header")
        }
        if report.rows.len() == MAX_ROWS {
            bail!("the report exceeds the limit of {MAX_ROWS} rows")
        }
        report.rows.push(record);
    }
    if let Some(expected) = report.trailer.get("Total_Rows").and_then(Value::as_str)
        && expected.parse() != Ok(report.rows.len())
    {
        bail!("the report's Total_Rows does not match its rows; the download may be incomplete")
    }
    Ok(report)
}

/// Turn a gzip report body into the bounded tool result.
pub fn render(body: &[u8], finance: bool, shape: &Shape) -> Result<Value> {
    if body.len() > MAX_COMPRESSED {
        bail!("the compressed report exceeds the size limit")
    }
    let plain = download::gunzip(body, MAX_EXPANDED)
        .map_err(|_| anyhow!("the report is not a valid gzip archive within the size limit"))?;
    let text = String::from_utf8(plain).map_err(|_| anyhow!("the report is not valid UTF-8"))?;
    let report = parse(&text, finance)?;
    let rows: Vec<&[String]> = report.rows.iter().map(Vec::as_slice).collect();
    let mut out = shape.render(&report.header, &rows)?;
    if !report.trailer.is_empty() {
        out["report_totals_from_apple"] = Value::Object(report.trailer);
    }
    Ok(out)
}

#[cfg(test)]
#[path = "financial_tests.rs"]
mod tests;
