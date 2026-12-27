# Migrating from the previous stdio server

For scripts and LLM agents written against the previous `tools/list`. It comes from an offline comparison of two
captured lists with [verify-parity.py](../../script/verify-parity.py): 367 tools before and after, none removed or
renamed, and 112 entries marked `BREAKING`. Nothing was run against Apple.

The script looks only at removed and newly required arguments. **Some changes it calls notes, or cannot see, also
break callers.** Read sections 1 to 3 even if you use none of the tools in the later sections.

The new server's `tools/list` is authoritative. Do not reuse cached schemas.

## Checklist

1. Add the confirmation step to the [eight guarded tools](#1-writes-that-now-preview-first). Without it they
   **write nothing**.
2. Send only arguments that are in the schema. [Unknown ones now fail](#2-strict-arguments).
3. Stop assuming complete or unredacted results. See [results](#3-results-and-access).
4. Add the [newly required arguments](#4-newly-required-arguments).
5. Delete [removed arguments](#5-removed-arguments).
6. Check constants against the [allowed values](#7-allowed-values).

| Class | Effect on an unchanged call | Section |
| --- | --- | --- |
| Preview by default | Succeeds but does not write | 1 |
| Strict arguments | Fails before HTTP if it sends an unknown key | 2 |
| Result size, redaction, report shape | Succeeds with a different result | 3 |
| Newly required | Fails | 4 |
| Removed | Fails | 5 |
| Intentional fixes | Sends something different to Apple | 6 |
| Narrowed values | Fails for values outside the list | 7, 8 |
| Additions | None | 9 |

## 1. Writes that now preview first

`dry_run` defaults to `true` on these tools:

| Tool | Writes when confirmed |
| --- | --- |
| `submit_app_for_review` | Submits a version to App Review |
| `submit_review_submission` | Submits an existing review submission |
| `create_beta_build_notification` | Notifies testers |
| `invite_beta_tester` | Invites a tester |
| `create_customer_review_response` | Publishes or replaces a response |
| `create_user_invitation` | Invites a team member |
| `create_app_availability` | Sets territory availability |
| `set_app_price_schedule` | Replaces the price schedule |

```json
{"review_id": "REVIEW_ID", "response_body": "Fixed in 2.0"}
{"review_id": "REVIEW_ID", "response_body": "Fixed in 2.0", "dry_run": false, "confirmation_token": "TOKEN"}
```

The first call sends only GET requests and returns `write_performed: false`. Check `target`, `current_state`,
`proposed_change`, `requests` and `warnings`, then repeat **the same arguments** with `dry_run: false` and the
token. The token works once, expires after 15 minutes and is refused if the arguments or remote state changed.
A token proves that a preview was made, **not that a person approved it**. An agent should get that approval
itself. Details: [write previews](safety.md).

`release_app_store_version` keeps [its own confirmation](../manual-release.md). Every other write tool in this
list still **writes immediately**.

`destructiveHint` changed from `false` to `true` on 15 tools, so clients may now prompt for them: the guarded
tools except `set_app_price_schedule`, plus `set_app_store_version_build`, `set_app_content_rights`,
`update_app_info_categories`, `create_end_user_license_agreement`, `create_beta_app_review_submission`,
`register_device`, `submit_game_center_player_achievement` and `submit_game_center_leaderboard_entry`.
Annotations are hints and enforce nothing.

## 2. Strict arguments

- Unknown arguments used to be dropped. Every tool now rejects them, including unknown keys inside `filter`,
  `fields` and `prices` entries.
- `filter` keys, `sort`, `include`, `fields` resource types and many constants are [checked](#8-filter-sort-and-include).
- `build_id` on `update_app_store_version` fails. Use `set_app_store_version_build`.
- `cursor` must be the `next_cursor` (or `links.next`) returned by the same tool with the same IDs.
- Two list tools need a filter unless `cursor` is given:

```json
{"filter": {"build": ["BUILD_ID"]}}
{"filter": {"platform": ["IOS"]}}
```

The first is for `list_beta_app_review_submissions`, the second for `list_customer_review_summarizations`.

## 3. Results and access

### Defaults that change what you get back

| Behaviour | Default | To change it |
| --- | --- | --- |
| Result size | `structuredContent` at most 40,000 bytes; may be cut | `ASC_OUTPUT_MAX_BYTES`; follow `next_cursor`, or `next_offset` for tables |
| Passwords, secrets, private keys | Redacted | No opt-out |
| Signed download and upload URLs | Redacted | `include_signed_urls: true` where offered |
| `profileContent`, `certificateContent` anywhere | Omitted | `include_content: true` where offered |
| Names, emails, phone numbers, UDIDs | Shown | `ASC_REDACT_PERSONAL_DATA=true` masks them |
| JSON shape | `full` | `output_mode: "compact"` or `ASC_OUTPUT_MODE=compact` |

Check `truncated` before treating a list as complete. Never write a redaction placeholder back; it is rejected.
See [output](output.md).

`get_sales_report` and `get_finance_report` now return typed rows: `column_names`, `rows`, `total_row_count`,
`truncated`. **Only 100 rows are returned by default.** Use `limit` (at most 2000), `offset` and `next_offset`, or
`sum_columns` for totals over every row. `status: "no_report"` is not zero sales. See [reports](reports.md).

### Local files in upload tools

`upload_build_file`, `upload_app_screenshot`, `upload_app_preview`, `upload_review_attachment` and the other upload
tools now follow one [file policy](uploads.md). Over stdio, a server that sets `ASC_NOTARY_ALLOWED_DIRS` now limits
`file_path` to those directories, and asc-mcp's own credential files are always refused. Over HTTP, `file_path` is
refused unless the directories are set. `file_data_base64` still works.

### Access settings are opt-in

**The server is not read-only by default.** With these unset, every tool the configured credentials support is
listed and can write. Operators who want limits must set them:

| Setting | Effect |
| --- | --- |
| `ASC_READ_ONLY=true` | Hides and refuses every tool not marked read-only, including previews of writes |
| `ASC_TOOLSETS`, `ASC_TOOLS_ALLOW`, `ASC_TOOLS_DENY` | Narrow the tools offered |
| `ASC_APP_ALLOWLIST` | Refuses calls outside these app IDs, or whose app cannot be determined |

See [discovery and access policy](discovery.md).

## 4. Newly required arguments

| Tool | Now required | What to pass |
| --- | --- | --- |
| `create_alternative_distribution_key` | `public_key` | PEM public key. Never a private key |
| `create_app_availability` | `territory_ids` | Non-empty list from `list_territories`. Also [guarded](#1-writes-that-now-preview-first) |
| `create_end_user_license_agreement` | `territory_ids` | Non-empty list from `list_territories` |
| `create_encryption_declaration` | `app_description` | How the app uses encryption |
| `create_encryption_declaration` | `contains_proprietary_cryptography` | Boolean |
| `create_encryption_declaration` | `contains_third_party_cryptography` | Boolean |
| `create_encryption_declaration` | `available_on_french_store` | Boolean |
| `create_win_back_offer` | `duration` | See [allowed values](#7-allowed-values) |
| `create_win_back_offer` | `offer_mode` | See [allowed values](#7-allowed-values) |
| `create_win_back_offer` | `period_count` | Integer |
| `create_win_back_offer` | `priority` | `HIGH` or `NORMAL` |
| `create_win_back_offer` | `price_ids` | At least one existing `winBackOfferPrices` ID |
| `create_win_back_offer` | `start_date` | `YYYY-MM-DD` |
| `create_win_back_offer` | `customer_eligibility_paid_subscription_duration_in_months` | Integer |
| `create_win_back_offer` | `customer_eligibility_time_since_last_subscribed_in_months` | `{"minimum": 1, "maximum": 6}` |

Ask the app owner for encryption answers, offer terms and territories. Do not guess them. The numbers above only
show the shape.

`create_win_back_offer` may be hard to use for a first offer: it takes existing price IDs, and no tool creates them.
`list_win_back_offers` with `include: ["prices"]` shows those of existing offers. Whether Apple accepts them has
not been verified.

## 5. Removed arguments

These had no effect, were always rejected, or are not in Apple's API document.

### Arguments with a specific replacement

| Tool | Removed | Instead |
| --- | --- | --- |
| `create_encryption_declaration` | `uses_encryption`, `exempt`, `code_value` | The four required fields above. No one-to-one mapping |
| `create_subscription_offer_code` | `duration_type` | Delete it; it was never sent. `duration` and `number_of_periods` set the length |
| `create_subscription_offer_code` | `is_active` | Delete it; it was never sent |
| `create_subscription_offer_code` | `total_number_of_codes` | Delete it; it was never sent. Set `number_of_codes` when creating codes, see below |
| `update_age_rating_declaration` | `seventeen_plus` | `age_rating_override_v2`. There is no 17+ value; ask the owner which to use |
| `get_beta_build_usage_metrics` | `limit` | Omit it |

Codes are created with `create_subscription_offer_code_custom_code` or
`create_subscription_offer_code_one_time_use_code`. These tools are not in the compared lists; use them only if
your `tools/list` has them.

### List arguments

| Removed | Instead |
| --- | --- |
| `sort` | Read every page, then sort in the client |
| `filter` | Pass the parent ID, read every page, then filter in the client |
| `include` | Call the related `list_` or `get_` tool with the returned ID |
| `fields` | Omit it and ignore extra attributes |
| `cursor` (diagnostic logs, performance metrics) | There is no next page. `list_diagnostic_logs` takes `limit` up to 200 |
| `limit` (performance metrics) | Narrow with `filter` |

`list_perf_power_metrics` and `list_diagnostic_logs` return raw documents; responses over 8 MiB are errors.
Where your `tools/list` has it, `get_performance_regression_summary` gives a shorter view of performance data.

**`sort` removed from 40 tools:**
`list_alternative_distribution_keys`, `list_analytics_report_instances`, `list_analytics_report_requests`,
`list_analytics_report_segments`, `list_analytics_reports`, `list_app_categories`,
`list_app_clip_advanced_experiences`, `list_app_clip_default_experiences`, `list_app_clips`,
`list_app_custom_product_pages`, `list_app_events`, `list_app_info_localizations`, `list_app_price_points`,
`list_app_store_review_attachments`, `list_app_store_version_experiments`, `list_app_store_versions`,
`list_beta_app_localizations`, `list_beta_app_review_submissions`, `list_beta_build_localizations`,
`list_ci_products`, `list_ci_workflows`, `list_diagnostic_logs`, `list_diagnostic_signatures`,
`list_encryption_declarations`, `list_game_center_achievements`, `list_game_center_leaderboards`,
`list_perf_power_metrics`, `list_preview_sets`, `list_previews`, `list_promoted_purchases`,
`list_review_submissions`, `list_sandbox_testers`, `list_screenshot_sets`, `list_screenshots`,
`list_subscription_offer_codes`, `list_subscription_price_points`, `list_territories`,
`list_territory_availabilities`, `list_version_localizations`, `list_win_back_offers`.

**`filter` removed from 30 tools:**
`list_alternative_distribution_keys`, `list_analytics_report_segments`, `list_app_clip_default_experiences`,
`list_app_store_review_attachments`, `list_ci_workflows`, `list_diagnostic_logs`, `list_game_center_activities`,
`list_game_center_activity_localizations`, `list_game_center_activity_versions`,
`list_game_center_challenge_localizations`, `list_game_center_challenge_versions`,
`list_game_center_leaderboard_set_localizations`, `list_game_center_leaderboard_set_versions`,
`list_in_app_purchase_available_territories`, `list_in_app_purchase_offer_code_custom_codes`,
`list_in_app_purchase_offer_code_one_time_use_codes`, `list_in_app_purchase_version_images`,
`list_in_app_purchase_version_localizations`, `list_previews`, `list_promoted_purchases`,
`list_sandbox_testers`, `list_screenshots`, `list_subscription_group_version_localizations`,
`list_subscription_plan_availabilities`, `list_subscription_plan_available_territories`,
`list_subscription_version_images`, `list_subscription_version_localizations`, `list_territories`,
`list_territory_availabilities`, `list_win_back_offers`.

**`include` removed from 14 tools:**
`list_alternative_distribution_keys`, `list_analytics_report_instances`, `list_analytics_report_segments`,
`list_analytics_reports`, `list_devices`, `list_diagnostic_logs`, `list_diagnostic_signatures`,
`list_in_app_purchase_available_territories`, `list_in_app_purchase_version_images`, `list_perf_power_metrics`,
`list_sandbox_testers`, `list_subscription_plan_available_territories`, `list_subscription_version_images`,
`list_territories`.

**`fields` removed from 2 tools:**
`list_diagnostic_logs`, `list_perf_power_metrics`.

**`cursor` removed from 2 tools:**
`list_diagnostic_logs`, `list_perf_power_metrics`.

**`limit` removed from 2 tools:**
`get_beta_build_usage_metrics`, `list_perf_power_metrics`.

## 6. Intentional fixes

The same arguments can now have a different effect.

| Tool | Change |
| --- | --- |
| `create_user_invitation` | `all_apps_visible: false` is now sent. It was dropped, so Apple's default of `true` applied |
| `create_in_app_purchase` | `family_sharable: false` is now sent |
| `create_beta_group` | Explicit `false` values are now sent. `feedback_enabled` still defaults to `true`. Internal groups with a public link are refused |
| `update_sandbox_tester` | `interruptable` is sent as Apple's `interruptPurchases` |
| `list_app_store_versions` | `filter`, `fields`, `include` and `cursor` now work, so they change the result |
| `create_win_back_offer` | Sends the start date and eligibility values Apple requires |
| `create_app_availability`, `create_end_user_license_agreement` | No longer send a null territory relationship |
| `create_encryption_declaration` | Sends Apple's attributes, with an explicit `false` |
| `create_alternative_distribution_key` | No longer sends an empty key |

`create_promoted_purchase` needs exactly one of `in_app_purchase_id` or the new `subscription_id`. The schema no
longer marks `in_app_purchase_id` as required; existing calls still work.

`update_age_rating_declaration` rejects `null`. Omit a field to leave it unchanged.

## 7. Allowed values

These arguments used to accept any string or object.

| Argument | Accepted values | Tools |
| --- | --- | --- |
| `access_type` | ONE_TIME_SNAPSHOT, ONGOING | `create_analytics_report_request` |
| `badge` | LIVE_EVENT, PREMIERE, CHALLENGE, COMPETITION, NEW_SEASON, MAJOR_UPDATE, SPECIAL_EVENT | `create_app_event`, `update_app_event` |
| `challenge_type` | LEADERBOARD | `create_game_center_challenge` |
| `customer_eligibilities` | NEW, EXISTING, EXPIRED | `create_subscription_offer_code` |
| `customer_eligibilities` | NON_SPENDER, ACTIVE_SPENDER, CHURNED_SPENDER | `create_in_app_purchase_offer_code` |
| `customer_eligibility` | NEW, EXISTING, EXPIRED | `create_subscription_offer_code` |
| `default_formatter` | 18 values listed in `tools/list` | `create_game_center_leaderboard` |
| `device_family` | IPHONE, IPAD, APPLE_TV, APPLE_WATCH, MAC, VISION | `create_accessibility_declaration` |
| `duration` | THREE_DAYS, ONE_WEEK, TWO_WEEKS, ONE_MONTH, TWO_MONTHS, THREE_MONTHS, SIX_MONTHS, ONE_YEAR | `create_win_back_offer` |
| `environment` | PRODUCTION, SANDBOX | `create_in_app_purchase_offer_code_one_time_use_code` |
| `event_types` | ALTERNATIVE_DISTRIBUTION_PACKAGE_AVAILABLE_UPDATED, ALTERNATIVE_DISTRIBUTION_PACKAGE_VERSION_CREATED, ALTERNATIVE_DISTRIBUTION_TERRITORY_AVAILABILITY_UPDATED, APP_STORE_VERSION_APP_VERSION_STATE_UPDATED, BACKGROUND_ASSET_VERSION_APP_STORE_RELEASE_STATE_UPDATED, BACKGROUND_ASSET_VERSION_EXTERNAL_BETA_RELEASE_STATE_UPDATED, BACKGROUND_ASSET_VERSION_INTERNAL_BETA_RELEASE_CREATED, BACKGROUND_ASSET_VERSION_STATE_UPDATED, BETA_FEEDBACK_CRASH_SUBMISSION_CREATED, BETA_FEEDBACK_SCREENSHOT_SUBMISSION_CREATED, BUILD_BETA_DETAIL_EXTERNAL_BUILD_STATE_UPDATED, BUILD_UPLOAD_STATE_UPDATED | `create_webhook`, `update_webhook` |
| `frequency` | DAILY, WEEKLY, MONTHLY, YEARLY | `get_sales_report` |
| `iap_type` | CONSUMABLE, NON_CONSUMABLE, NON_RENEWING_SUBSCRIPTION | `create_in_app_purchase` |
| `offer_eligibility_type` | STACK_WITH_INTRO_OFFERS, REPLACE_INTRO_OFFERS | `create_subscription_offer_code` |
| `offer_mode` | PAY_AS_YOU_GO, PAY_UP_FRONT, FREE_TRIAL | `create_subscription_offer_code`, `create_win_back_offer` |
| `plan_type` | MONTHLY, UPFRONT | `create_subscription_plan_availability` |
| `platform` | IOS, MAC_OS, TV_OS, VISION_OS | `create_app_store_version`, `create_app_store_version_experiment`, `create_review_submission`, `submit_app_for_review` |
| `play_style` | ASYNCHRONOUS, SYNCHRONOUS | `create_game_center_activity`, `update_game_center_activity` |
| `price_type` | MANUAL, AUTOMATIC | `list_in_app_purchase_price_schedule_prices` |
| `priority` | HIGH, NORMAL | `create_app_event`, `create_win_back_offer`, `update_app_event`, `update_win_back_offer` |
| `promotion_intent` | NOT_PROMOTED, USE_AUTO_GENERATED_ASSETS | `create_win_back_offer`, `update_win_back_offer` |
| `purpose` | APPROPRIATE_FOR_ALL_USERS, ATTRACT_NEW_USERS, KEEP_ACTIVE_USERS_INFORMED, BRING_BACK_LAPSED_USERS | `create_app_event`, `update_app_event` |
| `release_type` | MANUAL, AFTER_APPROVAL, SCHEDULED | `create_app_store_version`, `update_app_store_version` |
| `report_sub_type` | SUMMARY, DETAILED, SUMMARY_INSTALL_TYPE, SUMMARY_TERRITORY, SUMMARY_CHANNEL | `get_sales_report` |
| `report_type` | FINANCIAL, FINANCE_DETAIL | `get_finance_report` |
| `report_type` | SALES, PRE_ORDER, NEWSSTAND, SUBSCRIPTION, SUBSCRIPTION_EVENT, SUBSCRIBER, SUBSCRIPTION_OFFER_CODE_REDEMPTION, INSTALLS, FIRST_ANNUAL, WIN_BACK_ELIGIBILITY | `get_sales_report` |
| `roles` | ADMIN, FINANCE, ACCOUNT_HOLDER, SALES, MARKETING, APP_MANAGER, DEVELOPER, ACCESS_TO_REPORTS, CUSTOMER_SUPPORT, CREATE_APPS, CLOUD_MANAGED_DEVELOPER_ID, CLOUD_MANAGED_APP_DISTRIBUTION, GENERATE_INDIVIDUAL_KEYS | `create_user_invitation`, `update_user` |
| `score_sort_type` | ASC, DESC | `create_game_center_leaderboard`, `update_game_center_leaderboard` |
| `state` | INACTIVE, ACTIVE, PAUSED, COMPLETE | `create_phased_release`, `update_phased_release` |
| `submission_type` | BEST_SCORE, MOST_RECENT_SCORE | `create_game_center_leaderboard`, `update_game_center_leaderboard` |
| `subscription_renewal_rate` | MONTHLY_RENEWAL_EVERY_ONE_HOUR, MONTHLY_RENEWAL_EVERY_THIRTY_MINUTES, MONTHLY_RENEWAL_EVERY_FIFTEEN_MINUTES, MONTHLY_RENEWAL_EVERY_FIVE_MINUTES, MONTHLY_RENEWAL_EVERY_THREE_MINUTES | `update_sandbox_tester` |
| `visibility_type` | SHOW_FOR_ALL_USERS, APP_STORE_CONNECT_ONLY | `create_promoted_purchase`, `update_promoted_purchase` |

Values that earlier descriptions advertised and that are **now refused**:

| Tool and argument | Refused | Use |
| --- | --- | --- |
| `create_win_back_offer`, `update_win_back_offer`: `promotion_intent` | `USE_CUSTOM_PRODUCT_PAGE` | `NOT_PROMOTED` or `USE_AUTO_GENERATED_ASSETS`; they do not mean the same, so ask |
| `get_sales_report`: `report_sub_type` | `OPT_IN` | No equivalent |
| `create_in_app_purchase_offer_code`: `customer_eligibilities` | `NEW`, `EXISTING`, `EXPIRED` | `NON_SPENDER`, `ACTIVE_SPENDER`, `CHURNED_SPENDER`. No one-to-one mapping, so ask |
| `create_subscription_offer_code`, `create_win_back_offer`: `offer_mode` | `FREE` | `FREE_TRIAL` |

`prices` entries accept only these keys:

| Tool | Entry |
| --- | --- |
| `set_app_price_schedule`, `set_in_app_purchase_price_schedule` | `price_point_id` (required), `start_date`, `end_date` |
| `create_subscription_offer_code`, `create_in_app_purchase_offer_code` | `territory_id`, `price_point_id` (both required) |

`properties` on `create_game_center_activity` and `update_game_center_activity` takes string values only.
`register_device` now also accepts `UNIVERSAL`. `upload_build_file` accepts the same `uti` values as before.

## 8. Filter, sort and include

For tools whose accepted keys or values are now fixed, or were removed. `—` means the tool accepts none, or
has no such argument. `filter` values are arrays of strings. Prefix a sort field with `-` for descending. `*` marks
a required filter. `V1` and so on refer to the [value sets](#value-sets). `fields` attribute names are checked
but not listed; see [schemas](schema.md).

| Tool | `filter` keys (values) | `sort` fields | `include` |
| --- | --- | --- | --- |
| `get_app_info` | — | — | V1 |
| `get_background_asset` | — | — | app, appStoreVersion, internalBetaVersion, externalBetaVersion |
| `get_background_asset_version` | — | — | V2 |
| `list_accessibility_declarations` | `deviceFamily` (V3), `state` (DRAFT, PUBLISHED, REPLACED) | — | — |
| `list_alternative_distribution_keys` | — | — | — |
| `list_analytics_report_instances` | `granularity` (DAILY, WEEKLY, MONTHLY), `processingDate` | — | — |
| `list_analytics_report_requests` | `accessType` (ONE_TIME_SNAPSHOT, ONGOING) | — | reports |
| `list_analytics_report_segments` | — | — | — |
| `list_analytics_reports` | `category` (V4), `name` | — | — |
| `list_android_to_ios_app_mappings` | — | — | — |
| `list_app_categories` | `platforms` (IOS, MAC_OS, TV_OS, VISION_OS) | — | subcategories, parent |
| `list_app_clip_advanced_experiences` | `action` (OPEN, VIEW, PLAY), `placeStatus` (PENDING, MATCHED, NO_MATCH), `status` (RECEIVED, DEACTIVATED, APP_TRANSFER_IN_PROGRESS) | — | appClip, headerImage, localizations |
| `list_app_clip_default_experiences` | — | — | appClip, releaseWithAppStoreVersion, appClipDefaultExperienceLocalizations, appClipAppStoreReviewDetail |
| `list_app_clips` | `bundleId` | — | app, appClipDefaultExperiences |
| `list_app_custom_product_pages` | `visible` | — | app, appCustomProductPageVersions |
| `list_app_events` | `eventState` (V5), `id` | — | localizations |
| `list_app_info_localizations` | `locale` | — | appInfo |
| `list_app_price_point_equalizations` | `territory` | — | app, territory |
| `list_app_price_points` | `territory` | — | app, territory |
| `list_app_price_schedule_prices` | `endDate`, `startDate`, `territory` | — | appPricePoint, territory |
| `list_app_store_review_attachments` | — | — | appStoreReviewDetail |
| `list_app_store_version_experiments` | `state` (V6) | — | app, latestControlVersion, controlVersions, appStoreVersionExperimentTreatments |
| `list_app_store_versions` | `appStoreState` (V7), `appVersionState` (V8), `id`, `platform` (IOS, MAC_OS, TV_OS, VISION_OS), `versionString` | — | V9 |
| `list_app_tags` | `visibleInAppStore` | `name` | territories |
| `list_apps` | `appStoreVersions`, `appStoreVersions.appStoreState` (V7), `appStoreVersions.appVersionState` (V8), `appStoreVersions.platform` (IOS, MAC_OS, TV_OS, VISION_OS), `bundleId`, `id`, `name`, `reviewSubmissions.platform` (IOS, MAC_OS, TV_OS, VISION_OS), `reviewSubmissions.state` (V10), `sku` | `name`, `bundleId`, `sku` | V11 |
| `list_background_asset_versions` | `appStoreRelease.state` (V12), `externalBetaRelease.state` (V13), `internalBetaRelease.state` (READY_FOR_TESTING, SUPERSEDED), `locale`, `platforms` (IOS, MAC_OS, TV_OS, VISION_OS), `state` (AWAITING_UPLOAD, PROCESSING, FAILED, COMPLETE), `version` | `version` | V2 |
| `list_background_assets` | `archived`, `assetPackIdentifier`, `versions.locale`, `versions.platforms` (IOS, MAC_OS, TV_OS, VISION_OS) | `assetPackIdentifier`, `createdDate` | app, appStoreVersion, internalBetaVersion, externalBetaVersion |
| `list_beta_app_localizations` | `app`, `locale` | — | app |
| `list_beta_app_review_submissions` | `betaReviewState` (WAITING_FOR_REVIEW, IN_REVIEW, REJECTED, APPROVED), `build`\* | — | build |
| `list_beta_build_localizations` | `build`, `locale` | — | build |
| `list_beta_feedback_crashes` | `appPlatform` (IOS, MAC_OS, TV_OS, VISION_OS), `build`, `build.preReleaseVersion`, `deviceModel`, `devicePlatform` (IOS, MAC_OS, TV_OS, VISION_OS), `osVersion`, `tester` | `createdDate` | — |
| `list_beta_feedback_screenshots` | `appPlatform` (IOS, MAC_OS, TV_OS, VISION_OS), `build`, `build.preReleaseVersion`, `deviceModel`, `devicePlatform` (IOS, MAC_OS, TV_OS, VISION_OS), `osVersion`, `tester` | `createdDate` | — |
| `list_beta_groups` | `app`, `builds`, `id`, `isInternalGroup`, `name`, `publicLink`, `publicLinkEnabled`, `publicLinkLimitEnabled` | `name`, `createdDate`, `publicLinkEnabled`, `publicLinkLimit` | app, builds, betaTesters, betaRecruitmentCriteria |
| `list_beta_testers` | `apps`, `betaGroups`, `builds`, `email`, `firstName`, `id`, `inviteType` (EMAIL, PUBLIC_LINK), `lastName` | `firstName`, `lastName`, `email`, `inviteType`, `state` | apps, betaGroups, builds |
| `list_build_uploads` | `cfBundleShortVersionString`, `cfBundleVersion`, `platform` (IOS, MAC_OS, TV_OS, VISION_OS), `state` | `cfBundleVersion`, `uploadedDate` | — |
| `list_builds` | `app`, `appStoreVersion`, `betaAppReviewSubmission.betaReviewState` (WAITING_FOR_REVIEW, IN_REVIEW, REJECTED, APPROVED), `betaGroups`, `buildAudienceType` (INTERNAL_ONLY, APP_STORE_ELIGIBLE), `expired`, `id`, `preReleaseVersion`, `preReleaseVersion.platform` (IOS, MAC_OS, TV_OS, VISION_OS), `preReleaseVersion.version`, `processingState` (PROCESSING, FAILED, INVALID, VALID), `usesNonExemptEncryption`, `version` | `version`, `uploadedDate`, `preReleaseVersion` | V14 |
| `list_bundle_ids` | `id`, `identifier`, `name`, `platform` (IOS, MAC_OS, UNIVERSAL), `seedId` | `name`, `platform`, `identifier`, `seedId`, `id` | profiles, bundleIdCapabilities, app |
| `list_certificates` | `certificateType` (V15), `displayName`, `id`, `serialNumber` | `displayName`, `certificateType`, `serialNumber`, `id` | passTypeId |
| `list_ci_build_runs` | `builds` | `number` | V16 |
| `list_ci_products` | `app`, `productType` (APP, FRAMEWORK) | — | app, bundleId, primaryRepositories |
| `list_ci_workflows` | — | — | product, repository, xcodeVersion, macOsVersion |
| `list_customer_review_summarizations` | `platform`\* (IOS, MAC_OS, TV_OS, VISION_OS), `territory` | — | territory |
| `list_customer_reviews` | `rating`, `reviewTerritory`, `territory` | `rating`, `createdDate` | response, reviewTerritory |
| `list_devices` | `id`, `name`, `platform` (IOS, MAC_OS, UNIVERSAL), `status` (ENABLED, DISABLED), `udid` | `name`, `platform`, `udid`, `status`, `id` | — |
| `list_diagnostic_logs` | — | — | — |
| `list_diagnostic_signatures` | `diagnosticType` (DISK_WRITES, HANGS, LAUNCHES) | — | — |
| `list_encryption_declarations` | `app`, `builds`, `platform` (IOS, MAC_OS, TV_OS, VISION_OS) | — | app, builds, appEncryptionDeclarationDocument |
| `list_game_center_achievements` | `archived`, `id`, `referenceName` | — | gameCenterDetail, gameCenterGroup, activity, versions |
| `list_game_center_activities` | — | — | V17 |
| `list_game_center_activity_localizations` | — | — | version, image |
| `list_game_center_activity_versions` | — | — | activity, localizations, defaultImage, releases |
| `list_game_center_challenge_localizations` | — | — | version, image |
| `list_game_center_challenge_versions` | — | — | challenge, localizations, releases, defaultImage |
| `list_game_center_challenges` | `archived`, `id`, `referenceName` | — | V18 |
| `list_game_center_leaderboard_set_localizations` | — | — | version, image |
| `list_game_center_leaderboard_set_member_localizations` | — | — | gameCenterLeaderboardSet, gameCenterLeaderboard |
| `list_game_center_leaderboard_set_members` | `archived`, `id`, `referenceName` | — | V19 |
| `list_game_center_leaderboard_set_versions` | — | — | leaderboardSet, localizations |
| `list_game_center_leaderboard_sets` | `id`, `referenceName` | — | gameCenterDetail, gameCenterGroup, gameCenterLeaderboards, versions |
| `list_game_center_leaderboards` | `archived`, `id`, `referenceName` | — | V19 |
| `list_in_app_purchase_available_territories` | — | — | — |
| `list_in_app_purchase_offer_code_custom_codes` | — | — | createdByActor, deactivatedByActor |
| `list_in_app_purchase_offer_code_one_time_use_codes` | — | — | createdByActor, deactivatedByActor |
| `list_in_app_purchase_offer_code_prices` | `territory` | — | territory, pricePoint |
| `list_in_app_purchase_offer_codes` | `territory` | — | oneTimeUseCodes, customCodes, prices |
| `list_in_app_purchase_price_points` | `territory` | — | territory |
| `list_in_app_purchase_price_schedule_prices` | `territory` | — | inAppPurchasePricePoint, territory |
| `list_in_app_purchase_version_images` | — | — | — |
| `list_in_app_purchase_version_localizations` | — | — | version |
| `list_in_app_purchase_versions` | `state` (V20) | — | inAppPurchase, image, images, localizations |
| `list_in_app_purchases` | `inAppPurchaseType` (CONSUMABLE, NON_CONSUMABLE, NON_RENEWING_SUBSCRIPTION), `name`, `productId`, `state` (V21) | `name`, `inAppPurchaseType` | V22 |
| `list_perf_power_metrics` | `deviceType`, `metricType` (V23), `platform` (IOS) | — | — |
| `list_preview_sets` | `appCustomProductPageLocalization`, `appStoreVersionExperimentTreatmentLocalization`, `previewType` (V24) | — | appStoreVersionLocalization, appCustomProductPageLocalization, appStoreVersionExperimentTreatmentLocalization, appPreviews |
| `list_previews` | — | — | appPreviewSet |
| `list_profiles` | `id`, `name`, `profileState` (ACTIVE, INVALID), `profileType` (V25) | `name`, `profileType`, `profileState`, `id` | bundleId, devices, certificates |
| `list_promoted_purchases` | — | — | inAppPurchaseV2, subscription |
| `list_review_submissions` | `platform` (IOS, MAC_OS, TV_OS, VISION_OS), `state` (V10) | — | V26 |
| `list_sandbox_testers` | — | — | — |
| `list_screenshot_sets` | `appCustomProductPageLocalization`, `appStoreVersionExperimentTreatmentLocalization`, `screenshotDisplayType` (V27) | — | appStoreVersionLocalization, appCustomProductPageLocalization, appStoreVersionExperimentTreatmentLocalization, appScreenshots |
| `list_screenshots` | — | — | appScreenshotSet |
| `list_subscription_group_version_localizations` | — | — | version |
| `list_subscription_group_versions` | `state` (V20) | — | subscriptionGroup, localizations |
| `list_subscription_groups` | `referenceName`, `subscriptions.state` (V28) | `referenceName` | subscriptions, subscriptionGroupLocalizations, versions |
| `list_subscription_offer_codes` | `territory` | — | subscription, oneTimeUseCodes, customCodes, prices |
| `list_subscription_plan_availabilities` | — | — | availableTerritories |
| `list_subscription_plan_available_territories` | — | — | — |
| `list_subscription_price_point_adjusted_equalizations` | `planType`, `subscription`, `territory`, `upfrontPricePointId` | — | territory |
| `list_subscription_price_point_equalizations` | `planType`, `subscription`, `territory`, `upfrontPricePointId` | — | territory |
| `list_subscription_price_points` | `planType`, `territory`, `upfrontPricePointId` | — | territory |
| `list_subscription_version_images` | — | — | — |
| `list_subscription_version_localizations` | — | — | version |
| `list_subscription_versions` | `state` (V20) | — | subscription, image, images, localizations |
| `list_subscriptions` | `name`, `productId`, `state` (V28) | `name` | V29 |
| `list_territories` | — | — | — |
| `list_territory_age_ratings` | — | — | territory |
| `list_territory_availabilities` | — | — | territory |
| `list_user_invitations` | `email`, `roles` (V30), `visibleApps` | `email`, `lastName` | visibleApps |
| `list_users` | `roles` (V30), `username`, `visibleApps` | `username`, `lastName` | visibleApps |
| `list_version_localizations` | `locale` | — | appStoreVersion, appScreenshotSets, appPreviewSets, searchKeywords |
| `list_webhook_deliveries` | `createdDateGreaterThanOrEqualTo`, `createdDateLessThan`, `deliveryState` (SUCCEEDED, FAILED, PENDING) | — | event |
| `list_webhooks` | — | — | — |
| `list_win_back_offers` | — | — | prices |

### Value sets

| Set | Values |
| --- | --- |
| V1 | app, ageRatingDeclaration, appInfoLocalizations, primaryCategory, primarySubcategoryOne, primarySubcategoryTwo, secondaryCategory, secondarySubcategoryOne, secondarySubcategoryTwo |
| V2 | backgroundAsset, internalBetaRelease, externalBetaRelease, appStoreRelease, assetFile, manifestFile |
| V3 | IPHONE, IPAD, APPLE_TV, APPLE_WATCH, MAC, VISION |
| V4 | APP_USAGE, APP_STORE_ENGAGEMENT, COMMERCE, FRAMEWORK_USAGE, PERFORMANCE |
| V5 | DRAFT, READY_FOR_REVIEW, WAITING_FOR_REVIEW, IN_REVIEW, REJECTED, ACCEPTED, APPROVED, PUBLISHED, PAST, ARCHIVED |
| V6 | PREPARE_FOR_SUBMISSION, READY_FOR_REVIEW, WAITING_FOR_REVIEW, IN_REVIEW, ACCEPTED, APPROVED, REJECTED, COMPLETED, STOPPED |
| V7 | ACCEPTED, DEVELOPER_REMOVED_FROM_SALE, DEVELOPER_REJECTED, IN_REVIEW, INVALID_BINARY, METADATA_REJECTED, PENDING_APPLE_RELEASE, PENDING_CONTRACT, PENDING_DEVELOPER_RELEASE, PREPARE_FOR_SUBMISSION, PREORDER_READY_FOR_SALE, PROCESSING_FOR_APP_STORE, READY_FOR_REVIEW, READY_FOR_SALE, REJECTED, REMOVED_FROM_SALE, WAITING_FOR_EXPORT_COMPLIANCE, WAITING_FOR_REVIEW, REPLACED_WITH_NEW_VERSION, NOT_APPLICABLE |
| V8 | ACCEPTED, DEVELOPER_REJECTED, IN_REVIEW, INVALID_BINARY, METADATA_REJECTED, PENDING_APPLE_RELEASE, PENDING_DEVELOPER_RELEASE, PREPARE_FOR_SUBMISSION, PROCESSING_FOR_DISTRIBUTION, READY_FOR_DISTRIBUTION, READY_FOR_REVIEW, REJECTED, REPLACED_WITH_NEW_VERSION, WAITING_FOR_EXPORT_COMPLIANCE, WAITING_FOR_REVIEW |
| V9 | app, appStoreVersionLocalizations, build, appStoreVersionPhasedRelease, gameCenterAppVersion, routingAppCoverage, appStoreReviewDetail, appStoreVersionSubmission, appClipDefaultExperience, appStoreVersionExperiments, appStoreVersionExperimentsV2, alternativeDistributionPackage |
| V10 | READY_FOR_REVIEW, WAITING_FOR_REVIEW, IN_REVIEW, UNRESOLVED_ISSUES, CANCELING, COMPLETING, COMPLETE |
| V11 | appEncryptionDeclarations, appStoreIcon, ciProduct, betaGroups, appStoreVersions, preReleaseVersions, betaAppLocalizations, builds, betaLicenseAgreement, betaAppReviewDetail, appInfos, appClips, endUserLicenseAgreement, inAppPurchases, subscriptionGroups, gameCenterEnabledVersions, appCustomProductPages, inAppPurchasesV2, promotedPurchases, appEvents, reviewSubmissions, subscriptionGracePeriod, gameCenterDetail, appStoreVersionExperimentsV2, androidToIosAppMappingDetails |
| V12 | PREPARE_FOR_SUBMISSION, READY_FOR_REVIEW, WAITING_FOR_REVIEW, IN_REVIEW, ACCEPTED, REJECTED, PROCESSING_FOR_DISTRIBUTION, READY_FOR_DISTRIBUTION, SUPERSEDED |
| V13 | READY_FOR_BETA_SUBMISSION, WAITING_FOR_REVIEW, IN_REVIEW, REJECTED, PROCESSING_FOR_TESTING, READY_FOR_TESTING, SUPERSEDED |
| V14 | preReleaseVersion, individualTesters, betaGroups, betaBuildLocalizations, appEncryptionDeclaration, betaAppReviewSubmission, app, buildBetaDetail, appStoreVersion, icons, buildBundles, buildUpload |
| V15 | APPLE_PAY, APPLE_PAY_MERCHANT_IDENTITY, APPLE_PAY_PSP_IDENTITY, APPLE_PAY_RSA, DEVELOPER_ID_KEXT, DEVELOPER_ID_KEXT_G2, DEVELOPER_ID_APPLICATION, DEVELOPER_ID_APPLICATION_G2, DEVELOPMENT, DISTRIBUTION, IDENTITY_ACCESS, IOS_DEVELOPMENT, IOS_DISTRIBUTION, MAC_APP_DISTRIBUTION, MAC_INSTALLER_DISTRIBUTION, MAC_APP_DEVELOPMENT, PASS_TYPE_ID, PASS_TYPE_ID_WITH_NFC |
| V16 | builds, workflow, product, sourceBranchOrTag, destinationBranch, pullRequest |
| V17 | gameCenterDetail, gameCenterGroup, achievements, achievementsV2, leaderboards, leaderboardsV2, versions |
| V18 | gameCenterDetail, gameCenterGroup, versions, leaderboard, leaderboardV2 |
| V19 | gameCenterDetail, gameCenterGroup, gameCenterLeaderboardSets, activity, challenge, versions |
| V20 | PREPARE_FOR_SUBMISSION, READY_FOR_REVIEW, WAITING_FOR_REVIEW, IN_REVIEW, ACCEPTED, APPROVED, REPLACED_WITH_NEW_VERSION, REJECTED, DEVELOPER_REJECTED |
| V21 | MISSING_METADATA, WAITING_FOR_UPLOAD, PROCESSING_CONTENT, READY_TO_SUBMIT, WAITING_FOR_REVIEW, IN_REVIEW, DEVELOPER_ACTION_NEEDED, PENDING_BINARY_APPROVAL, APPROVED, DEVELOPER_REMOVED_FROM_SALE, REMOVED_FROM_SALE, REJECTED |
| V22 | inAppPurchaseLocalizations, content, appStoreReviewScreenshot, promotedPurchase, iapPriceSchedule, inAppPurchaseAvailability, images, offerCodes, versions |
| V23 | DISK, HANG, BATTERY, LAUNCH, MEMORY, ANIMATION, TERMINATION, STORAGE |
| V24 | IPHONE_67, IPHONE_61, IPHONE_65, IPHONE_58, IPHONE_55, IPHONE_47, IPHONE_40, IPHONE_35, IPAD_PRO_3GEN_129, IPAD_PRO_3GEN_11, IPAD_PRO_129, IPAD_105, IPAD_97, DESKTOP, APPLE_TV, APPLE_VISION_PRO |
| V25 | IOS_APP_DEVELOPMENT, IOS_APP_STORE, IOS_APP_ADHOC, IOS_APP_INHOUSE, MAC_APP_DEVELOPMENT, MAC_APP_STORE, MAC_APP_DIRECT, TVOS_APP_DEVELOPMENT, TVOS_APP_STORE, TVOS_APP_ADHOC, TVOS_APP_INHOUSE, MAC_CATALYST_APP_DEVELOPMENT, MAC_CATALYST_APP_STORE, MAC_CATALYST_APP_DIRECT |
| V26 | app, items, appStoreVersionForReview, submittedByActor, lastUpdatedByActor |
| V27 | APP_IPHONE_67, APP_IPHONE_61, APP_IPHONE_65, APP_IPHONE_58, APP_IPHONE_55, APP_IPHONE_47, APP_IPHONE_40, APP_IPHONE_35, APP_IPAD_PRO_3GEN_129, APP_IPAD_PRO_3GEN_11, APP_IPAD_PRO_129, APP_IPAD_105, APP_IPAD_97, APP_DESKTOP, APP_WATCH_ULTRA, APP_WATCH_SERIES_10, APP_WATCH_SERIES_7, APP_WATCH_SERIES_4, APP_WATCH_SERIES_3, APP_APPLE_TV, APP_APPLE_VISION_PRO, IMESSAGE_APP_IPHONE_67, IMESSAGE_APP_IPHONE_61, IMESSAGE_APP_IPHONE_65, IMESSAGE_APP_IPHONE_58, IMESSAGE_APP_IPHONE_55, IMESSAGE_APP_IPHONE_47, IMESSAGE_APP_IPHONE_40, IMESSAGE_APP_IPAD_PRO_3GEN_129, IMESSAGE_APP_IPAD_PRO_3GEN_11, IMESSAGE_APP_IPAD_PRO_129, IMESSAGE_APP_IPAD_105, IMESSAGE_APP_IPAD_97 |
| V28 | MISSING_METADATA, READY_TO_SUBMIT, WAITING_FOR_REVIEW, IN_REVIEW, DEVELOPER_ACTION_NEEDED, PENDING_BINARY_APPROVAL, APPROVED, DEVELOPER_REMOVED_FROM_SALE, REMOVED_FROM_SALE, REJECTED |
| V29 | subscriptionLocalizations, appStoreReviewScreenshot, group, introductoryOffers, promotionalOffers, offerCodes, prices, promotedPurchase, subscriptionAvailability, winBackOffers, images, planAvailabilities, versions |
| V30 | ADMIN, FINANCE, ACCOUNT_HOLDER, SALES, MARKETING, APP_MANAGER, DEVELOPER, ACCESS_TO_REPORTS, CUSTOMER_SUPPORT, CREATE_APPS, CLOUD_MANAGED_DEVELOPER_ID, CLOUD_MANAGED_APP_DISTRIBUTION, GENERATE_INDIVIDUAL_KEYS |

## 9. Additions

No change is needed for existing calls.

| Tool | New arguments |
| --- | --- |
| Tools with `cursor`, including `list_app_tag_territories` | `output_mode` |
| `add_review_submission_item` | `background_asset_version_id` |
| `create_app_store_review_detail`, `update_app_store_review_detail` | `demo_account_password_ref` (server variable `ASC_SECRET_<REF>`) |
| `create_app_store_version`, `update_app_store_version` | `earliest_release_date` (needs `release_type: SCHEDULED`) |
| `update_app_store_version` | `uses_idfa` |
| `create_beta_group` | `has_access_to_all_builds`, `is_internal_group`, `public_link_limit`, `public_link_limit_enabled` |
| `create_user_invitation`, `update_user` | `visible_app_ids` (replaces the list on update) |
| `create_promoted_purchase` | `subscription_id` |
| `create_win_back_offer` | `end_date`, `customer_eligibility_wait_between_offers_in_months`, `target_subscription_plan_type` |
| `update_age_rating_declaration` | `dating_and_relationships`, `shared_location` |
| `update_app_info_categories` | `primary_subcategory_one_id`, `primary_subcategory_two_id`, `secondary_subcategory_one_id`, `secondary_subcategory_two_id` |
| `start_ci_build_run` | `clean`, and at most one of `branch`, `tag`, `git_reference_id`, `pull_request_id`, `rebuild_of_build_run_id` |
| `get_sales_report`, `get_finance_report` | `columns`, `limit`, `offset`, `group_by`, `sum_columns`, `weighted_sums`; `version` for sales only |
| `get_beta_feedback_crash_log`, `list_diagnostic_logs`, `get_sales_report`, `get_finance_report`, `get_analytics_report` | `max_output_bytes` |
| `list_certificates`, `list_profiles` | `include_content` |
| `get_alternative_distribution_package`, `get_beta_feedback_screenshot`, `get_build_upload`, `list_analytics_report_segments`, `list_background_asset_upload_files`, `list_beta_feedback_screenshots`, `list_build_upload_files`, `list_build_uploads`, `start_build_upload` | `include_signed_urls` |

`report_date` is now optional for `get_sales_report`.

## Outside the comparison

The compared lists do not contain tools such as `upload_build`, profile and Bundle ID creation, notarization,
manual release, the reviewer session tools and the Developer Portal tools. Do not read "no breaking entry" as
"unchanged" for them. The [file policy](#local-files-in-upload-tools), redaction and size limits apply to them
too. For example, `get_profile` omits `profileContent` unless `include_content: true`.

For day-to-day use of the new server, see the [LLM operator guide](../llm-guide.md).
