# asc-mcp — App Store Connect MCP

A general-purpose MCP server for Apple App Store Connect: app metadata, builds,
submissions, TestFlight and the other official API areas, plus **App Review
conversations** from the same MCP client.

This fork extends [antisynthesis/asc-mcp](https://github.com/antisynthesis/asc-mcp).
Its differentiator is a persisted reviewer session: sign in once, then read App
Review status and Apple's messages, and send an explicit, read-back-verified
reply across server restarts. These are App Review conversations, not public App
Store customer reviews. The server is a Rust binary built inside the Docker image.

This guide builds, starts, validates and manages the MCP server with Docker
Compose. The macOS login-helper prerequisite is described separately below;
native development is covered in [SETUP.md](SETUP.md).

Experimental App Group registration and iOS App ID association are opt-in and
can reuse the configured reviewer's existing Apple ID session; see
[Developer Portal setup and safety limits](docs/developer-portal.md).

A separately gated tool, `enable_increased_memory_limit`, enables the Increased
Memory Limit capability on a single pinned App ID. It needs both
`ASC_DEVELOPER_APP_GROUPS_ENABLED=true` and
`ASC_INCREASED_MEMORY_LIMIT_TARGET=TEAM_ID/bundle.id/APP_ID`, reads only unless
given the exact confirmation
`ENABLE INCREASED_MEMORY_LIMIT FOR TEAM_ID/bundle.id/APP_ID`, and never retries.
See [the capability guide](docs/developer-portal.md#increased-memory-limit-capability).

Version 0.2.1 adds a separately confirmed, single-attempt repair for an unknown
App Group association. The original uncertainty and ordinary write block remain
after repair. After preparing a repair, use a repair-aware binary for rollback;
published 0.2.0 cannot read the extended ledger. Never delete or restore an old
ledger to clear that block. See the Developer Portal guide before using repair.

## Quick start (Docker)

Prerequisites: Docker with Linux containers, Compose 2.30+ with BuildKit, Git,
curl, a POSIX shell and OpenSSL for the setup script. No host Rust toolchain is needed
to run the server. The Compose file builds the checked-out source, so you run
what you cloned (the published `latest` image may lag).
Run the following commands from the repository root after cloning.

```sh
git clone https://github.com/qtmleap/asc-mcp.git && cd asc-mcp
./script/docker/setup.sh
```

`setup.sh` creates private directories under `~/.config/asc-mcp` and a
`runtime.env` holding a random MCP bearer token and your host UID/GID. It never
overwrites an existing file; do not replace those generated values. These examples
use that default directory. For another location, set `ASC_MCP_CONFIG_DIR` before
each helper command and adjust the credential paths below.

### 1. Get a Team API Key

Skip this for reviewer-only use ([below](#reviewer-session-optional)).

1. **Request access.** The Account Holder opens *Users and Access > Integrations >
   App Store Connect API* and selects *Request Access*. Approval may be pending.
2. **Generate a Team Key.** The Account Holder or an Admin opens *Team Keys*,
   selects *Generate API Key* (or **+**), enters a name and an *Access* role, then
   selects *Generate*.
3. **Download the `.p8` once** with *Download API Key* beside the new key. Apple
   will not offer it again. Record the **Key ID** and the **Issuer ID** (not your
   Developer Team ID).

Choosing the role:

- Team Key roles apply to all apps; a key cannot be limited to one app. Name and
  role cannot be edited, so revoke and regenerate to change them.
- **App Manager** covers metadata, build selection and review submission.
  Developer can upload builds but cannot submit for review.
- App Manager does not cover all 367 public API tools. Finance, user and provisioning areas
  follow Apple's role table. For financial-report-only use, choose Finance access;
  Admin also permits it but grants broader permissions. Apple's web-report roles
  are Account Holder, Admin and Finance;
  see [financial-report permissions](https://developer.apple.com/help/app-store-connect/getting-paid/download-financial-reports/).
- Only roles of the Apple Account that signs in matter for the separate reviewer
  session; see below.
- This server signs issuer-based **Team Key** JWTs. Apple also has Individual
  Keys, which this implementation does not support.

Sources: [request and generate keys](https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-api/),
[key download and role scope](https://developer.apple.com/documentation/appstoreconnectapi/creating-api-keys-for-app-store-connect-api),
[Key ID and Issuer ID](https://developer.apple.com/documentation/appstoreconnectapi/generating-tokens-for-api-requests),
[submitting an app](https://developer.apple.com/help/app-store-connect/manage-submissions-to-app-review/submit-an-app/),
[uploading builds](https://developer.apple.com/help/app-store-connect/manage-builds/upload-builds/),
[replying to App Review](https://developer.apple.com/help/app-store-connect/manage-submissions-to-app-review/reply-to-app-review-messages/),
[role permissions](https://developer.apple.com/help/app-store-connect/reference/account-management/role-permissions/).

### 2. Configure credentials

Copy the key (owned by you, mode 600) and add all three variables to the private
`runtime.env`. Configure all three together, or none for reviewer-only use.
`/run/asc-mcp/AuthKey.p8` is the path **inside the container**, not on your host.

```sh
cp ~/Downloads/AuthKey_XXXXXXXXXX.p8 ~/.config/asc-mcp/credentials/AuthKey.p8
chmod 600 ~/.config/asc-mcp/credentials/AuthKey.p8
```

Edit the existing `~/.config/asc-mcp/runtime.env`, keeping its generated entries,
and set these values with your actual IDs. Update existing lines if already
configured, instead of appending duplicates:

```dotenv
ASC_ISSUER_ID=your-issuer-id
ASC_KEY_ID=your-key-id
ASC_PRIVATE_KEY_PATH=/run/asc-mcp/AuthKey.p8
```

### 3. Start and check

```sh
./script/docker/compose.sh standalone
curl -fsS http://127.0.0.1:8878/healthz
./script/docker/compose.sh standalone run --rm --no-deps asc-mcp validate
```

`healthz` only shows the server is up. `validate` checks local configuration, not
Apple access. If a Team Key is configured, call `list_apps` from your MCP client
to verify an actual API read. For reviewer-only use, complete login below and
call `get_review_connection_status` instead.

The helper handles all mounts. The image is distroless and nonroot with a
read-only root filesystem; credentials are mounted read-only and never baked in.
Details: [docs/docker-sidecar.md](docs/docker-sidecar.md).

After changing credentials or `runtime.env`, recreate the service with
`./script/docker/compose.sh standalone up -d --force-recreate asc-mcp`.

### 4. Use and manage the container

Inspect the tool catalogue through the running container:

```sh
./script/docker/compose.sh standalone exec -T asc-mcp /usr/local/bin/asc-mcp tools
```

| Operation | Command |
| --- | --- |
| Container status | `./script/docker/compose.sh standalone ps asc-mcp` |
| Recent logs | `./script/docker/compose.sh standalone logs --tail 100 asc-mcp` |
| Rebuild after updating the checkout | `./script/docker/compose.sh standalone up -d --build asc-mcp` |
| Stop the server | `./script/docker/compose.sh standalone stop asc-mcp` |

Stopping the server preserves the private credentials and session state in
`~/.config/asc-mcp`. Send tool requests through your MCP client after connecting
it below; these management commands operate the container.

## Connect a client

The endpoint is `http://127.0.0.1:8878/mcp` (loopback only). Clients must send
the bearer token from `runtime.env`; it protects the MCP endpoint and is **not**
an Apple JWT.
If you set `ASC_MCP_PORT` in `runtime.env`, use that port instead of 8878 in the
client URL and health check.

| Setting | Value |
| --- | --- |
| URL | `http://127.0.0.1:8878/mcp` |
| Header | `Authorization: Bearer <ASC_MCP_AUTH_TOKENS value>` |

For Codex, set `ASC_MCP_AUTH_TOKENS` to the matching private token in the
environment that launches Codex, then register the endpoint:

```sh
codex mcp add asc-mcp --url http://127.0.0.1:8878/mcp \
  --bearer-token-env-var ASC_MCP_AUTH_TOKENS
```

This flag names the client's environment variable; it does not load `runtime.env`
or update an already-running Codex process. Other MCP clients can set the
authorization header directly in their private connection settings.

## Reviewer session (optional)

App Review conversations use a separate Apple Account web session, saved
privately and persisted across restarts.

- The Apple Account needs current provider/app access. Replying requires the
  Account Holder, Admin or App Manager role.
- A Team Key alone cannot read or send review conversations. A session alone
  cannot edit metadata, upload builds or submit.
- Cookie updates are persisted and rotated, but the session expires. Apple may
  demand verification again; optional macOS Keychain renewal cannot bypass that.

**macOS prerequisite:** install the host login/Keychain helper once using the
[macOS setup guide](docs/docker-sidecar.md#log-in-or-renew-the-reviewer-session)
before the login command below. That helper requires Rust 1.88+ and Python 3 on
the host; the MCP server remains in Docker. Linux runs login in a disposable
container and needs no host helper.

```sh
./script/docker/reviewer-login.sh standalone --fresh
```

Run it in an interactive terminal; passwords and codes are typed only there.
macOS stores the confirmed password in Keychain for renewal; Linux does not store
passwords, and verification codes are not persisted. `--fresh` skips the
saved-session preflight for first enrollment or recovery; later logins can omit
it. Pass `standalone` explicitly. For optional
renewal waiting, set `ASC_REVIEW_RENEWAL_WAIT_SECS` in `runtime.env` and recreate
the service with `./script/docker/compose.sh standalone up -d --force-recreate asc-mcp`
([details](docs/docker-sidecar.md#log-in-or-renew-the-reviewer-session)).

## Optional: shared LocalGPT stack

To run beside an existing LocalGPT checkout (sibling `../local-gpt` or
`LOCALGPT_DIR`), use the `stack` mode. Both modes share the same private
credentials.

```sh
./script/docker/compose.sh stack
codex mcp add asc-review -- "$PWD/script/docker/mcp.sh"
```

`mcp.sh` is a stdio bridge for the **stack only**: it uses the already-running
stack container. Standalone users connect over HTTP as above. Containers on the
stack reach the service at `http://asc-mcp:8080/mcp`.

## What you get

| Area | Needs | Notes |
| --- | --- | --- |
| 367 public API catalogue tools: metadata, versions, review submission, screenshots, TestFlight, provisioning, commerce, Game Center, reports, Xcode Cloud | Team Key with a role that permits the endpoint | The 356 upstream tool names plus eleven [native additions](#native-api-additions) |
| Provisioning tools (`create_bundle_id`, `create_profile`, `get_profile`, `delete_profile`) and `upload_build` | Team Key with a role that permits the endpoint | Additional tools when API credentials are configured |
| Apple crash and usage reports | Team Key; Admin to create the report request | `get_app_usage_report`, `get_app_crash_report`; [details](#apple-crash-and-usage-reports) |
| Manual iOS release: preview and confirm publication of an approved version | Team Key; macOS or Linux; persistent writable state | Additional `release_app_store_version` tool when API credentials are configured; [usage and recovery](docs/manual-release.md) |
| 5 Apple Notary API v2 tools: `submit_notarization`, `list_notarizations`, `get_notarization_status`, `get_notarization_log`, `staple_notarization` | Team Key; `staple_notarization` also needs macOS (`xcrun stapler`, `spctl`) | Uploads a `.dmg`/`.zip`/`.pkg` to Apple's S3 (SigV4, no JWT forwarded), optionally waits, and summarizes the developer log; see [Notarization](#notarization) |
| 21 session-backed tools: list apps, read versions/submissions/rejections, read and monitor Apple messages, send a reply, confirm or recover it, read and edit App Privacy | Reviewer session | 5 conversation/monitor, 5 status, 4 reply/recovery and 7 [App Privacy](#session-backed-app-privacy-tools) tools; reviewer-only mode needs no API key |

Not implemented: building/archiving/signing an Xcode project (an API `.p8` is not
a signing key), reply attachments, attachment download, automatic replies.

### Notarization

- `submit_notarization` hashes `file_path`, creates the submission, uploads to S3
  (multipart above 64 MiB, with abort on failure) and returns `submission_id`.
  With `wait: true` it polls (`timeout_seconds` 10-3600, `poll_interval_seconds`
  2-300) and attaches an issue summary for `Invalid` / `Rejected`. The submission
  create call is never retried; after a failure check `list_notarizations` before
  re-submitting.
- `list_notarizations` (optional `status`, `limit`), `get_notarization_status` and
  `get_notarization_log` only talk to Apple. The presigned log URL is never returned.
- `staple_notarization` runs `xcrun stapler staple`/`validate` and, unless
  `verify_gatekeeper: false`, `spctl` on a `.dmg`, `.pkg` or `.app`. macOS only.
- Local-file tools (`submit_notarization`, `staple_notarization`) are
  **disabled on HTTP** unless `ASC_NOTARY_ALLOWED_DIRS` (or
  `asc-mcp serve-http --notary-allowed-dirs`, which overrides the variable)
  lists absolute directories (`:`-separated; `;` on Windows). **stdio also
  honors `ASC_NOTARY_ALLOWED_DIRS`** when it is set (a malformed value fails at
  startup); only when it is unset does stdio run unrestricted. Artifacts must
  lie inside the listed directories, whose every component is opened without
  following symlinks. In unrestricted stdio mode intermediate directory
  symlinks in `file_path` *are* resolved (only the final component must not be
  a symlink). Symlinked artifacts and asc-mcp credential files (API key,
  reviewer/Developer cookies, `trust.json`, `overlay.json`,
  `shared-overlay.json` — including hardlinks on Unix via `(dev, ino)`
  matching; canonical path matching on non-Unix) are always refused.

### Reply safety

Replies use draft, then send, then GET read-back:

- Context checks first: app, submission, thread and the newest Apple message.
- A durable private record is written before each POST. An unfinished or unknown
  send (`delivery_unknown`) blocks every later send on that thread, even after a
  restart, until a person checks it in App Store Connect.
- No automatic reply, no POST replay. Delivery is claimed only after GET read-back.
- Status, reset and resume tools handle limited unsent-draft cases.

Tool-by-tool behaviour and recovery: [docs/rust-reviewer.md](docs/rust-reviewer.md),
[docs/rust-login.md](docs/rust-login.md).

### Native API additions

Eleven native tools bring the public catalogue to **367 tools**:

- `get_app_store_version_build` reads the selected build;
  `set_app_store_version_build` selects a processed, eligible build and returns
  `{"status":"success"}` on 204. Read back the selection before retrying.
- `create_screenshot_set` creates a display-specific set for a version
  localization; check `list_screenshot_sets` first, then `upload_app_screenshot`.
- `set_app_content_rights` records the confirmed publisher declaration.
- `get_app_info` reads one app info with optional `include` and `fields`;
  `update_app_info_categories` sets primary and optional secondary categories
  (IDs from `list_app_categories`).
- `list_app_price_schedule_prices` reads back `MANUAL` or `AUTOMATIC` prices.
- `get_app_usage_report` and `get_app_crash_report` read Apple analytics reports
  ([below](#apple-crash-and-usage-reports)).
- `add_builds_to_beta_group` additively links existing builds (`build_ids`,
  nonempty) to a TestFlight beta group, preserving existing membership, and
  returns `{"status":"success"}` on 204. Read back with `list_beta_groups`
  (include builds; embedded results may be partial) or `list_builds` filtered by
  `betaGroups` before retrying an uncertain write.
- `create_beta_build_notification` (`build_id`) notifies all assigned, eligible
  TestFlight testers; it does not guarantee delivery. It is non-idempotent and
  never retried. Only a 201 with a `buildBetaNotifications` resource is success;
  a malformed 2xx, timeout or transport failure is an uncertain outcome
  (reconcile with `get_build`/`list_builds`), while Apple 409/422/429/5xx errors
  keep bounded structured details.

Repairs to existing tools: `set_app_price_schedule` sends Apple `${price-N}`
inline IDs and requires non-empty `prices` (free uses the zero-price point).
`list_app_store_review_attachments` takes `review_detail_id` (legacy `version_id`
is an alias of that ID). `update_age_rating_declaration` accepts Apple's newer
typed fields and rejects unknown arguments, invalid enums and nulls.

Public API failures keep the HTTP status and bounded, sanitized Apple error
codes, titles, details and source pointers in text and structured content;
response bodies and headers are never echoed. If `submit_app_for_review` fails
after creating a draft, its error includes `submission_id`, `completed_steps`,
`failed_step`, `cause` and `outcome_unknown`; resume with
`add_review_submission_item` or `submit_review_submission` instead of creating
another draft. Writes are never retried automatically.

### Apple crash and usage reports

`get_app_usage_report` and `get_app_crash_report` read Apple's Analytics Reports
API (no SDK in your app) and return parsed sessions, crashes and unique-device
counts for an `app_id`, optional event `report_date` and `DAILY`/`WEEKLY`/`MONTHLY`
granularity. An `ONGOING` request must exist first: create it explicitly with
`create_analytics_report_request` using an Admin key, then allow 24–48 hours.
Reading never creates requests. Missing data is reported as pending or missing,
never as zero. Setup, result states, limits and TestFlight alternatives:
[docs/analytics-reports.md](docs/analytics-reports.md).

### Session-backed App Privacy tools

Apple's public API has no App Privacy questionnaire endpoint. With the reviewer
session, `get_app_privacy_details` reads the disclosure and publication state;
`declare_app_privacy_no_data` and `publish_app_privacy_no_data` require
`confirmation: "DATA_NOT_COLLECTED"`; `set_app_privacy_collection` and
`publish_app_privacy_collection` replace or publish a complete disclosure matrix
bound to a fresh `snapshot_digest`; `acknowledge_app_privacy_partial` and
`acknowledge_app_privacy_published_goal` are GET-only recovery tools. Each write
is sent once and verified by GET; a durable uncertain-write record blocks later
writes until a read confirms the state. These use private Iris routes without
Apple's compatibility guarantees. Details:
[docs/privacy-collection.md](docs/privacy-collection.md).

## Differences from upstream

| Area | Upstream `antisynthesis/asc-mcp` | This fork |
| --- | --- | --- |
| Official API | 356 tools | Same tool names plus eleven native additions (367); several Apple-schema repairs, unsupported arguments reported as errors, JSON text plus structured results |
| App Review conversations | Official submission/review-information tools only | Session-based status, rejection details, Apple messages, update monitoring, verified replies, App Privacy |
| Reviewer session | Not applicable (`.p8`/Key ID/Issuer ID only) | Native Apple login/import, private persisted cookies, optional Keychain renewal |
| Reply recovery | None | Durable attempt records, GET-only confirmation, explicit unsent-draft recovery |
| Implementation | Go; Docker, stdio, Streamable HTTP | Rust; same transports, nonroot distroless HTTP service, Compose helpers |

Retained names do not imply identical arguments or output; see the
[public API compatibility ledger](migration/public-api-coverage.md).

## Limits

- Reviewer tools use undocumented Apple Iris endpoints and may break without notice.
- Native login and reviewer reads were confirmed for this project on 2026-10-05, and
  one reply delivery on 2026-10-08. Other authentication paths remain unverified.
  Live official-API access is pending; offline tests do not prove Apple accepts writes.
- Reviewer tools see only the current session's provider and apps.
- Tool calls change production App Store Connect data when credentials permit.
- Never put keys, cookies or passwords in tool arguments or Git.

## Native development, CI and migration

Building without Docker, native `serve`/`serve-http` and CLI usage, CI,
deployment and migration verification are in [SETUP.md](SETUP.md).

## License

MIT. Original tool definitions and behaviour derive from the upstream Go project;
its licence is retained in [LICENSE](LICENSE).
