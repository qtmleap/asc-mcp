# Sales, finance, analytics and performance reports

All tools here are read-only. Nothing creates an analytics report request or changes Apple-side state.

| Tool | Source |
| --- | --- |
| `get_sales_report`, `get_finance_report` | `/v1/salesReports`, `/v1/financeReports` (gzip TSV) |
| `get_analytics_report` | an existing analytics report request, any report by exact name |
| `get_app_usage_report`, `get_app_crash_report` | unchanged, see [analytics reports](../analytics-reports.md) |
| `get_performance_regression_summary` | `perfPowerMetrics` insights for an app or a build |
| `list_perf_power_metrics`, `list_diagnostic_logs` | raw documents, requested with Apple's media types |

## Tables

The three tabular tools return `column_names` (all), `columns` (selected, with `integer`,
`decimal_string` or `string` type), `rows`, `total_row_count`, `returned_row_count`, `offset` and
`truncated`. Types are inferred from the values; identifiers, SKUs, codes and versions stay strings,
empty cells are `null`, and decimals are exact strings.

| Argument | Meaning |
| --- | --- |
| `columns` | columns to return |
| `limit`, `offset` | paging; default 100 rows, at most 2000, `limit: 0` for totals only |
| `sum_columns` | totals of additive columns |
| `weighted_sums` | Multiply by an additive count column such as `Units`. Example `[{"column":"Developer Proceeds","times":"Units"}]` |
| `group_by` | group totals, or count rows per group when nothing is summed |

A page also stops at about 30,000 serialized bytes, so it can hold fewer rows than `limit`. Continue from
`next_offset`. Use `max_output_bytes` (4,000–400,000) to override `ASC_OUTPUT_MAX_BYTES` (default 40,000) for one sales, finance or analytics report call.
If the output limit cuts a page short, `next_offset` counts only returned rows. Check `truncation` for shortened fields or totals.

**Financial rows are returned by default** (bounded by `limit`); totals only when requested, naming columns as
they appear in `column_names`.

Totals cover every parsed row, not only the returned page. The safety rules below match words in column
names, so they are heuristics, not knowledge of every Apple report layout:

- Amounts are grouped by every column whose name contains "Currency", so different currencies are never
  added. Without such a column an amount is summed only if its name says `USD`.
- Count columns such as `Units` or `Counts` are not split by currency.
- Unique counts, paying users, active devices, averages, rates, identifiers, dates and versions are refused.
- `Customer Price`, `Developer Proceeds` and `Partner Share` are per unit and need `weighted_sums`.
- More than 1000 groups is an error rather than a partial list.

## Sales and finance

`report_date` is optional for sales (Apple then returns its default report) and required for finance.
Sales also accepts `version`. Status `no_report` means Apple answered 404; its reason is in `error`. Do not read it as zero sales. Apple's
schema lists no 404 for these endpoints, so this mapping is not verified live. A valid report with no data lines has `total_row_count: 0`.

Limits: 16 MiB compressed, 32 MiB expanded, 100,000 rows, 64 columns, 8 KiB per cell. A corrupt, oversized or
irregular archive is an error. In finance reports, trailing `Total_*` lines are returned as
`report_totals_from_apple`, and `Total_Rows`, when present, must match the parsed rows.

Not verified against real Apple files: other layouts, such as preamble or second summary sections (possible in
`FINANCE_DETAIL`), are rejected as unsupported instead of being guessed at.

## Any analytics report

`get_analytics_report` takes `app_id`, `report_name`, and optionally `category`, `report_date` and
`granularity`. Instance selection, download bounds, checksum and date rules are those of the usage and crash
tools; the report needs a `Date` column, and `App Apple Identifier`, when present, must match the app.

| `status` | Meaning |
| --- | --- |
| `available` | rows for one event date; a `0` is a measured value |
| `pending` | no request, report or instance generated yet |
| `report_not_found` | that name is not offered; see `available_reports` |
| `no_data` | no rows for the date: not generated, out of history or privacy-thresholded, not zero |
| `unavailable` | a limit or integrity check failed; no partial data |
| `permission_denied` | the key's role cannot read analytics |

## Performance and diagnostics

`get_performance_regression_summary` takes exactly one of `app_id` or `build_id`, plus optional `platform`,
`metric_type` and `device_type`. It reports Apple's `regressions` and `trendingUp` insights (at most 50 each)
and which metrics had data points. It computes no comparisons of its own.

`list_perf_power_metrics` accepts `app_id` and the `filter` keys `platform`, `metricType` and `deviceType`.
`list_diagnostic_logs` accepts `signature_id` and `limit`. Apple defines no other arguments for these
endpoints, so they are rejected. Media type negotiation has not been verified live.
Responses over 8 MiB are errors.
