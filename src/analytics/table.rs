//! Bounded presentation of a parsed report: typed rows, column selection,
//! paging, and exact sums that never mix currencies. Sums and groups always
//! cover every parsed row, not only the returned page.
use super::{
    decimal,
    rules::{Measure, additive, measure, multiplier, per_unit, words},
};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

pub const DEFAULT_ROWS: usize = 100;
pub const MAX_ROWS: usize = 2_000;
const MAX_GROUPS: usize = 1_000;
const MAX_LIST: usize = 16;
/// Serialized size of one result. Kept under the output layer's
/// default limit so that it never cuts rows that `next_offset` would skip.
const PAGE_BYTES: usize = 30_000;
const PAGING_NOTE: &str = "If truncation.cuts lists /rows, continue from offset plus its returned count, not next_offset.";
/// Arguments read by [`Shape::parse`].
pub const SHAPE_ARGUMENTS: &[&str] = &[
    "columns",
    "group_by",
    "sum_columns",
    "weighted_sums",
    "limit",
    "offset",
];

#[derive(Debug, Default)]
pub struct Shape {
    columns: Vec<String>,
    group_by: Vec<String>,
    /// (column, optional per-row multiplier column)
    sums: Vec<(String, Option<String>)>,
    limit: usize,
    offset: usize,
}

fn names(object: &Map<String, Value>, key: &str, max: usize) -> Result<Vec<String>> {
    let Some(value) = object.get(key).filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let message = || format!("{key} must be an array of at most {max} distinct column names");
    let items = value.as_array().with_context(message)?;
    if items.len() > max {
        bail!(message())
    }
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|item| match item.as_str() {
            Some(s) if !s.is_empty() && s.len() <= 128 && seen.insert(s) => Ok(s.to_owned()),
            _ => bail!(message()),
        })
        .collect()
}
fn number(object: &Map<String, Value>, key: &str, default: usize, max: usize) -> Result<usize> {
    let Some(value) = object.get(key).filter(|v| !v.is_null()) else {
        return Ok(default);
    };
    match value.as_u64().and_then(|n| usize::try_from(n).ok()) {
        Some(n) if n <= max => Ok(n),
        _ => bail!("{key} must be an integer from 0 to {max}"),
    }
}

impl Shape {
    pub fn parse(object: &Map<String, Value>) -> Result<Self> {
        let mut sums: Vec<_> = names(object, "sum_columns", MAX_LIST)?
            .into_iter()
            .map(|column| (column, None))
            .collect();
        if let Some(value) = object.get("weighted_sums").filter(|v| !v.is_null()) {
            const BAD: &str =
                "weighted_sums must be an array of {column, times} objects (at most 16)";
            let items = value.as_array().filter(|a| a.len() <= MAX_LIST);
            for item in items.context(BAD)? {
                let pair = item.as_object().filter(|o| o.len() == 2).context(BAD)?;
                let text = |key: &str| {
                    pair.get(key)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .map(str::to_owned)
                        .context(BAD)
                };
                sums.push((text("column")?, Some(text("times")?)));
            }
        }
        Ok(Self {
            columns: names(object, "columns", 64)?,
            group_by: names(object, "group_by", 8)?,
            sums,
            limit: number(object, "limit", DEFAULT_ROWS, MAX_ROWS)?,
            offset: number(object, "offset", 0, usize::MAX >> 1)?,
        })
    }

    /// Render `rows` (each exactly as wide as `header`).
    pub fn render(&self, header: &[String], rows: &[&[String]]) -> Result<Value> {
        let find = |name: &str| {
            header.iter().position(|h| h == name).with_context(|| {
                format!(
                    "unknown column {name:?}; available columns: {}",
                    header.join(", ")
                )
            })
        };
        let selected: Vec<usize> = if self.columns.is_empty() {
            (0..header.len()).collect()
        } else {
            self.columns
                .iter()
                .map(|c| find(c))
                .collect::<Result<_>>()?
        };
        let kinds: Vec<Kind> = selected
            .iter()
            .map(|&i| kind(&header[i], rows, i))
            .collect();
        let render_row = |row: &&[String]| -> Value {
            selected
                .iter()
                .zip(&kinds)
                .map(|(&i, kind)| (header[i].clone(), cell(&row[i], *kind)))
                .collect::<Map<_, _>>()
                .into()
        };
        let mut out = json!({
            "column_names": header,
            "columns": selected.iter().zip(&kinds).map(|(&i, k)| json!({"name":header[i],"type":k.name()})).collect::<Vec<_>>(),
            "total_row_count": rows.len(),
            "offset": self.offset,
        });
        self.summarize(header, rows, &mut out, find)?;
        // Rows take what the rest of the result leaves; one is always returned.
        let mut budget = PAGE_BYTES.saturating_sub(out.to_string().len());
        let mut page = Vec::new();
        for row in rows.iter().skip(self.offset).take(self.limit) {
            let row = render_row(row);
            let bytes = row.to_string().len() + 1;
            if bytes > budget && !page.is_empty() {
                break;
            }
            budget = budget.saturating_sub(bytes);
            page.push(row);
        }
        let shown = page.len();
        let end = self.offset.saturating_add(shown);
        if shown > 0 && end < rows.len() {
            out["next_offset"] = json!(end);
            // The output layer may cut rows further; kept short so it survives.
            out["paging_note"] = json!(PAGING_NOTE);
        }
        out["rows"] = Value::Array(page);
        out["returned_row_count"] = json!(shown);
        out["truncated"] = json!(shown < rows.len());
        Ok(out)
    }

    /// Add `totals` or `groups` computed over every row.
    fn summarize(
        &self,
        header: &[String],
        rows: &[&[String]],
        out: &mut Value,
        find: impl Fn(&str) -> Result<usize>,
    ) -> Result<()> {
        let group_by: Vec<usize> = self
            .group_by
            .iter()
            .map(|c| find(c))
            .collect::<Result<_>>()?;
        if self.sums.is_empty() {
            if !group_by.is_empty() {
                out["groups"] = groups(header, rows, &group_by, None)?.0;
            }
            return Ok(());
        }
        let currencies: Vec<usize> = (0..header.len())
            .filter(|&i| words(&header[i]).iter().any(|w| w == "currency"))
            .collect();
        let mut totals = Vec::new();
        for (column, times) in &self.sums {
            let index = find(column)?;
            additive(column)?;
            if times.is_none() && per_unit(column) {
                bail!(
                    "{column:?} is a per-unit amount; use weighted_sums with the quantity column, for example {{\"column\":{column:?},\"times\":\"Units\"}}"
                )
            }
            let weight = times.as_deref().map(&find).transpose()?;
            times.as_deref().map(multiplier).transpose()?;
            let measure = measure(column, weight.is_some(), rows, index);
            if measure == Measure::Money
                && currencies.is_empty()
                && !words(column).iter().any(|w| w == "usd")
            {
                bail!(
                    "{column:?} cannot be summed: this report has no currency column to keep currencies apart"
                )
            }
            let mut key = group_by.clone();
            if measure != Measure::Count {
                key.extend(currencies.iter().filter(|i| !group_by.contains(i)));
            }
            let (groups, blank) = groups(header, rows, &key, Some((index, weight)))?;
            let mut total = json!({"column":column,"groups":groups,"blank_rows_skipped":blank});
            if let Some(times) = times {
                total["times"] = json!(times);
            }
            totals.push(total);
        }
        out["totals"] = Value::Array(totals);
        out["totals_cover"] = json!("every parsed row");
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Integer,
    Decimal,
    Text,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Integer => "integer",
            Kind::Decimal => "decimal_string",
            Kind::Text => "string",
        }
    }
}
fn kind<R: AsRef<[String]>>(name: &str, rows: &[R], index: usize) -> Kind {
    const TEXT: &[&str] = &[
        "identifier",
        "id",
        "sku",
        "code",
        "version",
        "upc",
        "isrc",
        "isbn",
        "number",
    ];
    if words(name).iter().any(|w| TEXT.contains(&w.as_str())) {
        return Kind::Text;
    }
    let mut result = None;
    for row in rows {
        let value = row.as_ref()[index].as_str();
        if value.is_empty() {
            continue;
        }
        let digits = value.strip_prefix('-').unwrap_or(value);
        // A leading zero marks an identifier, not a quantity.
        let leading_zero = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
        if leading_zero || value.starts_with('+') || decimal::parse(value).is_none() {
            return Kind::Text;
        }
        if digits.len() > 15 || value.contains('.') {
            result = Some(Kind::Decimal);
        } else if result.is_none() {
            result = Some(Kind::Integer);
        }
    }
    result.unwrap_or(Kind::Text)
}
fn cell(value: &str, kind: Kind) -> Value {
    match kind {
        _ if value.is_empty() => Value::Null,
        Kind::Integer => value
            .parse::<i64>()
            .map_or_else(|_| json!(value), |n| json!(n)),
        _ => json!(value),
    }
}
/// Group every row by `key`; with `sum`, add a column (optionally weighted).
fn groups(
    header: &[String],
    rows: &[&[String]],
    key: &[usize],
    sum: Option<(usize, Option<usize>)>,
) -> Result<(Value, usize)> {
    let mut found: BTreeMap<Vec<&str>, (i128, usize)> = BTreeMap::new();
    let mut blank = 0;
    for (line, row) in rows.iter().enumerate() {
        let mut add = 0;
        if let Some((index, weight)) = sum {
            let read = |i: usize| -> Result<Option<i128>> {
                if row[i].is_empty() {
                    return Ok(None);
                }
                decimal::parse(&row[i]).map(Some).with_context(|| {
                    format!("column {:?} is not numeric in row {}", header[i], line + 1)
                })
            };
            let value = read(index)?;
            let factor = weight.map(read).transpose()?;
            add = match (value, factor) {
                (Some(value), None) => value,
                (Some(value), Some(Some(factor))) => decimal::times(value, factor)
                    .context("a weighted product overflows or has a fractional multiplier")?,
                _ => {
                    blank += 1;
                    continue;
                }
            };
        }
        let entry = found
            .entry(key.iter().map(|&i| row[i].as_str()).collect())
            .or_default();
        entry.0 = entry.0.checked_add(add).context("a total overflows")?;
        entry.1 += 1;
        if found.len() > MAX_GROUPS {
            bail!("more than {MAX_GROUPS} groups; narrow group_by")
        }
    }
    let list = found
        .into_iter()
        .map(|(values, (total, count))| {
            let by: Map<String, Value> = key
                .iter()
                .zip(values)
                .map(|(&i, v)| (header[i].clone(), json!(v)))
                .collect();
            let mut group = json!({"by":by,"rows":count});
            if sum.is_some() {
                group["sum"] = json!(decimal::format(total));
            }
            group
        })
        .collect();
    Ok((Value::Array(list), blank))
}
