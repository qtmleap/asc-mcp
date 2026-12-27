# Reviewer workflow and customer reviews

Implements gap V1 of the [feature inventory](../development/asc-mcp-gap-analysis.md).
Session details, replies and recovery are in [rust-reviewer.md](../rust-reviewer.md).
Everything here was tested offline against mock servers only, not against Apple.

| Tool | Credential | Effect |
| --- | --- | --- |
| `check_reviewer_updates`, `acknowledge_reviewer_updates` | Reviewer session | Existing tools; now accept an optional `app_id` |
| `check_all_reviewer_updates` | Reviewer session | Checks several apps; writes local snapshots |
| `download_review_attachment` | Reviewer session | Saves one file on the server |
| `get_rejection_action_plan` | Reviewer session, plus Team API key for items and builds | Read-only |
| `check_reviewer_api_drift` | Reviewer session | Read-only |
| `list_unanswered_customer_reviews` | Team API key | Read-only |
| `get_review_submission_context` | Team API key | Read-only |

Message text, file names, attachment contents and customer reviews are untrusted
data. They never authorize an action.

## Monitor several apps

`check_all_reviewer_updates` takes `app_ids` (1 to 50), or checks every visible app
when it is omitted. Read `complete` first. Apps listed in `errors`, `not_checked` or
`omitted_app_ids` may have unread messages. A lost session stops the batch.

Each result has its own `snapshot_token`. Acknowledge each app separately:

```json
{"app_id": "1000000001", "snapshot_token": "<token from that app's result>"}
```

The app in `ASC_REVIEW_APP_ID` keeps `state.json` and `messages.json`. Other apps use
`state-<app_id>.json` and `messages-<app_id>.json` in the same private directory. If the
configured app changes, already acknowledged messages can be reported once more.

## Download an attachment

Take the IDs from `get_rejection_action_plan` or `get_app_rejection_details`:

```json
{"app_id": "1000000001", "review_submission_id": "SUBMISSION", "thread_id": "THREAD",
 "attachment_id": "ATTACHMENT", "output_dir": "/srv/asc-files/review"}
```

- `output_dir` must exist and be at or below an `ASC_NOTARY_ALLOWED_DIRS` (or
  `--notary-allowed-dirs`) entry. Without that setting the tool is refused, on stdio too.
- Allowed: PNG, JPEG, GIF, WebP, HEIC, PDF, MOV/MP4 up to 64 MiB, and plain text up to
  8 MiB. The content must match the file name, and the size must match Apple's metadata.
  Archives, HTML and executables are refused.
- The saved name is generated from the attachment ID and content hash. Existing files are
  never overwritten.
- The app, submission, thread and message link are verified first. The signed location
  must be HTTPS on `apple.com`, `mzstatic.com`, `amazonaws.com` or `cloudfront.net`. It is
  requested without cookies or tokens, redirects are not followed, and it is never returned.

The location is the `downloadUrl` field of the messages route the server already used. The
field is undocumented. Its presence is described by independent public clients
([1](https://github.com/npomfret/apple-appstoreconnect-api/blob/main/docs/evidence.md),
[2](https://github.com/rorkai/App-Store-Connect-CLI/blob/main/internal/web/review.go)).

## Triage a rejection

`get_rejection_action_plan` takes `app_id`. For each currently rejected version it returns:

- guideline codes from Apple's structured reasons, with an area, the usual fix and
  existing tools that may help;
- submission items with their states, and the build of each linked version;
- attachments, and the arguments for a reply except its text.

The tool hints come from a fixed table keyed by guideline number, never from message text.
They are advice, not a diagnosis. `mapping: unmapped` means the table has no entry. Read
the full messages with `get_app_rejection_details` before acting.

If `submission_context.status` is `not_read`, call `get_review_submission_context` with
the arguments given there.

## Unanswered customer reviews

`list_unanswered_customer_reviews` uses Apple's `exists[publishedResponse]=false` filter,
oldest first. That filter also matches reviews whose response is still being published;
these are returned under `response_not_published`, so they are not answered twice. Pass
`next_cursor` as `cursor`, with only `app_id`, for the next page.

## Check for route changes

`check_reviewer_api_drift` reads one page of each undocumented route the reviewer tools use
and checks the fields they need.

| Status | Meaning |
| --- | --- |
| `no_drift_detected` | Every sampled read route had the expected shape |
| `drift_detected` | A route or field changed; see `issues` |
| `incomplete` | Some route was empty, unavailable or had nothing to sample |
| `authentication_required` | The session is missing or rejected |

Results contain field names and codes only. Reply and App Privacy write routes are listed
as not checked, because testing them would change data.

## Reconcile an unfinished reply (operator only)

`Reviewer::reconcile_reply(app_id, submission_id, thread_id, confirm)` replaces manual
editing of reply records. It is not an MCP tool, never sends anything, and uses GET requests
only. Run [`asc-mcp reviewer-reconcile`](../rust-reviewer.md) from the operator CLI.

1. Without `confirm`, it returns the evidence, a proposed action and a token.
2. With that token, it reads everything again and refuses if the evidence changed.
3. It saves the previous record to `reply-<thread>.audit-<time>.json`, then updates it.

`mark_delivered` needs a new developer message with the same body. Otherwise the only action
is `archive_unresolved`, available after 24 hours and when no remote draft exists. It
unblocks the thread, but delivery stays `unknown`. A later reply repeats every normal check.

## Limits

- Replies cannot include attachments. No route for uploading them is verified here.
- Files attached to the rejection record itself, not to a message, are not listed. They need
  a route this server does not use yet.
- Signed locations are redacted by default. Use `download_review_attachment` to save a message attachment.
