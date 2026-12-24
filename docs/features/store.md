# Storefront release tools

Closes the storefront parts of gap analysis items W1, D1 and G1. Code is in `src/expansion/store.rs` and
`src/expansion/store/`; tests are in `tests/store_expansion.rs`. Request shapes follow Apple OpenAPI 4.6.1.
Nothing here has been run against Apple.

## New tools

| Tool | Request | Notes |
| --- | --- | --- |
| `create_preview_set` | `POST /v1/appPreviewSets` | For version localizations only. Then use `upload_app_preview`. |
| `reorder_screenshots` | `GET`, then `PATCH /v1/appScreenshotSets/{id}/relationships/appScreenshots` | `screenshot_ids` must list every member of the set exactly once, otherwise nothing is written. |
| `delete_screenshot_set` | `DELETE /v1/appScreenshotSets/{id}` | Destructive: the screenshots go with the set. |
| `list_review_submission_items` | `GET /v1/reviewSubmissions/{id}/items` | `include` shows the resource behind each item. `cursor` must belong to the same submission. |
| `update_review_submission_item` | `PATCH /v1/reviewSubmissionItems/{id}` | `resolved`, `removed`. Destructive when removing. |
| `update_app_info` | `PATCH /v1/appInfos/{id}` | Any of the six category relationships. |
| `update_app` | `PATCH /v1/apps/{id}` | Content rights, primary locale, Bundle ID. |

New tools reject unknown arguments, wrong types and bad enum values before any HTTP request. Writes are not
retried.

Review submission item IDs are opaque base64-like strings that may contain `/`. They are percent-encoded in full
instead of passing through `resource_segment`, which rejects `/`.

## Extra arguments on existing tools

| Tool | Arguments | Rules |
| --- | --- | --- |
| `create_app_store_version` | `earliest_release_date` | RFC 3339 with offset; requires `release_type: SCHEDULED`. |
| `update_app_store_version` | `earliest_release_date`, `uses_idfa` | A date conflicts with any other `release_type`. `usesIdfa` is deprecated by Apple. |
| `update_app_info_categories` | the four subcategory IDs | `primary_category_id` stays required; use `update_app_info` otherwise. |
| `add_review_submission_item` | `background_asset_version_id` | Exactly one resource per item. |
| `update_user`, `create_user_invitation` | `visible_app_ids` | Sends `allAppsVisible: false`; conflicts with `all_apps_visible: true`. On update it replaces the list. |

A call that uses none of these arguments runs the legacy handler unchanged.

## Parity with the other checkout (D1)

| Item | Status |
| --- | --- |
| `list_review_submission_items`, `update_review_submission_item` | Ported. |
| `update_app_info`, `update_app` | Ported. |
| `uses_idfa` on `update_app_store_version` | Ported. |
| `build_id` on `update_app_store_version` | Declined; the call fails and names `set_app_store_version_build`. |
| `create_screenshot_set` | Already here. |
| Internal group and public link fields on `create_beta_group` | Owned by the TestFlight (beta) work. |

## Remaining gaps

- Not verified live, including whether Apple needs `earliest_release_date` to be in the future or on the hour.
  Neither is checked locally.
- A scheduled date cannot be cleared by sending `null`.
- Preview sets cannot be deleted or reordered here, and cannot be created for custom product page or experiment
  localizations.
- Asset library image and video review items are not supported.
- W1's single end-to-end test from a processed build to a submitted version is not included: it also needs
  `update_build` (beta) and the submission tools. The tests here check each storefront step's exact request.
- Request bodies are compared with hand-written expectations taken from the schema; there is no automated
  validation against the OpenAPI file.
- D1's commit hash in `serverInfo` and retirement of the second checkout are outside this module.
