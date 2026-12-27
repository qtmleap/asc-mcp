# TestFlight management

Tools for gap T1, built on the official App Store Connect API. Beta operations are identical in the
OpenAPI 4.4.1 and 4.6.1 copies. Nothing here has been verified against Apple; tests use a loopback mock.

## Tools

| Tool | Request |
| --- | --- |
| `create_beta_group` (extended) | `POST /v1/betaGroups` |
| `update_beta_group` | `PATCH /v1/betaGroups/{id}` |
| `remove_testers_from_group` | `DELETE /v1/betaGroups/{id}/relationships/betaTesters` |
| `remove_builds_from_beta_group` | `DELETE /v1/betaGroups/{id}/relationships/builds` |
| `update_build` | `PATCH /v1/builds/{id}` |
| `set_build_individual_testers` | `POST` or `DELETE /v1/builds/{id}/relationships/individualTesters` |
| `list_build_individual_testers` | `GET /v1/builds/{id}/individualTesters` |
| `resend_beta_invitation` | `POST /v1/betaTesterInvitations` |
| `get_beta_app_review_detail` | `GET /v1/apps/{id}/betaAppReviewDetail` |
| `update_beta_app_review_detail` | `PATCH /v1/betaAppReviewDetails/{id}` |
| `get_beta_tester_usage_metrics` | `GET /v1/apps/{id}` or `/v1/betaGroups/{id}` `/metrics/betaTesterUsages` |
| `get_individual_beta_tester_usage` | `GET /v1/betaTesters/{id}/metrics/betaTesterUsages` |
| `get_beta_public_link_metrics` | `GET /v1/betaGroups/{id}/metrics/publicLinkUsages` |
| `get_beta_recruitment_criteria` | `GET /v1/betaGroups/{id}/betaRecruitmentCriteria` |
| `list_beta_recruitment_criterion_options` | `GET /v1/betaRecruitmentCriterionOptions` |
| `check_beta_recruitment_compatible_build` | `GET /v1/betaGroups/{id}/betaRecruitmentCriterionCompatibleBuildCheck` |

## From upload to testers

1. `upload_build`, then `get_build` until `processingState` is `VALID`.
2. `update_build` with `uses_non_exempt_encryption`. Ask the app owner for the answer.
3. `add_builds_to_beta_group` (or `set_build_individual_testers`).
4. External testing: `get_beta_app_review_detail`, `update_beta_app_review_detail`, then
   `create_beta_app_review_submission`.
5. After approval, `create_beta_build_notification`.

## Removing and withdrawing

- Out of one group: `remove_testers_from_group`. The tester and other memberships stay.
- Out of TestFlight entirely: `remove_beta_tester`.
- A build out of one group: `remove_builds_from_beta_group`.
- A bad build everywhere: `update_build` with `expired: true`. This cannot be undone.

## Behaviour and limits

- `create_beta_group` still accepts the old arguments. Explicit `false` values are now sent instead of
  dropped, and `feedback_enabled` still defaults to `true`. Internal groups with a public link are
  refused locally. The fields come from Apple's create schema; the other checkout's source was not
  available to compare.
- New tools reject unknown and `null` arguments. PATCH tools need at least one field.
- A non-empty demo account password is returned as `[redacted]`, and that placeholder is refused as input.
  This covers these two tools only, not `include` reads through other tools.
- `resend_beta_invitation` and adding individual testers can email people immediately. Writes are never
  retried. Apple's schema marks the invitation's `betaTester` relationship deprecated, but it is the
  only way to name the recipient.
- Individual testers are added or removed explicitly. Apple offers no replace operation.
- Recruitment criteria are read-only here; creating or changing them is not implemented.
- `limit` on the three metrics tools is forwarded as given. Apple may reject it without grouping or filters,
  as it does for `get_beta_build_usage_metrics`; not verified live.
- Tester and invitation results contain personal data.
