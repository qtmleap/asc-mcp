# asc-mcp — App Store Connect MCP

A general-purpose MCP server for Apple App Store Connect: app metadata, builds,
submissions, TestFlight and the other official API areas, plus **App Review
conversations** from the same MCP client.

This fork extends [antisynthesis/asc-mcp](https://github.com/antisynthesis/asc-mcp).
Its differentiator is a persisted reviewer session: sign in once, then read App
Review status and Apple's messages, and send an explicit, read-back-verified
reply across server restarts. These are App Review conversations, not public App
Store customer reviews. The server is a Rust binary built inside the Docker image.

**LLMs operating this server: read the [LLM operator guide](docs/llm-guide.md) first.**

Upgrading an existing client? Check the [argument and workflow changes](docs/features/migration.md) before making writes.

## What it can do

| Area | You can | Needs |
| --- | --- | --- |
| **App Store release** | Create and schedule versions, select a build, [check readiness](docs/features/readiness.md), submit for review, manage submission items, [release an approved version or cancel its pending release](docs/manual-release.md), phased release | API key |
| **Store page** | [Edit text in many locales](docs/features/metadata.md) with a plan and diff, screenshots, app previews, custom product pages, experiments, in-app events, App Clips, nominations | API key |
| **TestFlight** | Upload builds, [manage groups and testers](docs/features/beta.md), export compliance, beta review, expire a build, feedback and usage | API key |
| **App Review conversations** | [Read rejections and Apple's messages](docs/rust-reviewer.md), [monitor apps, download attachments, get an action plan](docs/features/reviews.md), send a verified reply | Reviewer session |
| **App Privacy** | [Read, edit and publish](docs/privacy-collection.md) the privacy questionnaire | Reviewer session |
| **Customer reviews** | List unanswered reviews and respond | API key |
| **Prices and commerce** | App prices and availability, in-app purchases, [subscriptions, offers and offer codes](docs/features/commerce.md) | API key |
| **Signing** | [Certificates from a CSR, Bundle IDs and capabilities](docs/features/signing.md), devices, profiles, Merchant and Pass Type IDs | API key |
| **Fastlane match** (opt-in) | [Check status and install](docs/features/match.md) existing certificates and profiles from a match Git repository, readonly | Native macOS server over stdio; no API key |
| **App Groups, Increased Memory Limit** (opt-in, experimental) | [Create and associate App Groups](docs/developer-portal.md), enable the capability on one pinned App ID | Apple ID session |
| **Notarization** | [Submit, track and staple](#notarization) macOS software | API key; stapling needs macOS |
| **Reports** | [Sales, finance, analytics](docs/features/reports.md), crashes, usage, performance regressions | API key with a suitable role |
| **Xcode Cloud** | [Start builds, diagnose failures](docs/features/diagnostics.md), edit workflows | API key |
| **Other areas** | Game Center, users and invitations, webhooks, alternative distribution | API key |

It cannot build, archive or sign an Xcode project, create the first app record, accept
agreements, handle tax and banking, attach files to App Review replies, or reply on its own.

This table describes the source in this repository, not a deployed server. A running server
offers only what its own `tools/list` returns, and an older image has fewer tools. The two
Fastlane match tools appear only on a configured Mac over stdio. Most of the newer tools have
been tested offline only, not against Apple.

### Example workflows

Ask your MCP client in plain language. The [operator guide](docs/llm-guide.md) has the exact calls.

| Goal | Main tools, in order |
| --- | --- |
| Ship an update | `create_app_store_version` → `set_app_store_version_build` → `plan_metadata_update` → `apply_metadata_plan` → `check_submission_readiness` → `submit_app_for_review` |
| Send a build to testers | `upload_build` → `update_build` (export compliance) → `add_builds_to_beta_group` → `create_beta_build_notification` |
| Answer a rejection | `get_rejection_action_plan` → `get_reviewer_messages` → `reply_app_review_message` → `get_app_review_reply_status` |
| Set up a new App ID | `create_bundle_id` → `enable_bundle_id_capability` → `associate_app_group` → `create_profile` |
| Install existing signing assets on a Mac | `get_fastlane_match_status` → `sync_fastlane_match` |
| Find out why a cloud build failed | `list_ci_build_runs` → `diagnose_ci_build_run` |

Writes that reach customers, testers or App Review, and the most destructive signing changes,
return a preview first and need its token to run. **Other writes take effect immediately.**
See [write previews](docs/features/safety.md).

### Fastlane match

Two opt-in tools, `get_fastlane_match_status` and `sync_fastlane_match`, install certificates
and profiles that already exist in your match repository. They do not use the App Store Connect
API key.

| Supported | Not supported |
| --- | --- |
| A native macOS server over **stdio** (`asc-mcp serve`) | Docker, Linux, or any HTTP connection |
| Match **Git** storage | Other match storage |
| **Readonly** sync | Issuing or renewing certificates or profiles through match, `--force`, `nuke` |

Set these in the environment of the [native server](SETUP.md) on that Mac, then restart it:

```dotenv
ASC_FASTLANE_MATCH_ENABLED=true
ASC_FASTLANE_MATCH_MATCHFILE=/absolute/path/fastlane/Matchfile
```

- **Readonly protects the repository, not the Mac.** A sync still installs certificates in the
  Keychain and profiles on disk, so `ASC_READ_ONLY=true` blocks it.
- **The `Matchfile` is Ruby code that runs with access to your match secrets.** Never let an
  agent or an untrusted user write to it.
- Secrets such as `MATCH_PASSWORD` stay in the server's environment. They are never tool arguments.

Fastlane version, optional settings and errors: [Fastlane match guide](docs/features/match.md).

## Install and configure

The following sections build, start, validate and manage the MCP server with Docker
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
- App Manager does not cover every public API tool. Finance, user and provisioning areas
  follow Apple's role table. For financial-report-only use, choose Finance access;
  Admin also permits it but grants broader permissions. Apple's web-report roles
  are Account Holder, Admin and Finance;
  see [financial-report permissions](https://developer.apple.com/help/app-store-connect/getting-paid/download-financial-reports/).
- Only roles of the Apple Account that signs in matter for the separate reviewer
  session; see below.
- These steps use a **Team Key**. Individual Keys also work with
  `ASC_KEY_TYPE=individual`, but Apple does not allow them for provisioning, sales and
  finance reports, or notarization. For several teams, set `ASC_PROFILES_PATH` and select a named profile with `ASC_PROFILE`. See
  [API authentication](docs/features/auth.md).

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
or `get_api_connection_status` to verify an actual API read. For reviewer-only use, complete login below and
call `get_review_connection_status` instead.

The helper handles all mounts. The image is distroless and nonroot with a
read-only root filesystem; credentials are mounted read-only and never baked in.
Details: [docs/docker-sidecar.md](docs/docker-sidecar.md).

After changing credentials or `runtime.env`, recreate the service with
`./script/docker/compose.sh standalone up -d --force-recreate asc-mcp`.

### 4. Use and manage the container

Your MCP client's `tools/list` shows what the server offers. This offline command prints the
same list for the container's settings (images built from older source print a partial list):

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

### Restrict what an agent can do

By default every tool that the configured credentials support is listed, which is a large
catalogue. Add these optional settings to `runtime.env` and recreate the service. A malformed
value in one of the first five settings stops startup.

| Setting | Effect |
| --- | --- |
| `ASC_READ_ONLY=true` | Hides and refuses every tool that changes state |
| `ASC_TOOLSETS=default` | Offers only the listed toolsets, comma-separated |
| `ASC_TOOLS_ALLOW` | Adds tools or toolsets to `ASC_TOOLSETS`. Set alone, it is the complete list of what is offered |
| `ASC_TOOLS_DENY` | Removes tools or toolsets; always wins |
| `ASC_APP_ALLOWLIST=1000000001` | Allows only these app IDs. Any call whose app cannot be determined is refused. This **rules out whole areas**, such as signing, sales and finance reports, most subscription tools and account-wide data; see [the list](docs/features/discovery.md#app-allowlist) |
| `ASC_NOTARY_ALLOWED_DIRS` | Absolute directories for `file_path` uploads, notarization and saved attachments. Over HTTP, local paths are off without it. Docker defaults to the container's `/tmp`, which [`mcp.sh`](docs/features/uploads.md#docker) fills for you. Never list the credentials or state directory |
| `ASC_REDACT_PERSONAL_DATA=true` | Also masks names, emails, phone numbers and device IDs in results. Any value other than `true` or `1` leaves it off |

Toolsets: `core`, `release`, `metadata`, `testflight`, `commerce`, `gamecenter`, `reports`,
`signing`, `ci`, `admin`, `reviewer`, `portal`, plus `default` (a routine release with
TestFlight) and `all`. When a read-only, toolset, allow, deny or app setting is present,
`search_tools` helps a client find tools, including disabled ones.

Passwords, signed URLs and profile content are redacted by default, and results are limited in
size; see [output](docs/features/output.md). More: [toolsets and policy](docs/features/discovery.md),
[local files](docs/features/uploads.md),
[HTTP transport](docs/features/http.md).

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
it. Pass `standalone` explicitly. Compose waits up to 30 seconds for the macOS
renewal agent when a session expires. Without that agent (including on Linux),
set `ASC_REVIEW_RENEWAL_WAIT_SECS=0` in `runtime.env` and recreate the service with
`./script/docker/compose.sh standalone up -d --force-recreate asc-mcp`
([details](docs/docker-sidecar.md#log-in-or-renew-the-reviewer-session)).

## Slack and Discord notifications (optional)

The HTTP server (`serve-http`, including the Docker service) can poll App Store Connect and post
review, build and TestFlight changes to a Slack or Discord incoming webhook. stdio `serve` does not.
It stays off until you set `ASC_NOTIFY_SLACK_WEBHOOK_URL` or `ASC_NOTIFY_DISCORD_WEBHOOK_URL`, and
the first successful poll sends nothing.

To choose which status changes to receive, set `ASC_NOTIFY_CONFIG_PATH` to a YAML file and
restart `serve-http`. Each list replaces the event preset for that category. For example:

```yaml
notifications:
  testflight:
    statuses: [IN_BETA_TESTING, BETA_REJECTED]
  app_store:
    statuses: [IN_REVIEW, READY_FOR_DISTRIBUTION, REJECTED]
```

TestFlight build expiry is off even with `ASC_NOTIFY_EVENTS=all`. Add `EXPIRED` to the
TestFlight list to enable it. Use `statuses: []` to mute a category. See the
[sample YAML](config/notifications.sample.yaml) for per-app overrides and the
[notification guide](docs/notifications.md) for Docker setup and reviewer message settings.

## Optional: shared LocalGPT stack

To run beside an existing LocalGPT checkout (sibling `../local-gpt` or
`LOCALGPT_DIR`), use the `stack` mode. Both modes share the same private
credentials.

```sh
./script/docker/compose.sh stack
codex mcp add asc-review -- "$PWD/script/docker/mcp.sh"
```

`mcp.sh` is a stdio bridge to the already-running container, in either mode. It needs
Python 3, and `ASC_MCP_CONTAINER` if several `asc-mcp` containers run. Use it instead of
HTTP or a plain `docker exec` to upload local files: it copies each `file_path` into the
container for that call ([details](docs/features/uploads.md#docker)). Containers on the
stack reach the service at `http://asc-mcp:8080/mcp`.

## Feature details

The public API catalogue has 367 tools: the 356 upstream names plus eleven
[native additions](#native-api-additions). With an API key the server adds upload, provisioning,
notary and release tools and the feature tools linked from
[What it can do](#what-it-can-do). Reviewer, Developer Portal and match tools are separate.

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
- Local-file tools (`submit_notarization`, `staple_notarization` and every upload tool
  with `file_path`) are **disabled on HTTP** unless `ASC_NOTARY_ALLOWED_DIRS` (or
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
- `create_beta_build_notification` (`build_id`) previews first, then notifies all
  assigned, eligible TestFlight testers; it does not guarantee delivery. It is non-idempotent and
  never retried. Only a 201 with a `buildBetaNotifications` resource is success;
  a malformed 2xx, timeout or transport failure is an uncertain outcome
  (reconcile with `get_build`/`list_builds`), while Apple 409/422/429/5xx errors
  keep bounded structured details.

Repairs to existing tools: `set_app_price_schedule` sends Apple `${price-N}`
inline IDs and requires non-empty `prices` (free uses the zero-price point).
`list_app_store_review_attachments` takes `review_detail_id` (legacy `version_id`
is an alias of that ID). `update_age_rating_declaration` accepts Apple's newer
typed fields and rejects unknown arguments, invalid enums and nulls.

**Behaviour changes for existing clients:** eight tools that used to write at once, including
`submit_app_for_review` and `set_app_price_schedule`, now return a
[preview first](docs/features/safety.md). Unknown arguments are errors instead of being
ignored. `get_sales_report` and `get_finance_report` return typed rows.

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
| Official API | 356 tools | Same tool names plus eleven native additions (367) and further [feature tools](#what-it-can-do); several Apple-schema repairs, unsupported arguments reported as errors, JSON text plus structured results |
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
- Previews reduce mistakes but do not prove human approval. Most writes have no preview.
- Restrictions and redaction are applied by this server. They do not narrow the API key's role
  at Apple.
- Reviewer tools see only the current session's provider and apps.
- Tool calls change production App Store Connect data when credentials permit.
- Never put keys, cookies or passwords in tool arguments or Git.

## Native development, CI and migration

Building without Docker, native `serve`/`serve-http` and CLI usage, CI,
deployment and migration verification are in [SETUP.md](SETUP.md).

## License

MIT. Original tool definitions and behaviour derive from the upstream Go project;
its licence is retained in [LICENSE](LICENSE).
