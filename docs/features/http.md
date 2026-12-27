# Streamable HTTP transport

Behaviour that is specific to `asc-mcp serve-http`. Tool behaviour is the same as on stdio.

## Local files

Tools that read or write a local file are **disabled** on HTTP unless directories are configured with
`ASC_NOTARY_ALLOWED_DIRS` or `--notary-allowed-dirs`. One setting covers notary and upload tools.
`file_data_base64` needs no setting. With `--tls-cert`/`--tls-key`, the TLS private key is added to the
credential denylist.

`POST /v1/builds/upload` takes the bytes in the request body and reads no local path.

## Restrictions

`POST /mcp` applies `ASC_READ_ONLY`, toolsets, allow and deny lists and the app allowlist like stdio does.

`POST /v1/builds/upload` is the `upload_build` tool in another form and obeys the same restrictions. With an
app allowlist, `build_upload_id` is refused because its app cannot be determined; send `app_id`, `version` and
`build_number` instead.

| Status | Meaning |
| --- | --- |
| 401 | Missing or wrong bearer token, or a disallowed `Origin` |
| 503 | No public API credentials |
| 400 | Unknown or invalid query parameter, or an empty body |
| 403 | Refused by the configured restrictions |
| 413 | Body over the upload size limit, or interrupted |
| 502 | Apple or the upload failed; verify the upload state before retrying |

Authentication and restrictions are checked before the body is read. Unknown query parameters are refused, so
a parameter such as `dry_run` is never silently ignored by a write. Errors are sanitized like tool errors:
`{"error": "...", "details": {...}}`, with `details` only for Apple API errors.

## Cancellation

| Client | How to cancel | A dropped connection |
| --- | --- | --- |
| 2026-07-28 (no session) | Close the request | Cancels the call |
| Session (2025-11-25 and older) | `notifications/cancelled` with `requestId`, or `DELETE` the session | Does not cancel |

A cancelled session call is answered with `202 Accepted` and no body. A session may have 16 tool calls in
flight, and a request ID may not be reused while its call runs.

On a progress stream the same rules apply to closing the stream.

Cancellation stops further requests; it cannot undo one that Apple already received. **Read the state back
before repeating a cancelled write.**

## Progress

A `tools/call` that carries `params._meta.progressToken`, from a client whose `Accept` includes
`text/event-stream`, is answered as an event stream: a `notifications/progress` heartbeat about every 10 seconds
while the call runs, then the JSON-RPC response. A cancelled call's stream ends without a response. All other
calls get a plain JSON response.

The heartbeat says that the call is still running and for how long. It is not a percentage of the upload.
There is no standalone `GET /mcp` stream and no stream resumption.

## Result size and sensitive values

Results use the same redaction, size limit and truncation flags as stdio; see [output.md](output.md).
