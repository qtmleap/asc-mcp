# Store metadata and merchandising

Implements gap M1. Code: `src/expansion/metadata.rs` and `src/expansion/metadata/`. All tools use the public
App Store Connect API key and reject unknown arguments before any request.

## Bulk store text

1. `get_metadata_snapshot` reads every locale of an App Store version (`version_id`), an app info
   (`app_info_id`), or both. It returns text, length and limit per field, and the locales that lack each field.
   Use `locales`, `fields` or `include_text: false` to make the result smaller.
2. `plan_metadata_update` compares new text with the store and returns old and new text per field. It sends only
   GET requests.
3. `apply_metadata_plan` writes the plan identified by `plan_id`.

```json
{
  "version_id": "VERSION_ID",
  "app_info_id": "APP_INFO_ID",
  "copy_from_version_id": "PREVIOUS_VERSION_ID",
  "changes": [
    {"locale": "en-US", "subtitle": "Plan your week", "whats_new": "Bug fixes."},
    {"locale": "ja", "promotional_text": null}
  ]
}
```

### Planning rules

- An omitted field stays as it is. `null` clears it. An empty string is refused, and `name` cannot be cleared.
- `copy_from_version_id` copies description, keywords, promotional text and the two URLs. Add `whats_new`
  through `copy_fields` if you want it. Values in `changes` win, and empty source fields are not copied.
- All resources must belong to the same app.
- Missing locales are skipped and listed unless `create_missing_locales` is true. Creating an app info locale
  needs `name`.
- Problems in `changes` are reported together, before any request, with `status: "invalid"`. Copied text is
  checked after it is read. An invalid request never gets a `plan_id`.

| Field | Limit |
| --- | --- |
| `name` | 2 to 30 characters |
| `subtitle` | 30 characters |
| `description`, `whats_new` | 4000 characters |
| `promotional_text` | 170 characters |
| `keywords` | 100 characters, with a warning above 100 bytes |

Apple's OpenAPI has no length limits. These come from App Store Connect Help:
[App information](https://developer.apple.com/help/app-store-connect/reference/app-information/app-information) and
[Platform version information](https://developer.apple.com/help/app-store-connect/reference/app-information/platform-version-information).
Help states the keyword limit as 100 bytes. Text of up to 100 characters that is longer than 100 bytes, which is
common in Japanese, gets a warning, and Apple decides.

### Applying

- A plan is valid for 15 minutes and works once. Plans are kept in the memory of one server process, so a
  restart, or another replica, does not know them. Plan again in that case.
- All planned locales are read again first. If any planned field, or the existence of a planned locale, has
  changed, the result is `status: "stale"` with both texts, and nothing is written.
- Each update is read once more right before its write. Apple has no conditional write, so an edit made between
  that read and the write cannot be detected.
- Only planned fields are sent. Edits to other fields in the same locale are neither overwritten nor reported.
- Each write is sent once. HTTP 401, 403 or 429 stops the remaining writes. No write starts after 95 seconds,
  so the report is returned before the server's 180-second limit.

The call succeeds even when some writes fail, so read `status`: `applied`, `partial`, `failed` or `stale`. Each
locale has its own status:

| Locale status | Meaning |
| --- | --- |
| `applied` | Apple accepted the write and returned the requested text, in its answer or in one re-read |
| `mismatch` | Apple accepted the write but stores other text. `mismatches` shows `requested` and `stored` per field |
| `unverified` | Apple accepted the write but answered with other text, and the re-read failed or did not find the locale |
| `failed` | Apple refused the write; nothing changed |
| `stale` | The text changed just before the write; nothing was sent |
| `outcome_unknown` | Timeout, transport error or HTTP 5xx. `observed` says what the store showed afterwards |
| `not_attempted` | Not sent; see `reason` |

`written` counts only `applied` locales; `mismatched` and `unverified` are counted separately and make the plan
`partial`. Do not simply resend a mismatch, because Apple may change the text in the same way again.

To continue after a partial result, plan again with the same arguments. Only remaining differences are listed.

## Merchandising

| Area | Tools |
| --- | --- |
| Custom product pages | `list_`, `create_`, `update_app_custom_product_page_version`; `list_`, `create_`, `update_`, `delete_app_custom_product_page_localization` |
| Experiments | `list_`, `create_`, `update_`, `delete_app_store_version_experiment_treatment`; `list_`, `create_`, `delete_app_store_version_experiment_treatment_localization` |
| Media sets for both | `list_merchandising_asset_sets`, `create_merchandising_asset_set`, then the existing `upload_app_screenshot` or `upload_app_preview` |
| In-app events | `list_`, `create_`, `update_`, `delete_app_event_localization`; `set_app_event_schedule`; `upload_app_event_media`; `delete_app_event_screenshot`, `delete_app_event_video_clip` |
| App Clip card | `create_`, `update_`, `delete_app_clip_default_experience`; `list_`, `create_`, `update_`, `delete_app_clip_default_experience_localization`; `upload_`, `delete_app_clip_header_image` |
| App Clip review | `get_`, `create_`, `update_app_clip_review_detail` |
| Advanced App Clips | `create_`, `update_app_clip_advanced_experience`; `upload_`, `get_app_clip_advanced_experience_image` |
| Nominations | `list_nominations`; `get_`, `create_`, `update_`, `delete_`, `submit_nomination` |
| Search keywords | `list_search_keywords`, `add_search_keywords`, `remove_search_keywords` |

List tools use the plural name.

- `set_app_event_schedule` replaces the complete schedule. Read the current one with `get_app_event` first.
- `create_nomination` and `update_nomination` never submit. `submit_nomination` sends the nomination to Apple's
  editors and needs `expected_name` to match a nomination that is still a draft.
- Search keywords are App Store Connect keyword resources, separate from the `keywords` text field. Take IDs from
  `list_search_keywords` with `owner_type: "app"`.
- After a timeout or HTTP 5xx on a write, the error says that the outcome is uncertain. Read the resource before
  trying again.

### Media uploads

Uploads take exactly one of `file_path` or `file_data_base64`, under the same file policy as the other upload
tools: `file_path` is disabled over HTTP unless allowed directories are configured. If the transfer fails, the
error names the reserved media ID so it can be deleted. Presigned upload URLs are never returned.

## Not covered

- TestFlight App Clip invocations, asset library placements, and the deprecated v1 experiment endpoints.
- An advanced App Clip experience cannot be deleted through Apple's API. Use `removed: true`.
- Nothing here was tested against a live account. Requests were compared with Apple's OpenAPI 4.6.1.
