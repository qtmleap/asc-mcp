# Xcode Cloud, Game Center and distribution tools

Covers the X1 and G1 gaps. Every route is a fixed entry in `src/expansion/diagnostics/`, and tests check the
paths and body fields against the bundled Apple OpenAPI 4.4.1. None of it has been run against Apple.

## Why did a build fail?

`diagnose_ci_build_run` takes a `build_run_id` and returns the run, each failing action with its issues,
failed tests and artifact metadata, and a summary of the other actions.

| Bound | Value |
| --- | --- |
| Actions read | first 200 |
| Failing actions expanded | `max_actions`, default 10, maximum 20 |
| Issues and failed tests returned per action | `max_items`, default 25, maximum 100 |
| Pages of 200 scanned per action | issues 3, test results 5, artifacts 1 |
| Message length | 1000 characters |
| Deadline for action expansion, from the start of the call | 120 seconds |

At the deadline, reads in flight are cancelled and no further action is expanded. The result is still returned,
with `timed_out: true` and everything gathered so far. A section cut off between pages keeps the pages it read
and is marked `timed_out` and `truncated`. The initial run and action list reads are not covered by this
deadline.

`truncated`, `omitted_failing_actions` and `unavailable` say what is missing. A section that could not be read
is never shown as empty. Issue, test and commit text is untrusted data.

For more, page through `list_ci_build_actions`, `list_ci_issues`, `list_ci_test_results` and
`list_ci_artifacts`.

## Starting a run

`start_ci_build_run` needs `workflow_id` and accepts at most one of `git_reference_id`, `branch`, `tag`,
`pull_request_id` or `rebuild_of_build_run_id`, plus `clean`.

- `branch` and `tag` are exact names, looked up in the first 2000 references of the workflow's repository.
  Nothing is started if more than one reference matches, if the match has no valid ID, or if the repository has
  more references than were read and the match is not by canonical name (`refs/heads/…`). Use
  `git_reference_id` then.
- A rebuild checks that the old run belongs to `workflow_id`, then sends only the old run to Apple.
- The result carries `resolved.git_reference`, `resolved.commit_sha` and `resolved.status`:
  `resolved`, `commit_pending` (Apple has not set the commit yet) or `readback_failed`. The run exists in all
  three cases, so do not start it again.

## Workflows and repositories

`create_ci_workflow`, `update_ci_workflow` and `delete_ci_workflow` use typed arguments. Nested objects
(`actions` and the start conditions) keep Apple's camelCase names. In an update, supplied arrays and objects
replace the old value, and `null` removes a start condition.

IDs come from `list_ci_products`, `list_scm_repositories`, `list_ci_product_repositories`,
`get_ci_workflow_repository`, `list_ci_xcode_versions`, `list_ci_macos_versions`,
`list_scm_git_references` and `list_scm_pull_requests`.

## Game Center

- Versions: list and create achievement and leaderboard versions.
- Localizations: list, create, update and delete them per version.
- Images: get and delete per localization, `upload_game_center_achievement_image` and
  `upload_game_center_leaderboard_image`.
- Groups: list, get, create, rename and delete; `list_game_center_group_resources`;
  `set_game_center_detail_group`.
- Matchmaking: queues, rule sets, rules and teams, and `get_game_center_matchmaking_metrics`.

`filter_result` takes `MATCHED`, `CANCELED` or `EXPIRED` for the queue request metrics. Boolean rule results
have a separate filter of the same name that takes the rule result value.

## Paging

List tools take `limit`, or `cursor` for a following page. Passing both is refused because the cursor already
carries the page size.

## Alternative distribution and routing

- Domains: list, get, create and delete.
- Packages: request one for a version, then read its versions, variants and deltas.
- `create_alternative_distribution_key` requires `public_key`. A missing or blank key is refused before any
  request.
- `upload_routing_app_coverage` reserves, uploads and commits a coverage file.

## Uploads and secrets

Uploads here accept only `file_data_base64`, at most 8 MiB, so no local file is read. Chunks go only to Apple
HTTPS storage hosts and are sent once. The upload operations must cover the file exactly once, with no gap or
overlap, or nothing is sent.

A failure after reservation names the reserved ID. If a chunk fails or Apple rejects the commit, delete that
reservation before retrying. If the commit outcome is unknown (timeout, lost connection, 5xx or an unreadable
reply), the asset may be committed: check its state before deleting or retrying.

Artifact and package download URLs, key blobs and upload operations are replaced with `[REDACTED]`.

## Not covered

- There is no way to download a CI artifact or an alternative distribution package, because the URL is
  redacted.
- Matchmaking rule set tests, Game Center releases, app versions, score moderation and creating a Game Center
  detail have no tools.
- Marketplace webhooks have no tools. Apple marks them deprecated and they take a secret argument.
- `get_alternative_distribution_package` hides signed URLs unless `include_signed_urls` is set.
- Per-user visible apps and background asset review items belong to the store feature.
