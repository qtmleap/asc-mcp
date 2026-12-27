//! Read-only App Analytics report tools and the pure parsing used by the
//! sales, finance and performance reports. Reports are never requested here:
//! only an existing Apple analytics report request is read. Instances are
//! processed newest `processingDate` first and the latest instance replaces the
//! whole event-date partition (no cross-instance merge, per Apple's "Data
//! Completeness and Corrections"). Anything unreadable is reported as
//! `unavailable`, never as zero or partial totals.
mod args;
mod decimal;
mod download;
pub mod financial;
mod generic;
mod partition;
pub mod performance;
mod rules;
mod source;
pub mod table;
mod tsv;
mod usage;

use serde_json::{Value, json};
use std::time::Duration;

pub use generic::report as generic_report;
pub use usage::handle;

const MAX_PARSED_ROWS: usize = 25_000;
const MAX_RETURNED_ROWS: usize = 2_000;
const WORK_TIMEOUT: Duration = Duration::from_secs(120);

fn limits() -> Value {
    json!({"pages_per_collection":source::MAX_PAGES,"instances":source::MAX_INSTANCES,
        "compressed_bytes":partition::MAX_COMPRESSED,"expanded_bytes":partition::MAX_EXPANDED,
        "parsed_rows":MAX_PARSED_ROWS,"returned_rows":MAX_RETURNED_ROWS,
        "columns":tsv::MAX_COLUMNS,"cell_bytes":tsv::MAX_CELL_BYTES,"work_seconds":120})
}
