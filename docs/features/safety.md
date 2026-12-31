# Previews for outward-facing writes

Eight tools reach customers, testers, team members or App Review. Each needs a preview before it writes:

| Tool | The preview resolves |
| --- | --- |
| `submit_app_for_review` | App, version, build, open review submissions |
| `submit_review_submission` | App, submission state, every item |
| `create_beta_build_notification` | App, build, beta state, groups that get the build, number of testers |
| `invite_beta_tester` | Groups and their apps, an existing tester with the same email |
| `create_customer_review_response` | The review, and the response that would be replaced |
| `create_user_invitation` | Limited apps, an existing user or pending invitation with the same email |
| `create_app_availability` | App, current territories, territories added or no longer listed |
| `set_app_price_schedule` | App, current manual prices, customer price of each new price point |

`release_app_store_version`, `cancel_app_store_version_release` and the App Group, App Privacy and signing tools have their own confirmation and are
not changed here.

## Use

1. Call the tool with its normal arguments. `dry_run` defaults to `true`. Only GET requests are sent.
2. Check `target`, `current_state`, `proposed_change`, `requests` and `warnings`.
3. Repeat the same arguments with `dry_run: false` and the `confirmation_token`.

```json
{"review_id": "r1", "response_body": "Fixed in 2.0"}
{"review_id": "r1", "response_body": "Fixed in 2.0", "dry_run": false, "confirmation_token": "<token>"}
```

`requests` lists the exact requests in order. `submit_app_for_review` sends three. The second and third use the
ID Apple assigns in the first, shown as `${id of the created reviewSubmission}`.

**A token proves that a preview was made. It does not prove that a person approved the write.** Previews return
`human_approval_attested: false`.

## Behaviour change

A call without `dry_run` used to write at once. For these eight tools it now returns a preview with
`write_performed: false`. Automation must add the second call. There is no setting that skips it.
See the [migration guide](migration.md) for required arguments, including `create_app_availability.territory_ids`.

## When a confirmation is refused

Nothing is sent when:

- the token is missing, malformed, unknown, already used, or older than 15 minutes;
- the tool or any argument differs from the preview;
- the target or its current state changed since the preview (state is read again before the write);
- a token is given without `dry_run: false`.

For `create_beta_build_notification`, state includes the ID of every individual tester and of every tester in each
group. Replacing one tester refuses the confirmation even when all counts stay the same. In a busy public beta,
confirm soon after the preview.

A wrong argument leaves the token valid, so it can be corrected. A state change ends the token. So does the write
itself, even if it fails or its outcome is unknown: check the real state, then preview again.

Tokens are kept in memory as hashes, at most 256 at a time. A restart, or a second server process, does not know
them and refuses. State can still change between the last read and the write. Apple offers no way to lock it.

## When no token is issued

- The version or price point belongs to another app, or the platform differs from the version's platform.
- An app in `visible_app_ids` is not found.
- `create_app_availability` has no `territory_ids`; Apple's schema requires the list.
- A current-state list has more than 10 pages of 200 (50 pages for tester IDs), or fewer entries than the total Apple
  reports. A partial comparison would mislead.
- More than 500 price points or beta groups are given.
- A state read fails, or the preview cannot represent an argument.

Other concerns, such as a missing build or an existing response, are `warnings` and do not block.

Previews return selected fields only. For notifications, tester IDs are compared but never returned, and tester
names and emails are not requested. For `invite_beta_tester`, a matching tester is shown by ID and state only. Public
links are left out. Customer review text is included and is untrusted.

## Annotations

`src/safety/annotations.rs` classifies all 181 write tools of the public catalogue. A test fails if a write tool
is missing, listed twice or no longer exists.

| Effect | Tools | `destructiveHint` |
| --- | --- | --- |
| `Adds`: creates or appends, keeps existing state | 68 | `false` |
| `Replaces`: overwrites or reassigns state | 55 | `true` |
| `Removes`: deletes, removes, cancels or clears | 48 | `true` |
| `Publishes`: acts at once on people, App Review, live player data or a pre-order, or uses a device slot | 10 | `true` |

Revocable access, such as group membership and offer codes, counts as `Adds`. So do webhook pings and Xcode Cloud
runs, which only reach your own endpoint or workflow. `add_tester_to_group` can still cause an invitation email.

These 15 tools changed from `false` to `true`:

- Seven of the guarded tools (`set_app_price_schedule` was already `true`).
- `set_app_store_version_build`, `set_app_content_rights`, `update_app_info_categories`,
  `create_end_user_license_agreement`
- `create_beta_app_review_submission`, `register_device`, `submit_game_center_player_achievement`,
  `submit_game_center_leaderboard_entry`

Annotations are hints for clients. Only the eight tools above enforce a preview.

## Adding a guarded tool

Add the name to `GUARDED`, a plan in `src/safety/plan.rs`, and a case in `tests/safety_common/mod.rs`. If another
module adds an argument to a guarded tool, its plan must build the same request. Until then the preview refuses
that argument. The tests compare the previewed requests with those sent.
