//! Which report columns may be summed or used as multipliers, and whether
//! currencies must be kept apart. Column names are matched by word; unknown
//! ones are treated carefully.
use super::decimal;
use anyhow::{Result, bail};

/// Words that name a count of things.
const COUNTS: &[&str] = &[
    "units",
    "quantity",
    "count",
    "counts",
    "downloads",
    "installs",
    "installations",
    "purchases",
    "sessions",
    "crashes",
    "subscriptions",
    "subscribers",
];
pub(super) fn words(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}
/// Distinct counts, ratios and identifiers have no meaningful sum.
pub(super) fn additive(column: &str) -> Result<()> {
    const NEVER: &[&str] = &[
        "unique",
        "average",
        "rate",
        "ratio",
        "percentage",
        "percentile",
        "identifier",
        "id",
        "date",
        "version",
    ];
    let words = words(column);
    let joined = words.join(" ");
    if words.iter().any(|w| NEVER.contains(&w.as_str()))
        || joined.contains("paying users")
        || joined.contains("active devices")
    {
        bail!(
            "{column:?} is not additive (unique, ratio or identifier values are never summed); select the rows instead"
        )
    }
    Ok(())
}
/// Multiplying by ones would sum the multiplier, so it must be an additive
/// count: its last word names one ("Active Standard Price Subscriptions").
pub(super) fn multiplier(column: &str) -> Result<()> {
    additive(column)?;
    if !words(column)
        .last()
        .is_some_and(|w| COUNTS.contains(&w.as_str()))
    {
        bail!("{column:?} is not a quantity column; times needs one such as \"Units\"")
    }
    Ok(())
}
pub(super) fn per_unit(column: &str) -> bool {
    matches!(
        words(column).join(" ").as_str(),
        "customer price" | "developer proceeds" | "partner share"
    )
}
#[derive(PartialEq)]
pub(super) enum Measure {
    /// A count of things: summed across currencies.
    Count,
    /// An amount: kept apart by currency, refused without one.
    Money,
    /// Whole numbers under an unrecognized name: kept apart by any currency.
    Unknown,
}
pub(super) fn measure(column: &str, weighted: bool, rows: &[&[String]], index: usize) -> Measure {
    const MONEY: &[&str] = &[
        "price", "proceeds", "share", "amount", "sales", "tax", "revenue", "usd",
    ];
    let words = words(column);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let whole = rows.iter().all(|row| {
        row[index].is_empty() || decimal::parse(&row[index]).is_some_and(decimal::is_integer)
    });
    if weighted || has(MONEY) || !whole {
        Measure::Money
    } else if has(COUNTS) {
        Measure::Count
    } else {
        Measure::Unknown
    }
}
