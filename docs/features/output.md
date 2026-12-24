# Output safety and size (S5, L3)

Every tool result and error is built by `src/output.rs`, after dispatch. Internal code still sees Apple's
unmodified responses, so uploads and read-before-write checks are not affected.

## Redaction

Applied to `structuredContent` and text alike, for reads, write responses, previews and errors.

| What | Default | Opt-in |
| --- | --- | --- |
| Keys containing `password`, `secret`, `privateKey` (e.g. `demoAccountPassword`) | redacted | none |
| Signed URLs anywhere (`X-Amz-Signature`, `sig`, `token`, user info and similar) | redacted | `include_signed_urls` |
| `url` in analytics segments, feedback screenshots, distribution packages, IAP contents, CI artifacts, encryption documents | redacted | `include_signed_urls` |
| `downloadUrl`, `uploadUrl`, `dSYMUrl`; upload operation URLs and header values | redacted | `include_signed_urls` |
| `profileContent`, `certificateContent` | omitted, with its length | `include_content` |
| Names, emails, phone numbers, device UDIDs | **shown** | `ASC_REDACT_PERSONAL_DATA=true` masks them |

- `include_content` is added to `list_profiles`, `get_profile`, `create_profile` and `list_certificates`. Tools
  that declare their own `include_content` keep it.
- `include_signed_urls` is added to tools whose names mark them as upload or download reads (analytics segments,
  beta feedback screenshots, upload files, build uploads, distribution packages, artifacts).
- Opt-ins are chosen by the caller, including a model. They limit accidental exposure; they are not access
  control.
- Writing a placeholder such as `[REDACTED by asc-mcp]` back is rejected, so a read-modify-write cannot replace a
  real password with the placeholder.
- Free text (review messages, crash logs, customer reviews) is not searched for passwords or personal data.

### Demo account password without showing it to the model

Set `ASC_SECRET_<REF>` in the server environment and pass `demo_account_password_ref: "<REF>"` (`[A-Z0-9_]`, at
most 64) instead of `demo_account_password`. Only `ASC_SECRET_` variables can be referenced. Safety previews see
the reference, not the value, and the value is scrubbed if it reappears in a later result of the same process.

## Size limit

The JSON of `structuredContent` is at most **40,000 bytes** by default. The text content carries the same JSON
once, so a client that reads both receives at most about twice that.

| Setting | Effect |
| --- | --- |
| `ASC_OUTPUT_MAX_BYTES` | 4,000 to 400,000 |
| `max_output_bytes` | per call, on `get_profile`, `get_beta_feedback_crash_log`, `list_diagnostic_logs`, `get_sales_report`, `get_finance_report`, `get_analytics_report` (report row pages still stop at about 30,000 bytes) |
| `ASC_OUTPUT_TEXT=summary` | text becomes a one-line summary; for clients that read `structuredContent` |
| `ASC_OUTPUT_MODE=compact`, `output_mode` | flatten JSON:API attributes and relationships, drop `links` |

`output_mode` (`full` or `compact`) is added to tools that have a `cursor`. `full` is the default, so existing
response shapes are unchanged.

## What is never trimmed

A result with `confirmation_token`, `confirm_token`, `plan_id` or `snapshot_token`, at any depth, is returned
complete even above the default limit, up to **400,000 bytes**. This is the one exception to the default size,
because whoever uses the token must have seen everything it covers. Beyond that the call fails and the token is
withheld; narrow the request and preview again. A multi-app message check may first drop whole apps, naming them
in `omitted_app_ids` with `complete: false`. Error results that must be cut lose their tokens.

## Tables and reviews

- A table (`rows` or `csv_lines` with `offset`) is cut between rows. `returned_row_count` matches what is
  returned, and `next_offset` is the `offset` to pass with the same arguments. Totals still cover the whole report.
- `list_unanswered_customer_reviews` is cut between reviews: counts match, `complete` is `false`, and
  `next_cursor` continues the same Apple page. For a first page the cursor repeats your filters; pass it with
  `app_id`.
- Anywhere else, cutting sets `complete: false` where the result has that flag and corrects adjacent counts.

## Pagination and truncation

- A list result with more pages has a top-level `next_cursor`. Pass it unchanged as `cursor`.
- A cut result always has `truncated: true` and `truncation`.
- **A list page that is too large** is cut between items. `next_cursor` is then Apple's URL for the same page plus
  `ascResume=<offset>:<hash>`, and Apple's `links.next` is removed so nothing can be skipped. Call the same tool
  with that cursor (omit `limit`). The page is read again and continued only if the items already delivered are
  unchanged; otherwise the call fails and asks to restart. This costs one extra GET per chunk and keeps no server
  state. The last chunk carries Apple's next page as `next_cursor`.
- `included` resources travel with the items that link to them.
- **A result that cannot be continued** (no `cursor` argument, or not a JSON:API list) has arrays or long strings
  cut. If items were dropped, the next-page link is removed and the result says to narrow the request. A single
  oversized item keeps its next page.

## Progress

`output::progress` sends `notifications/progress` heartbeats every 10 seconds for requests that carry
`_meta.progressToken` (a string or a number). It reports elapsed time, not bytes or percentages. A call that
finishes sooner sends none.

- **stdio**: each heartbeat of a `tools/call` is its own line on stdout. None follows the call's response, and
  after `notifications/cancelled` neither heartbeats nor a response are sent for that call; only a line already
  being written is completed. Calls still running when stdin closes keep sending heartbeats until they finish.
- **HTTP**: only a `tools/call` with an `id` and an `Accept` header containing `text/event-stream` gets heartbeats.
  Its `POST` is answered as an event stream: heartbeats, then the response. A cancelled call's stream ends without
  a response. Without that header the answer is plain JSON and the token has no effect.

## Limitations

- Keep reading stdout during cancellation. If all 64 queued reply slots are full, input processing pauses.
  After 30 seconds without a free slot the server cancels all calls. Exit can still wait for stdout to drain or close.

- Redaction is based on field names, resource types and URL parameters. A sensitive value in an unrecognised
  field is not detected.
- Compact mode and continuation apply to JSON:API shapes. Other shapes are only bounded.
- Continuation assumes Apple returns a page in a stable order.
- Progress covers `tools/call` only. HTTP sends it only on that call's own event stream; there is no separate
  channel for other notifications.
- The raw `POST /v1/builds/upload` route does not return MCP results and is not filtered here.

Tests: `src/output/tests.rs`, `src/output/tests/paging.rs`, `src/output/tests/trimming.rs`, `tests/output_expansion.rs`.
