//! `get_sales_report` and `get_finance_report` as typed, bounded tables.
use super::schema::{FINANCE_TYPES, FREQUENCIES, SALES_SUB_TYPES, SALES_TYPES};
use crate::{
    analytics::{financial, table},
    api_error::ApiError,
    client::ApiClient,
};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

struct Filter {
    argument: &'static str,
    apple: &'static str,
    required: bool,
    valid: fn(&str) -> bool,
}
const fn filter(
    argument: &'static str,
    apple: &'static str,
    required: bool,
    valid: fn(&str) -> bool,
) -> Filter {
    Filter {
        argument,
        apple,
        required,
        valid,
    }
}
fn token(s: &str) -> bool {
    s.len() <= 32
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}
fn date(s: &str) -> bool {
    (4..=10).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit() || c == b'-')
}
const SALES: &[Filter] = &[
    filter("vendor_number", "vendorNumber", true, token),
    filter("report_type", "reportType", true, |s| {
        SALES_TYPES.contains(&s)
    }),
    filter("report_sub_type", "reportSubType", true, |s| {
        SALES_SUB_TYPES.contains(&s)
    }),
    filter("frequency", "frequency", true, |s| FREQUENCIES.contains(&s)),
    filter("report_date", "reportDate", false, date),
    filter("version", "version", false, token),
];
const FINANCE: &[Filter] = &[
    filter("vendor_number", "vendorNumber", true, token),
    filter("region_code", "regionCode", true, token),
    filter("report_type", "reportType", true, |s| {
        FINANCE_TYPES.contains(&s)
    }),
    filter("report_date", "reportDate", true, date),
];

fn query(object: &Map<String, Value>, filters: &[Filter]) -> Result<Vec<(String, String)>> {
    if let Some(key) = object.keys().find(|k| {
        !table::SHAPE_ARGUMENTS.contains(&k.as_str()) && !filters.iter().any(|f| f.argument == *k)
    }) {
        bail!(
            "unknown argument: {}",
            key.chars().take(40).collect::<String>()
        )
    }
    let mut query = Vec::new();
    for filter in filters {
        match object.get(filter.argument) {
            None | Some(Value::Null) if !filter.required => {}
            None | Some(Value::Null) => bail!("{} is required", filter.argument),
            Some(Value::String(s)) if !s.is_empty() && (filter.valid)(s) => {
                query.push((format!("filter[{}]", filter.apple), s.clone()))
            }
            Some(_) => bail!("invalid value for {}", filter.argument),
        }
    }
    Ok(query)
}

pub(super) async fn call(client: &ApiClient, sales: bool, args: &Value) -> Result<Value> {
    let Some(object) = args.as_object() else {
        bail!("arguments must be an object")
    };
    let (tool, path, filters) = if sales {
        ("get_sales_report", "/v1/salesReports", SALES)
    } else {
        ("get_finance_report", "/v1/financeReports", FINANCE)
    };
    let query = query(object, filters)?;
    let shape = table::Shape::parse(object)?;
    let applied: Map<String, Value> = filters
        .iter()
        .filter(|f| f.argument != "vendor_number")
        .filter_map(|f| Some((f.argument.to_owned(), object.get(f.argument)?.clone())))
        .collect();
    let body = client
        .get_report_body(
            path,
            &query,
            "application/a-gzip",
            financial::MAX_COMPRESSED,
        )
        .await;
    let mut out = match body {
        Ok(body) => {
            let mut out = financial::render(&body, !sales, &shape)?;
            out["status"] = json!("available");
            out
        }
        Err(e) => match e.downcast_ref::<ApiError>() {
            Some(api) if api.status == 404 => json!({
                "status": "no_report",
                "message": "Apple returned 404, so there are no report rows. This may mean the report is unavailable or not generated yet, or that there was no activity; read error.detail and do not assume zero.",
                "error": api.to_json(),
            }),
            _ => return Err(e),
        },
    };
    out["tool"] = json!(tool);
    out["filters"] = Value::Object(applied);
    Ok(out)
}
