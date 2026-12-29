# Tool schemas and strict arguments

Covers gaps S2 (unknown arguments were dropped) and L2 (schemas under-described valid input) for the 367
catalogue tools.

## What a caller sees

- **Unknown arguments fail before any HTTP request.** Every catalogue schema has `additionalProperties: false`,
  including nested objects such as `filter`, `fields` and the entries of `prices`. The error names the key and
  either explains it, suggests the closest valid key, or lists the valid ones:

  ```text
  unknown argument "build_id" for update_app_store_version: use set_app_store_version_build to attach a build
  unknown key "bundle_id" in filter for list_apps; did you mean "bundleId"?
  ```

  Keys are shortened and escaped in errors. Values are never repeated.
- **Allowed values are listed.** Enums, `filter` keys and their values, `fields` resource types, `include` and
  `sort` come from Apple's OpenAPI document and are enforced. An optional argument may still be null or an empty
  string; both mean "not set", as before.
- **`fields` attribute names** are checked but not listed, because listing them would add about 67 KB.
- **Required filters.** `list_beta_app_review_submissions` needs `filter.build` and
  `list_customer_review_summarizations` needs `filter.platform`, unless `cursor` is given.

## Changed tools

| Tool | Change |
| --- | --- |
| `create_win_back_offer` | Sends the start date, the paid duration and the time since last subscribed, which Apple requires. These, `duration`, `offer_mode`, `period_count`, `priority` and `price_ids` are now required. Adds `end_date`, the wait between offers and the target plan. |
| `create_promoted_purchase` | Accepts `subscription_id`. Exactly one of it and `in_app_purchase_id` is required. |
| `create_app_availability`, `create_end_user_license_agreement` | `territory_ids` is required and must not be empty; omitting it sent a null relationship. |
| `create_encryption_declaration` | Requires Apple's four attributes and sends an explicit `false`. `uses_encryption`, `exempt` and `code_value` are gone: Apple's request does not have them. |
| `create_alternative_distribution_key` | Requires `public_key`; an empty key was always sent. |
| `update_sandbox_tester` | `interruptable` is sent as Apple's `interruptPurchases`. |
| `create_user_invitation`, `create_in_app_purchase` | An explicit `false` for `all_apps_visible` or `family_sharable` is sent. It was dropped before, and the default of `all_apps_visible` is true. |
| `update_age_rating_declaration` | Every current Apple attribute has an argument. Adds `dating_and_relationships` and `shared_location` (API 4.6.1). `seventeen_plus` is gone; use `age_rating_override_v2`. |
| `list_app_store_versions` | `filter`, `fields`, `include` and `cursor` work. `sort` is gone. |
| `list_perf_power_metrics` | The catalogue has only `app_id` and `filter`; `limit` was always sent although Apple does not define it. The reports module replaces this schema and handles the call, see [reports](reports.md). |
| `get_beta_build_usage_metrics` | `limit` is gone; every positive value was rejected. |
| `create_subscription_offer_code` | `duration_type`, `is_active` and `total_number_of_codes` are gone; they were never sent. |
| 56 other list tools | `sort`, `filter`, `include` or `fields` is gone where Apple's operation does not define it. |

The removed arguments had no effect, were always rejected, or are not in Apple's document. Passing one now
returns an error that says so.

## How it works

| File | Purpose |
| --- | --- |
| `src/catalog/generated.json` | Facts derived from `doc/references/apple-asc/openapi.oas.json`. Never edit it. |
| `src/catalog/overrides.json` | Reviewed exceptions, each with a `reason`. `enum_extra` adds values that Apple accepts but the bundled document lacks; a test fails once the document lists them. |
| `src/catalog/derive.rs` | The generator. Compiled for tests only, so the 7 MB document is not in the binary. |
| `src/catalog/schema.rs` | Applies overrides, then facts, to the exported catalogue. |
| `src/catalog/strict.rs` | Validation and suggestions. |
| `src/api_tools/recipe_repairs.json` | Reviewed changes to the captured request recipes, each with a `reason`. |

`build_request` compiles the untouched Go recipes and stays the compatibility baseline. `prepare_request`, which
every real call uses, validates strictly and compiles the repaired recipes.

- `catalog::validate_schema(tool, args)` checks any descriptor. Pass the final one, so that arguments added by a
  feature module are accepted.
- `catalog::validate(name, args)` does the same for a catalogue tool, including arguments added by
  `expansion::enhance`.
- `catalog::validate_request(name, args)` accepts only what the catalogue's own recipes can send. A feature
  argument that reaches it is an error rather than a dropped value.

## Updating

After replacing the bundled OpenAPI document or changing a recipe repair:

```sh
ASC_SCHEMA_WRITE=1 cargo test --lib catalog::derive
cargo test --lib catalog:: && cargo test --test schema_conformance --test schema_repairs
```

`ASC_SCHEMA_SPEC=/path/to/openapi.oas.json` derives from another copy, which is useful for comparing versions.

The tests fail when:

- `generated.json` is stale, or a published enum differs from it;
- a description names a constant that the enum refuses;
- an accepted call builds a body or query that Apple's document does not allow, including a missing required field;
- an advertised argument is never accepted, or does not change the request;
- an unknown argument reaches HTTP for any of the 367 tools.

## Output schemas

285 of the 588 tools listed with an API key declare `outputSchema`; 23 of the 39 in the `default` toolset do. It
describes `structuredContent` as the client receives it, after compaction, paging and trimming.

| Group | Declared shape |
| --- | --- |
| Public API reads (254) | `data` (a list, or one object or `null`), with `type` and `id` of each resource; lists also `next_cursor`. |
| Previewed writes | The preview, the result and Apple's error; the release tool's four states. |
| Plans and reports | `plan_metadata_update`, `apply_metadata_plan`, `set_subscription_prices`, sales, finance, analytics, usage, crash and performance reports. |
| Other workflows | Connection status, submission readiness, unanswered reviews, submission context, metadata snapshot, CI diagnosis and CI start. |

- **Deliberately loose.** Extra properties are always allowed, and Apple's attributes are not typed, because
  compact mode moves them beside `type` and `id`.
- **`anyOf` lists the shapes.** A result too large to trim field by field becomes `{preview, truncated,
  truncation}`, so no schema has a top-level `required`.
- **Errors validate too.** A client may check `structuredContent` even when `isError` is true. Apple's error is
  `{status, errors}` with an integer `status`, so `status` is `string` or `integer` and its success values are
  restricted per branch. `submit_app_for_review` also admits its partial-submission report.
- **Text results.** `output_mode`, `ASC_OUTPUT_MODE` and `ASC_OUTPUT_TEXT` never change which schema applies.
- **CLI and HTTP.** The `tools` command, stdio and HTTP list the same descriptors. `outputSchema` is sent for
  every protocol version; clients that predate it should ignore it.

The schemas are in `src/expansion/output_schema/`. `tests/output_schema*.rs` check them against rendered results
with a validator for the keywords used (there is no JSON Schema library among the dependencies).
`output_schema_reads` calls every document read against a mock that answers with the shape in Apple's bundled
document.

## Limits

- **Older bundled document.** It is version 4.4.1. Compared with 4.6.1, no enum or filter used here differs, but
  some newer `include` and `fields` names (for example `placements` and `retentionMessages`) are refused until the
  document is updated.
- **Win-back prices.** Apple's document describes an inline win-back price with only a type and an ID, so
  `create_win_back_offer` takes existing `price_ids`. Whether Apple accepts that has not been verified live.
- **Long enums.** The 233 territory codes are not listed for `update_sandbox_tester.territory` and
  `list_customer_reviews.filter.territory`, so they are not checked either.
- **"Exactly one of" rules** are in descriptions and errors, not in the schema, because several MCP clients reject
  a top-level `oneOf`.
- **Uploads and reports.** The ten upload and report tools and the two analytics report tools have strict keys,
  but the conformance tests do not build their requests. They also do not cover arguments added by feature modules.
- **Size.** Listing the allowed values grew the 367 descriptors from about 271 KB to 335 KB of compact JSON.
- **No `outputSchema`** for other writes (Apple's response passed through), uploads, reviewer-session, Developer
  Portal, Fastlane, notarization and `search_tools`, `list_perf_power_metrics`, `list_diagnostic_logs`,
  `get_game_center_matchmaking_metrics` and `get_in_app_purchase_offer_code_one_time_use_code_values`.
- **Not every outcome has a fixture.** For example `disable_bundle_id_capability`, the delete and revoke signing
  tools, a `partial` metadata apply and `permission_denied` analytics were written from the handlers. Nothing was
  checked against live Apple responses or an MCP SDK client's validator.
- **Listing size.** Output schemas add about 102 KB to the full listing and 8.5 KB to the `default` one, which is
  now 58.1 KB of the 60 KiB a test allows. A new default tool or a larger schema can exceed it.
