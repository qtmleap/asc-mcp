//! Argument parsing shared by the analytics report tools.
use anyhow::{Result, bail};
use chrono::{Datelike, NaiveDate, Utc, Weekday};
use serde_json::{Map, Value};

pub(super) struct Args {
    pub app_id: String,
    pub report_date: Option<NaiveDate>,
    pub granularity: &'static str,
}
pub(super) fn object<'a>(args: &'a Value, known: &[&str]) -> Result<&'a Map<String, Value>> {
    let Some(object) = args.as_object() else {
        bail!("arguments must be an object")
    };
    if let Some(key) = object.keys().find(|k| !known.contains(&k.as_str())) {
        bail!(
            "unknown argument: {}",
            key.chars().take(40).collect::<String>()
        )
    }
    Ok(object)
}
/// `app_id`, `granularity` and `report_date`; the caller checks unknown keys.
pub(super) fn period(object: &Map<String, Value>) -> Result<Args> {
    let app_id = match object.get("app_id") {
        Some(Value::String(s))
            if !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') =>
        {
            s.clone()
        }
        _ => bail!("app_id is required and must be a plain identifier string"),
    };
    let granularity = match object.get("granularity") {
        None => "DAILY",
        Some(Value::String(s)) => match s.as_str() {
            "DAILY" => "DAILY",
            "WEEKLY" => "WEEKLY",
            "MONTHLY" => "MONTHLY",
            _ => bail!("granularity must be DAILY, WEEKLY or MONTHLY"),
        },
        _ => bail!("granularity must be DAILY, WEEKLY or MONTHLY"),
    };
    let report_date = match object.get("report_date") {
        None => None,
        Some(Value::String(s)) => {
            let date = strict_date(s)
                .ok_or_else(|| anyhow::anyhow!("report_date must be a valid YYYY-MM-DD date"))?;
            if date > Utc::now().date_naive() {
                bail!("report_date must not be in the future")
            }
            if granularity == "WEEKLY" && date.weekday() != Weekday::Mon {
                bail!("report_date must be a Monday for WEEKLY reports")
            }
            if granularity == "MONTHLY" && date.day() != 1 {
                bail!("report_date must be the first day of the month for MONTHLY reports")
            }
            Some(date)
        }
        Some(_) => bail!("report_date must be a YYYY-MM-DD string"),
    };
    Ok(Args {
        app_id,
        report_date,
        granularity,
    })
}
/// `YYYY-MM-DD` only: no short forms, signs, whitespace or time parts.
pub(super) fn strict_date(s: &str) -> Option<NaiveDate> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}
