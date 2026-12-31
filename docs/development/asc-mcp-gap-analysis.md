# asc-mcp gap analysis

Audit of this repository at `48adecc` (version 0.2.1), 2026-12-24. It lists what is missing or unsafe for an LLM
that manages App Store Connect, in priority order.

**Method.** Source reading, the offline `asc-mcp tools` catalogue, and a comparison of request recipes with the
bundled Apple OpenAPI 4.4.1. No Apple request was made, no test suite was run, and no credential was read. "Not
verified live" marks conclusions that depend on Apple's behaviour.

**Naming.** Names in plain backticks exist in this checkout. Names marked **(new)**, and
arguments proposed under **Add**, are suggestions and do not exist here. Names in the right-hand column of D1
exist only in the other checkout.

## Summary

The public catalogue is broad (367 tools), and the reviewer, App Privacy, manual release and App Group writes
have strong safety design. The main problems are:

1. Most upload tools can read any file the server can read, on HTTP too.
2. Unknown arguments to catalogue tools are silently dropped, so a call can succeed without doing what the
   caller asked.
3. Sales and finance report tools do not return usable data.
4. The normal release path has dead ends: no way to create a preview set, set export compliance on a
   build, edit TestFlight review details, or remove a submission item.
5. The full catalogue is always sent, about 275 KB of JSON before native extras.
6. Subscriptions, signing assets and Bundle ID capabilities are mostly read-only.

| ID | Gap | Priority |
| --- | --- | --- |
| [S1](#s1-upload-tools-have-no-file-policy) | Upload tools have no file policy | P0 |
| [S2](#s2-unknown-arguments-are-silently-dropped) | Unknown arguments silently dropped | P0 |
| [R1](#r1-sales-and-finance-reports-are-unusable) | Sales and finance reports unusable | P0 |
| [D1](#d1-two-checkouts-have-diverged) | Two checkouts have diverged | P0 |
| [W1](#w1-release-path-dead-ends) | Release path dead ends | P1 |
| [W2](#w2-no-submission-readiness-check) | No submission readiness check | P1 |
| [T1](#t1-testflight-management) | TestFlight management | P1 |
| [L1](#l1-tool-discovery-is-too-large) | Tool discovery too large | P1 |
| [S3](#s3-outward-facing-writes-have-no-preview) | Outward-facing writes have no preview | P1 |
| [S4](#s4-no-read-only-mode-or-tool-allowlist) | No read-only mode or allowlist | P1 |
| [S5](#s5-sensitive-values-reach-the-model) | Sensitive values reach the model | P1 |
| [L2](#l2-schemas-under-describe-valid-input) | Schemas under-describe valid input | P1 |
| [P1](#p1-signing-and-bundle-id-capabilities) | Developer Portal: signing and Bundle ID capabilities | P1 |
| [C1](#c1-subscriptions-cannot-be-set-up) | Subscriptions cannot be set up | P1 |
| [A1](#a1-public-api-authentication) | Public API authentication | P2 |
| [L3](#l3-results-are-unbounded-and-duplicated) | Results unbounded and duplicated | P2 |
| [M1](#m1-store-metadata-and-merchandising) | Store metadata and merchandising | P2 |
| [V1](#v1-reviewer-workflow) | Reviewer workflow | P2 |
| [R2](#r2-other-reports-and-diagnostics) | Other reports and diagnostics | P2 |
| [X1](#x1-xcode-cloud) | Xcode Cloud | P3 |
| [G1](#g1-remaining-api-areas) | Remaining API areas | P3 |

P0: fix before relying on the server unattended. P1: blocks a common workflow or causes frequent LLM errors. P2:
useful, has a workaround. P3: on demand.

## Current surface

| Surface | Credential | Tools |
| --- | --- | --- |
| Public catalogue | Team API key | 367 (356 legacy names plus 11 native) |
| API extras | Team API key | `create_bundle_id`, `create_profile`, `get_profile`, `delete_profile`, `upload_build`, five notary tools, `release_app_store_version` and `cancel_app_store_version_release` (Unix) |
| Reviewer and App Privacy | Apple ID web session | 21 |
| Developer Portal | Reviewer or dedicated Apple ID session, opt-in | 7, plus `enable_increased_memory_limit` when a target is pinned |

Already solid, and worth reusing for the gaps below:

- Writes are never retried automatically; only GET is (`src/client.rs`).
- `release_app_store_version` uses preview, token, one POST and a durable guard.
- `reply_app_review_message` verifies delivery by read-back and blocks replays.
- Notary local-file tools have an allowed-directory policy and a credential denylist (`src/notary/policy.rs`,
  `src/notary/denylist.rs`).
- Public API errors are bounded and sanitized (`src/api_error.rs`).

## P0

### S1. Upload tools have no file policy

`load_body` in `src/uploads.rs` opens any `file_path` readable by the server. `src/protocol.rs` passes the
transport's file policy only to notary tools. Affected: `upload_build`, `upload_build_file`,
`upload_app_screenshot`, `upload_app_preview`, `upload_review_attachment`, `upload_background_asset_file` and
the three Game Center image uploads (`upload_game_center_leaderboard_set_image`,
`upload_game_center_activity_image`, `upload_game_center_challenge_image`).

An injected instruction, for example in a review message, could make a model attach the mounted `.p8` key or
session cookie to a review detail. The destination is limited to Apple storage, but the file then becomes
visible to the ASC team and App Review. Symlinks are followed.

**Add:** apply the notary policy and denylist to every `file_path`; make local paths disabled on HTTP by
default, with one shared setting for allowed directories.

**Accept when:**
- On HTTP with no configured directory, every tool above rejects `file_path` before any Apple request;
  `file_data_base64` still works.
- Paths outside allowed directories, symlinks and hardlinks to credential files are refused on both transports,
  with a mock server recording zero requests.

### S2. Unknown arguments are silently dropped

`catalog::validate` deliberately accepts unknown keys, as the Go server did. Only a short list of legacy
arguments and a few individual tools are checked. No legacy catalogue schema sets `additionalProperties: false`.
Realistic failures:

- `create_beta_group` with `is_internal_group: true` drops the flag and sends an ordinary group request, so the
  caller believes it asked for an internal group.
- `update_app_store_version` with `build_id` or `earliest_release_date` reports success for the fields it knows
  and never mentions the dropped one.

The second checkout (see D1) *does* accept `is_internal_group` and `build_id`, so a model moving between
deployments will hit this.

**Add:** reject unknown keys for every catalogue tool, name the key, and suggest the nearest valid one; publish
`additionalProperties: false`.

**Accept when:**
- A test loops over all 367 tools and asserts that an extra key fails with zero HTTP requests.
- Go compatibility fixtures still pass through `build_request`.
- `update_app_store_version` with `build_id` points to `set_app_store_version_build`.

### R1. Sales and finance reports are unusable

`get_sales_report` and `get_finance_report` return the first 1,000 bytes of the gzip body decoded as lossy text.
The model gets binary noise and no rows. The client also sends `Accept: application/json`, while Apple's schema
lists only `application/a-gzip` for both endpoints (effect not verified live). `get_sales_report` requires
`report_date`, which Apple's schema leaves optional, and does not expose `filter[version]`.

**Add:** bounded gunzip and TSV parsing, reusing `src/analytics/`; row limit, column selection, optional
grouping, and explicit truncation flags. Decide whether financial rows may be returned in full or as totals by
default.

**Accept when:**
- A gzip TSV fixture returns typed rows, column names, total row count and `truncated`.
- A corrupt or oversized archive is an error, never partial totals.
- Amounts in different currencies are never summed together.
- "No report for this date" is distinct from zero sales.

### D1. Two checkouts have diverged

The deployment checkout is based on `e6c49bd` with local changes including `src/storefront.rs`. Both report version 0.2.1, so the version does not
identify the feature set.

| Only here | Only in the other checkout (uncommitted) |
| --- | --- |
| Notary, usage and crash reports, App Privacy, native catalogue tools, structured API errors | `list_review_submission_items`, `update_review_submission_item` |
| `set_app_store_version_build` | `build_id` and `uses_idfa` on `update_app_store_version` |
| `update_app_info_categories` | `update_app_info`, which also sets subcategories |
| `set_app_content_rights` | `update_app`, which also sets primary locale and Bundle ID |
| File policy for notary tools | Internal-group and public-link-limit fields on `create_beta_group` |

Deployment check on 2026-12-24 with the same authentication settings and both Portal options enabled:
MCP `tools/list` returned 389 tools in the deployed image and 407 in the public build. They share 385 names.
The deployed image has four unique names and the public build has 22, including `add_builds_to_beta_group`.
Compare argument schemas too, since matching names can still accept different options.

**Add:** port the right-hand column, except the duplicate build argument; retire one checkout; expose the Git
commit in `serverInfo` and `asc-mcp version`.

**Accept when:** one source tree builds the deployed image, the connected server reports its commit, and each
right-hand item is ported or explicitly declined.

## P1

### W1. Release path dead ends

Each row stops a normal release or forces the user into the web UI.

| Existing tools | What is missing | Suggested addition |
| --- | --- | --- |
| `upload_app_preview`, `list_preview_sets` | Upload needs an existing set; nothing creates one | `create_preview_set` **(new)** |
| `create_screenshot_set`, `upload_app_screenshot`, `delete_screenshot` | No reorder and no set deletion | `reorder_screenshots`, `delete_screenshot_set` **(new)** |
| `create_encryption_declaration`, `assign_build_to_encryption_declaration` | Cannot set `usesNonExemptEncryption` on a build | `update_build` **(new)**, also covering `expired` |
| `create_app_store_version`, `update_app_store_version` | `release_type` can be `SCHEDULED`, but there is no `earliestReleaseDate` | Add `earliest_release_date` |
| `add_review_submission_item`, `get_review_submission` | No item removal or resolve in this checkout; items are readable only with `include: ["items"]` on `list_review_submissions` | Port the two item tools (D1) |
| `update_app_info_categories` | No subcategories | Add four subcategory arguments |
| `set_app_content_rights` | No primary locale or other app attributes | Port `update_app` (D1) |

**Accept when:** offline end-to-end tests go from an existing app and processed build to a submitted version,
with previews, export compliance and a scheduled date, using only MCP tools. Each new write is checked against
the bundled schema.

### W2. No submission readiness check

`submit_app_for_review` creates, attaches and submits without checking inputs. A model must combine many reads
and tends to learn problems one 409 at a time.

**Add:** `check_submission_readiness` **(new)**, read-only, taking `app_id` and `version_id`. It should report
`pass`, `fail` or `unknown` with a fixing tool for: build selected and processed, export compliance,
localizations complete, text length limits, screenshots per required display type, review contact and demo
account, age rating, categories, content rights, price, availability, privacy policy URL, attached commerce
items, and any open submission. App Privacy state needs a reviewer session; without one it must be `unknown`.

**Accept when:** each failure has a fixture; an unreadable item is `unknown`, never `pass`; the call sends only
GET requests; results name the target build and version.

### T1. TestFlight management

`create_beta_group`, `add_builds_to_beta_group`, `add_tester_to_group`, `invite_beta_tester`,
`create_beta_app_review_submission` and `create_beta_build_notification` cover the basic path. Missing:

| Gap | Why it matters | Suggested addition |
| --- | --- | --- |
| Beta App Review details | Contact and demo account for external testing; readable with `include` on `list_apps`, not writable | `get_beta_app_review_detail`, `update_beta_app_review_detail` **(new)** |
| Group update | Cannot rename a group, or change public link or feedback | `update_beta_group` **(new)** |
| Internal groups and link limits | `create_beta_group` lacks the fields | Port from D1 |
| Remove a tester from one group | The only removal, `remove_beta_tester`, deletes the tester entirely | `remove_testers_from_group` **(new)** |
| Remove a build from a group; expire a build | Cannot withdraw a bad build | `remove_builds_from_beta_group` **(new)**, `update_build` |
| Resend invitation, individual testers | Common support tasks | `resend_beta_invitation`, `set_build_individual_testers` **(new)** |
| Tester usage, public-link metrics, recruitment criteria | Only build-level `get_beta_build_usage_metrics` | Separate read tools |

`remove_beta_tester` needs a clearer description now, because a model asked to "remove someone from this group"
will choose it.

**Accept when:** group-level removal leaves the tester and other memberships in place in a mock; a build upload
can be followed through processing, compliance, group assignment, beta review and notification without the web
UI.

### L1. Tool discovery is too large

`tools/list` returns every tool in one response, without pagination. The 367-tool catalogue alone is about 275
KB, very roughly 70,000 tokens at four characters per token. Reviewer, Developer, provisioning and notary tools
add to that. Some clients defer schemas; others truncate or drop tools.

Related discovery problems:

- `asc-mcp tools` omits `create_bundle_id`, `create_profile`, `get_profile`, `delete_profile`, `upload_build`,
  `release_app_store_version` and all notary tools, even with API credentials (`src/main.rs` builds its own
  list).
- With no credentials at all, the public tools are listed but every call fails.
- Similar pairs do not explain the choice: `get_app_info` and `get_app_infos`; `get_app_versions` and
  `list_app_store_versions`; `list_review_submissions` and `get_app_review_status`; `list_customer_reviews` and
  `list_reviewer_threads`.
- Server `instructions` are one or two sentences, with no workflow or auth map.

**Add:** configurable toolsets (`release`, `testflight`, `commerce`, `gamecenter`, `reports`, `signing`,
`reviewer`, `portal`); a `search_tools` **(new)** tool that returns names, purposes and required credentials;
one shared catalogue function for server and CLI; longer `instructions`.

**Accept when:**
- A documented default toolset is under 60 KB, and "all" remains available.
- A test proves CLI and server list the same names for the same configuration.
- A disabled tool returns an error naming the toolset that enables it.
- A fixed set of natural-language tasks selects the expected tool in evaluation.

### S3. Outward-facing writes have no preview

Preview and confirmation exist only for `release_app_store_version`, App Groups, the memory limit and App
Privacy. These act at once, and most carry `destructiveHint: false`:

- `submit_app_for_review`, `submit_review_submission`
- `create_beta_build_notification`, `invite_beta_tester`
- `create_customer_review_response`, `create_user_invitation`
- `create_app_availability`, which posts a new territory availability set, and `set_app_price_schedule` (the
  latter is marked destructive)

**Add:** `dry_run` returning the resolved target, current state, proposed change and the exact request; a
short-lived token bound to it for the group above. Set `destructiveHint: true` on writes that replace state,
starting with `create_app_availability`.

**Accept when:** dry run sends only GETs; a changed target or expired token is refused; annotations for all
write tools (181 in the catalogue) are reviewed in a checked table. A token must be documented as proof of a
preview, not of approval.

### S4. No read-only mode or tool allowlist

The public API surface is all or nothing: the only way to hide it is to leave the API key out.
`ASC_REVIEWER_ONLY` enables the reviewer surface; despite its name it does not hide public tools when a key is
configured. Client annotations are hints, not enforcement. In addition, `cursor` accepts any `/v1/` or `/v2/`
URL on Apple's API host, so `list_apps` can read `/v1/users`. That bypasses per-tool client permissions,
although only for GET.

**Add:** `ASC_READ_ONLY`, allow and deny lists by tool or toolset, optional app-ID allowlist, and a cursor check
against the tool's own endpoint path.

**Accept when:** in read-only mode no write tool is listed, and calling one by name fails before HTTP; a cursor
for another path is rejected; an app allowlist fails closed when a resource's app cannot be determined.

### S5. Sensitive values reach the model

Public API responses are returned unmodified. Apple's schemas for these include sensitive fields:

- `get_app_store_review_detail`: `demoAccountPassword` and contact details.
- `get_profile`, `create_profile`, `list_profiles`: base64 profile content, which is also large.
- `list_analytics_report_segments`: presigned download URLs.
- `list_beta_testers`, `list_users`, `list_sandbox_testers`: personal data.

**Add:** redact passwords and presigned URLs by default; omit profile and certificate content unless
`include_content` is set, or write it to an allowed directory; provide a server-side secret reference for demo
passwords.

**Accept when:** fixtures with sentinel values show none in text or structured output by default, and update
responses are covered as well as reads.

### L2. Schemas under-describe valid input

- Of 1,337 catalogue properties, 29 have an `enum`. Values such as `release_type` or `submission_type` are prose
  or absent.
- `platform` has no enum in `create_app_store_version`, `submit_app_for_review`, `create_review_submission` and
  `create_app_store_version_experiment`.
- `filter`, `include`, `fields` and `sort` are generic; allowed keys are not listed, so
  a model cannot discover the `include` reads mentioned in this document. `list_perf_power_metrics`
  offers `cursor`, `limit`, `include`, `fields` and `sort`, but Apple's operation accepts only three filters.
- `list_app_store_versions` advertises five arguments that it always rejects.
- At `48adecc`, no tool declared an `outputSchema`. See [current coverage](../features/schema.md) for subsequent changes.
- `create_win_back_offer` never sends `startDate` or `customerEligibilityTimeSinceLastSubscribedInMonths`, both
  required by the bundled schema, and fixes the paid-duration field to `0`. It is expected to fail (not verified
  live).
- `create_promoted_purchase` cannot target a subscription.
- `create_app_availability` treats `territory_ids` as optional, but omitting it sends a null relationship that
  the bundled schema does not allow.

**Add:** generate enums, required fields and filter keys from the bundled OpenAPI, with a reviewed override
file; fix the last three tools.

**Accept when:** CI fails if a POST or PATCH tool can omit a schema-required field, if an advertised argument is
always rejected, or if an enum differs from OpenAPI.

### P1. Signing and Bundle ID capabilities

Available: `list_bundle_ids`, `get_bundle_id`, `create_bundle_id`, `list_certificates`, `list_devices`,
`register_device`, `list_profiles`, `get_profile`, `create_profile`, `delete_profile`. Missing:

- **Capabilities through the official API.** No tool enables or disables them, and they are
  readable only with `include: ["bundleIdCapabilities"]` on `list_bundle_ids`. `associate_app_group` requires App Groups to be enabled already, so a new App ID cannot be completed. `APP_GROUPS`,
  `PUSH_NOTIFICATIONS`, `ICLOUD` and others are in Apple's `CapabilityType`; `INCREASED_MEMORY_LIMIT` is not in
  the bundled version, which is why that tool uses the Portal.
- **Certificates:** no create from CSR, get or revoke.
- **Bundle IDs and devices:** no rename or delete for Bundle IDs; no rename or disable for devices.
- **Merchant IDs and Pass Type IDs:** none.
- **Portal only:** iCloud container and App Group assignment beyond the additive `associate_app_group`; no App
  Group removal.

**Add:** `list_bundle_id_capabilities`, `enable_bundle_id_capability`, `disable_bundle_id_capability`,
`create_certificate`, `revoke_certificate`, `update_device` **(new)**. Prefer the official API; keep the Portal
for what it alone supports.

**Accept when:** a mock flow creates a Bundle ID, enables App Groups, associates a group and creates a profile.
Capability changes warn that existing profiles may become invalid. Private keys are never generated in, or
returned through, MCP. Revocation needs preview and confirmation.

### C1. Subscriptions cannot be set up

`list_subscription_groups`, `list_subscriptions` and `get_subscription` are read tools. Versions, localizations,
images, plan availability and offer codes can be written, but not the subscription itself. Missing: create,
update and delete for groups and subscriptions; prices; introductory and promotional offers; grace period;
review screenshots for subscriptions and in-app purchases; custom and one-time codes for subscription offers
(the in-app purchase equivalents exist).
Existing prices and offers are readable only with `include` on `list_subscriptions`.

**Add:** group and subscription CRUD, `set_subscription_prices` with a preview,
`upload_subscription_review_screenshot` and `upload_in_app_purchase_review_screenshot` **(new)**, then offers.

**Accept when:** a mock flow creates a group, subscription, localization, price and review screenshot, then
attaches the version with `add_review_submission_item`. Price previews show territory, currency, old and new
price, and whether existing subscribers keep their price.

## P2 and P3

### A1. Public API authentication

- Only issuer-based Team Keys work; Individual Keys do not.
- One key and one team per process. No profiles for several teams.
- No public API status tool. `get_review_connection_status` only says whether a key is *configured*, and exists
  only with the reviewer surface. `validate` is local. A model cannot tell a bad key, missing role or missing
  agreement apart without trial calls.
- Reviewer renewal still needs a person when Apple asks for verification. This is intended; MCP login should not
  be added.

**Add:** `get_api_connection_status` **(new)** with bounded GET probes; Individual Key support; named profiles
with an explicit selection and no silent default.

**Accept when:** 401, 403 and network failure give distinct codes and a next step; no key ID, issuer or token
appears in output; writes name the profile used.

### L3. Results are unbounded and duplicated

Structured results are also serialized into the text content, so clients that read both pay twice. Public list
results have no output limit below the 64 MiB response cap; `list_apps`, for example, defaults to 50 raw
JSON:API records. `cursor` descriptions mention a "Next cursor" that is actually Apple's `links.next`. HTTP
ignores `notifications/cancelled`, and long uploads and notarization give no progress.

**Add:** a compact output mode, a result size limit with explicit truncation, a top-level `next_cursor`, and
progress for long calls.

**Accept when:** no default call exceeds a documented size, truncation is always flagged, and paging continues
without loss or duplicates.

### M1. Store metadata and merchandising

Per-locale edits work through `update_version_localization` and `update_app_info_localization`, one locale at a
time. Missing: bulk read and diff across locales, local length checks, and copying from a previous version.
Several parents can be created without their content:

- `create_app_custom_product_page`: no version or localization writes; versions are readable with
  `include` on `list_app_custom_product_pages`.
- `create_app_event`: no localizations, media or territory schedule.
- `create_app_store_version_experiment`: no treatment or treatment-localization writes.
- App Clips are read-only. Nominations have no tools; search keywords are readable with `include` on
  `list_version_localizations` but not writable.

**Add:** `get_metadata_snapshot`, `plan_metadata_update` and `apply_metadata_plan` **(new)**, then
child-resource tools.

**Accept when:** the plan shows old and new text per field, reports length violations before HTTP, refuses to
apply over changed remote text, and reports partial success per locale without retrying.

### V1. Reviewer workflow

The session-backed set is the most complete area: `get_app_rejection_details`, `list_reviewer_threads`,
`get_reviewer_messages`, `reply_app_review_message`, `get_app_review_reply_status` and recovery tools. Remaining
gaps:

- Attachments are listed but cannot be downloaded or sent.
- `check_reviewer_updates` watches one app set by `ASC_REVIEW_APP_ID`.
- No tool links a rejection to its guideline, submission items, build and the fixing tools in one response.
- An unknown or expired reply state needs manual file handling; there is no audited operator CLI for it.
- Private Iris routes can change without notice; there is no drift check.
- Public customer reviews can be answered but have no unanswered-review view.

**Add:** `download_review_attachment` (allowed directory only), per-app monitoring and
`get_rejection_action_plan` **(new)**; an operator-only reconcile command.

**Accept when:** attachment names and contents are treated as untrusted, types and sizes are bounded, monitor
state is separate per app, and reconcile never sends or marks a message delivered without evidence.

### R2. Other reports and diagnostics

`get_app_usage_report` and `get_app_crash_report` parse two Analytics reports. Others, such as downloads,
discovery and commerce, end at `list_analytics_report_segments`, whose URLs the model may be unable to fetch.
`list_diagnostic_signatures`, `list_diagnostic_logs` and `list_perf_power_metrics` return raw data; the last
expects Apple's Xcode metrics media type (negotiation not verified live).

**Add:** `get_analytics_report` **(new)** for a chosen report name, with the existing bounds, checksum and date
rules; a build-over-build regression summary.

**Accept when:** pending, missing, privacy-thresholded and zero stay distinct, and unique-device counts are
never summed.

### X1. Xcode Cloud

`start_ci_build_run` accepts only `workflow_id`: no branch, tag, pull request, rebuild or clean option.
`get_ci_build_run` reports a run, but actions, issues, test results and artifacts have no tools, so a model can
see a failure but not its cause. Workflow editing and repository lookup are also missing.

**Accept when:** a failed fixture run yields its failing action, issues and tests in one bounded read, and
starting a run echoes the resolved branch or commit.

### G1. Remaining API areas

Game Center leaderboard and achievement localizations, their images, matchmaking and groups; per-user visible
apps on `update_user` and `create_user_invitation`; background asset versions in `add_review_submission_item`;
alternative distribution domains and packages; routing and marketplace extras. Add these on demand, generated
from OpenAPI.

## Not App Store Connect gaps

Building, archiving and signing need Xcode, not this API. Agreements, tax and banking, and first app-record
creation have no operation in the bundled public schema. Do not automate them through private routes by default.
App Privacy is session-only for the same reason and already has guarded tools.

## Suggested order

1. S1, S2, R1, D1. Small, independent, and they remove silent failures.
2. W1, T1, then W2, which depends on their reads.
3. L1, S4, L2. Generate schemas before adding more tools.
4. S3, S5, P1, C1.
5. P2 items, then P3 on demand.

Prefer workflow tools over one tool per endpoint: raw endpoint coverage is a poor goal, because many uncovered
routes duplicate data available through filters.

## Limitations

- OpenAPI 4.4.1 is the bundled copy; Apple's current version was not checked.
- Role, account state, agreements and regional rules were not tested.
- Private Iris and Developer Portal behaviour was read from code and docs only.
- Tool-selection quality is reasoned from schemas, not measured with a model.
- The catalogue size excludes API extras, reviewer and Developer tools; the token figure is an estimate.
- Runtime counts are a deployment snapshot. They do not verify each operation against Apple.
- This file is not in the `doc-paths` allowlist in `.github/workflows/integration.yaml`, so a pull request with
  it runs full CI.
