# Submission readiness

`check_submission_readiness` is a read-only preflight to run before `submit_app_for_review`
(gap [W2](../development/asc-mcp-gap-analysis.md#w2-no-submission-readiness-check)). It sends only GET requests.

## Arguments

| Argument | Required | Meaning |
| --- | --- | --- |
| `app_id` | yes | App ID |
| `version_id` | yes | App Store version ID. A version of another app is an error. |
| `supports_ipad` | no | iOS only. Whether iPad screenshots are required. |
| `supports_apple_watch` | no | iOS only. Whether Apple Watch screenshots are required. |

The public API does not say whether a build runs on iPad or has a watch app. When the argument is omitted and
there are no such screenshots, `screenshots` is `unknown`.

## Result

`app`, `version` and `build` name the target. `checks` holds one entry per item with `id`, `status`
(`pass`, `fail`, `unknown`), optional `failures`, `unknowns` and `notes`, and `fix_tools` when not passing.
The top-level `status` is `fail` if any check fails, otherwise `unknown` if any is unknown, otherwise `pass`.
`summary` counts each status.

An item that cannot be read (permission, transport, unexpected shape, or a listing longer than 20 pages) is
`unknown`, never `pass`. That includes text that is not a string, a missing state, and a next page link that is
present but malformed. A 404 or `data: null` for a price schedule, availability, age rating or encryption
declaration counts as not configured and fails. If the version itself cannot be read, the call returns the
API error.

| Check | What it requires | Fixing tools |
| --- | --- | --- |
| `version_state` | An editable or ready-for-review state | `create_app_store_version` |
| `copyright` | Non-empty | `update_app_store_version` |
| `build` | Selected, `VALID`, not expired | `list_builds`, `set_app_store_version_build` |
| `export_compliance` | Answered; with non-exempt encryption, an `APPROVED` declaration | `update_build`, `create_encryption_declaration`, `assign_build_to_encryption_declaration` |
| `localizations` | Primary locale present; description, keywords, support URL and app name; `whatsNew` after a first release | `create_*` / `update_*` version and app info localization tools |
| `text_limits` | Description, release notes and review notes 4000; keywords 100; promotional text 170; name and subtitle 30 | localization and review detail update tools |
| `screenshots` | Required types in the primary locale; at most 10 per set; every upload `COMPLETE` | screenshot set and upload tools |
| `review_details` | Contact name, phone and email; demo account when required | `create_app_store_review_detail`, `update_app_store_review_detail` |
| `age_rating` | Every content question answered | `get_age_rating_declaration`, `update_age_rating_declaration` |
| `categories` | A primary category | `update_app_info_categories` |
| `content_rights` | Declared | `set_app_content_rights` |
| `price` | A manual price in effect today (UTC) | `list_app_price_points`, `set_app_price_schedule` |
| `availability` | At least one territory | `create_app_availability` |
| `privacy_policy_url` | Primary locale URL (policy text on tvOS) | app info localization tools |
| `app_privacy` | Publication status with a permitted reviewer session, otherwise `unknown` | `get_app_privacy_details` |
| `commerce_items` | See below | `add_review_submission_item` and related |
| `open_submission` | No submission already in review, being cancelled or unresolved; a draft must not hold another version | review submission tools |

Required screenshot types: iOS needs 6.9"/6.5" iPhone (`APP_IPHONE_67` or `APP_IPHONE_65`), and as applicable
13"/12.9" iPad and Apple Watch; macOS, tvOS and visionOS need their own type. iPhone Duo
(`APP_IPHONE_DUO`) is optional and does not replace the 6.9"/6.5" set, but its uploads are checked. Other
locales fall back to the primary locale, so only upload state and count are checked there.

Price: every manual price must be readable, with valid dates; otherwise the check is `unknown`. A
schedule whose prices are all expired or in the future fails. When the only price in effect ends today, the check
is `unknown`.

`whatsNew`: when it is empty and no other version is known to be released, a version with no readable state makes
`localizations` `unknown`.

Commerce items: a `READY_TO_SUBMIT` in-app purchase or subscription that is not attached fails when no product
of that kind has been approved, and is `unknown` afterwards because shipping it later may be intended. An
attached item that is rejected or not ready fails. Other unattached drafts are listed in `notes`.

"Attached" means that an item links to a version of that product, matched by resource type and ID, in a
submission that holds the target version and is not being cancelled or completed. If no submission holds it, a
single draft without an app version on the same platform counts too, because the version can still be added to it.
Attachments in a submission for a different version do not count.

A submission or item that cannot be read, or lacks its state or its link to the content, makes both
`open_submission` and `commerce_items` `unknown`, whether or not the app has products.

An existing draft submission passes with a note: continue it with `add_review_submission_item` and
`submit_review_submission` instead of `submit_app_for_review`.

Review contact and demo account values are never included in the result.

## Limits

- Offline tests only; nothing was verified against live App Store Connect.
- Character limits, required screenshot types, required age rating questions and the first-purchase rule come
  from Apple's published guidance, not the OpenAPI schema.
- `datingAndRelationships`, `sharedLocation`, `socialMedia` and `socialMediaAgeRestricted` are `unknown` when
  unanswered, since it is not established that Apple requires them.
- Not checked: subscription group localizations and versions, commerce review screenshots, iMessage
  screenshots, app previews, routing coverage, agreements, tax and banking.
- Prices are not checked per territory, so an override elsewhere can hide a base territory without a current price.
- The public API check (`readiness::handle`) always leaves `app_privacy` `unknown`.
  When a reviewer session exists and policy permits `get_app_privacy_details`, the dispatcher passes
  that result to `apply_app_privacy` (`src/expansion/readiness/report.rs`). Without a permitted session or a
  conclusive result the check stays `unknown`.
