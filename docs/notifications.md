# Slack and Discord notifications

`asc-mcp serve-http` can poll App Store Connect and post changes to a Slack or Discord incoming
webhook. It is off by default. `serve` (stdio) and the other CLI commands never send notifications.

## Minimal setup

1. Create an incoming webhook in Slack or Discord. Treat its URL as a secret: anyone who has it can
   post to that channel.
2. Configure App Store Connect API credentials, a [reviewer session](docker-sidecar.md), or both.
3. Set at least one webhook URL and start (or restart) `serve-http`.

**Docker Compose:** add the setting to the private `~/.config/asc-mcp/runtime.env`. The file is read
literally, so do not quote the value.

```dotenv
ASC_NOTIFY_SLACK_WEBHOOK_URL=https://hooks.slack.com/services/YOUR/WEBHOOK/PATH
```

```sh
./script/docker/compose.sh standalone up -d --build --force-recreate asc-mcp
```

**Native:**

```sh
export ASC_NOTIFY_DISCORD_WEBHOOK_URL='https://discord.com/api/webhooks/YOUR_ID/YOUR_TOKEN'
asc-mcp serve-http --addr 127.0.0.1:8080
```

Replace the placeholders with your own URL. Setting both variables sends to both destinations.

**No message on startup is expected.** The first successful read only records the current state.
There is no test-send command, so the first message arrives with the first change you have selected.

## Settings

| Variable | Default | Accepted values |
| --- | --- | --- |
| `ASC_NOTIFY_SLACK_WEBHOOK_URL` | unset | A Slack incoming webhook URL (see below) |
| `ASC_NOTIFY_DISCORD_WEBHOOK_URL` | unset | A Discord webhook URL (see below) |
| `ASC_NOTIFY_APP_IDS` | unset | Up to 50 comma-separated numeric app IDs, all within `ASC_APP_ALLOWLIST` if that is set. See [App scope](#app-scope) |
| `ASC_NOTIFY_LOCALE` | `en` | `en`, `en-*`, `ja`, `ja-*` |
| `ASC_NOTIFY_EVENTS` | `important` | `important`, `all` or `custom` |
| `ASC_NOTIFY_CUSTOM_EVENTS` | unset | Comma-separated event names. Required with `custom`, rejected otherwise |
| `ASC_NOTIFY_CONFIG_PATH` | unset | Path to an optional YAML file of [status filters](#status-filters-notificationsyaml) |
| `ASC_NOTIFY_INCLUDE_MESSAGE_BODY` | `false` | `true`, `1`, `false` or `0` |
| `ASC_NOTIFY_POLL_INTERVAL_SECS` | `300` | `60` to `86400` seconds |

With neither webhook URL set, notifications are completely disabled: the other `ASC_NOTIFY_*`
variables are ignored, even if they hold invalid values. With a webhook URL set, an invalid setting,
or having neither API credentials nor a reviewer session configured, stops `serve-http` at startup.
Settings are read at startup, so restart the server after changing them.

## App scope

`ASC_APP_ALLOWLIST` also limits which apps notifications report on:

| `ASC_APP_ALLOWLIST` | `ASC_NOTIFY_APP_IDS` | Apps reported |
| --- | --- | --- |
| unset | unset | Visible apps, up to 50 |
| unset | set | The listed apps |
| 50 or fewer apps | unset | Every allowlisted app |
| set | set | The listed apps. An ID outside the allowlist stops startup |
| more than 50 apps | unset | None: startup stops until you list up to 50 of them |

The allowlist is read as for tools: a value that is set but has no entries, or has a non-numeric
entry, never means "all apps". It stops startup. App IDs that the credentials cannot see are
skipped. Other tool restrictions, such as `ASC_TOOLSETS` or `ASC_TOOLS_DENY`, do not affect
notifications.

## Events

| Event name | `important` | `all` | Reports |
| --- | --- | --- | --- |
| `app_store_version` | yes | yes | Major or unrecognized App Store version states |
| `app_store_version_minor` | no | yes | Routine App Store version states |
| `review_submission_issue` | yes | yes | A review submission with unresolved issues |
| `review_submission` | no | yes | Other review submission states |
| `reviewer_message` | yes | yes | A new or updated App Review message from Apple |
| `build_processed` | yes | yes | Build processing finished, failed, was invalid or has an unknown state |
| `build_activity` | no | yes | A build is processing |
| `build_expired` | no | no | A TestFlight build has expired |
| `beta_review` | yes | yes | External TestFlight beta review state changes |
| `beta_distribution` | yes | yes | Internal or external TestFlight distribution state changes |
| `reviewer_auth_required` | yes | yes | The reviewer session needs your attention |
| `customer_review` | yes | yes | A new or edited App Store customer review |

For a custom selection:

```dotenv
ASC_NOTIFY_EVENTS=custom
ASC_NOTIFY_CUSTOM_EVENTS=app_store_version,review_submission_issue,reviewer_message
```

**TestFlight expiry is off by default**, also with `ASC_NOTIFY_EVENTS=all`. To receive it, name
`build_expired` in a custom selection (which then sends only the events it names):

```dotenv
ASC_NOTIFY_EVENTS=custom
ASC_NOTIFY_CUSTOM_EVENTS=build_processed,beta_review,beta_distribution,build_expired
```

Alternatively, add `EXPIRED` or `'*'` to a TestFlight [status filter](#status-filters-notificationsyaml).

**A review submission in `COMPLETE` is not an approval.** It means the submission finished; check
the App Store version state for the outcome.

What you can receive depends on the configured credentials:

- Build, beta review, beta distribution and customer review events need API credentials.
- App Review messages and reviewer session alerts need a reviewer session.
- With only a reviewer session, version and submission states are read through that session.

## Status filters (`notifications.yaml`)

An optional YAML file selects TestFlight and App Store statuses, globally and per app. Without it,
the event settings above apply unchanged. It holds filters only: webhook URLs, app scope and the
other settings stay in the environment. Start from
[`config/notifications.sample.yaml`](../config/notifications.sample.yaml).

```yaml
notifications:
  testflight:
    statuses: [VALID, FAILED, INVALID, IN_BETA_TESTING, BETA_APPROVED, BETA_REJECTED]
  app_store:
    statuses: [IN_REVIEW, PENDING_DEVELOPER_RELEASE, REJECTED, UNRESOLVED_ISSUES]

apps:
  com.example.muted:       # bundle ID
    testflight:
      statuses: []         # mute TestFlight for this app
  com.example.verbose:
    testflight:
      statuses: ['*']      # everything, including EXPIRED
```

Each status change is checked against the first `statuses` value that is set:

1. `apps.<bundle_id>.testflight.statuses` or `apps.<bundle_id>.app_store.statuses`
2. `notifications.testflight.statuses` or `notifications.app_store.statuses`
3. Otherwise (omitted or `null`), `ASC_NOTIFY_EVENTS`

| `statuses` | Sends |
| --- | --- |
| omitted or `null` | Whatever the next level selects |
| `[]` | Nothing for this domain |
| `['*']` | Every status, including `EXPIRED` and states Apple adds later. Keep the quotes |
| `[A, B]` | Only the listed statuses |

A list or `'*'` **replaces** `ASC_NOTIFY_EVENTS` for that domain, in both directions: it can send
statuses the environment excludes, and it drops unlisted ones, including `EXPIRED` even if
`build_expired` is selected. `reviewer_message`, `reviewer_auth_required` and `customer_review` are
not status events: `notifications.yaml` neither selects nor mutes them, and they always follow
`ASC_NOTIFY_EVENTS`.

Entries under `apps` do not change [which apps are watched](#app-scope). If an app's bundle ID is not
known, its override cannot match and the global and environment settings apply.

### Status names

Names are case-sensitive. Names joined by `=` are aliases: listing either one matches both, and the
message still shows Apple's exact state.

**`testflight`** (build processing and expiry, beta review, internal and external distribution):

- `PROCESSING`, `VALID`, `FAILED`, `INVALID`, `EXPIRED`
- `PROCESSING_EXCEPTION`, `MISSING_EXPORT_COMPLIANCE`, `IN_EXPORT_COMPLIANCE_REVIEW`,
  `READY_FOR_BETA_SUBMISSION`, `READY_FOR_BETA_TESTING`, `IN_BETA_TESTING`, `NOT_APPLICABLE`
- `WAITING_FOR_REVIEW` = `WAITING_FOR_BETA_REVIEW`
- `IN_REVIEW` = `IN_BETA_REVIEW`
- `REJECTED` = `BETA_REJECTED`
- `APPROVED` = `BETA_APPROVED`

**`app_store`**, version states:

- `PREPARE_FOR_SUBMISSION`, `READY_FOR_REVIEW`, `WAITING_FOR_REVIEW`, `IN_REVIEW`, `ACCEPTED`,
  `PENDING_DEVELOPER_RELEASE`, `PENDING_APPLE_RELEASE`, `PENDING_CONTRACT`,
  `PREORDER_READY_FOR_SALE`, `REJECTED`, `METADATA_REJECTED`, `INVALID_BINARY`,
  `DEVELOPER_REJECTED`, `DEVELOPER_REMOVED_FROM_SALE`, `REMOVED_FROM_SALE`,
  `WAITING_FOR_EXPORT_COMPLIANCE`, `REPLACED_WITH_NEW_VERSION`, `NOT_APPLICABLE`
- `READY_FOR_SALE` = `READY_FOR_DISTRIBUTION`
- `PROCESSING_FOR_APP_STORE` = `PROCESSING_FOR_DISTRIBUTION`

**`app_store`**, review submission states: `READY_FOR_REVIEW`, `WAITING_FOR_REVIEW`, `IN_REVIEW`,
`UNRESOLVED_ISSUES`, `CANCELING`, `COMPLETING`, `COMPLETE`.

### Loading the file

**Docker Compose:** save it as `~/.config/asc-mcp/credentials/notifications.yaml`, which is already
mounted read-only, and add the container path to `runtime.env`. No Compose file change is needed.

```dotenv
ASC_NOTIFY_CONFIG_PATH=/run/asc-mcp/notifications.yaml
```

```sh
./script/docker/compose.sh standalone up -d --build --force-recreate asc-mcp
```

**Native:**

```sh
export ASC_NOTIFY_CONFIG_PATH=/absolute/path/notifications.yaml
```

The file is read once at startup, so restart the server after editing it. If the path is set and a
webhook URL is configured, a missing, unreadable or invalid file stops startup. Unknown keys or
status names, `'*'` mixed with other names, repeated or malformed bundle IDs, more than 200 apps or
64 entries in one list, files over 64 KiB, `%TAG` directives and text that is not UTF-8 are invalid.
YAML anchors and aliases work, but everything they repeat counts towards these limits. Errors give a
position or section, never file contents. An empty or comments-only file changes nothing.

## What polling does and does not report

- Each app keeps a separate baseline for versions, submissions, builds, reviewer messages and
  customer reviews. Each is recorded silently after its first complete read, so upgrading does not
  announce existing reviews. A failed or partial read leaves it unchanged.
- Changes you filtered out still update the baseline, so selecting them later does not replay them.
- Only differences between successful polls are visible. A state that appears and disappears
  between two polls is not reported.
- Build polling covers the 50 most recently uploaded builds per app and follows up on a bounded set
  of tracked, unfinished builds.
- Customer review polling covers the 100 most recently created reviews per app, in at most two
  requests of 50. An edit to an older review is not reported, and neither are new reviews pushed
  past the newest 100 between two polls.
- A review is reported again when its rating, title or body changes. Developer responses are not
  reported.
- A review that Apple returns in an unreadable form is skipped and logged without its content.
- If `customer_review` is not selected, no customer review requests are made, and its baseline is
  cleared so re-enabling it later seeds silently without replaying missed reviews.
- This is not an uptime monitor. Apple API failures do not produce a notification.
- Each poll makes several requests per app. Lengthen the interval or list fewer apps if that is too
  much for your Apple rate limit.

## Delivery and retries

Changes are saved to an on-disk outbox before they are sent. Network errors, timeouts and HTTP
`408`, `429` and `5xx` responses are retried with exponential backoff (30 seconds, doubling to at
most 15 minutes); `429` honors `Retry-After`, up to one hour. Retries happen during polls, so a long
poll interval also delays them.

A pending notification is dropped after any other `4xx` response, 12 attempts or 24 hours. The
outbox holds at most 200 items, so a long outage can lose notifications. Removing or changing a
webhook URL discards its pending items.

Pending notifications are checked again against the current event settings and status filters before
every send. After you tighten either and restart, retries that are no longer selected are discarded
unsent. This includes queued expiry notices unless expiry is now enabled.

**Delivery is at-least-once while retrying, not exactly-once.** Incoming webhooks have no
idempotency key, so if a timeout or connection reset happens after Slack or Discord accepted a
message, the retry posts it again.

## Reviewer session alerts

Which setting applies depends on `ASC_REVIEW_RENEWAL_WAIT_SECS`:

- **Above 0** (automatic renewal; Docker Compose defaults to 30): you are alerted only when the
  renewal helper reports that it needs you, such as for Apple verification or rejected credentials.
  Cooldowns, refused reads that will be retried, HTTP `403`, server errors and a missing renewal
  status do not alert.
- **`0`** (renewal disabled): you are alerted when the session is missing or rejected. HTTP `403`,
  server errors and timeouts do not alert.

> If you do not run the [macOS renewal helper](docker-sidecar.md#log-in-or-renew-the-reviewer-session)
> (for example on Linux), set `ASC_REVIEW_RENEWAL_WAIT_SECS=0`. Otherwise nothing reports that
> renewal is needed, and an expired session can go unnoticed.

An alert is not repeated for the same session. It re-arms only after a live Apple read succeeds.
Recovery itself sends no message.

Notification polling only reads. It never replies to Apple and does not change what
`check_reviewer_updates` or `acknowledge_reviewer_updates` consider seen.

## Privacy and security

Notifications leave your machine. They can contain app names, bundle IDs, resource IDs, version and
build numbers, states and rejection codes, and for customer reviews the star rating, earlier rating
and territory. Anyone with access to the channel can read them.

**Message text is excluded by default.** `ASC_NOTIFY_INCLUDE_MESSAGE_BODY=true` adds a plain-text
excerpt of up to 500 characters from Apple's message, and keeps it in the outbox until delivery ends.
The current setting is checked again before every send: after you set it to `false` and restart,
pending retries go out without the excerpt. Messages already posted are not removed.

The same setting covers customer reviews. By default neither their title nor their body is sent.
When enabled, both are added as one sanitized plain-text excerpt of up to 500 characters (the title
is limited to 120 first), with secrets redacted and mentions, links and markup neutralized. Reviewer
nicknames are never included. The state file keeps only a rating, a date and a fingerprint for each
review; review text is stored only in pending outbox items while the setting is enabled.

Only these webhook URL forms are accepted, with no port, user information, query string or fragment:

- `https://hooks.slack.com/services/<a>/<b>/<c>`
- `https://discord.com/api/webhooks/<id>/<token>`
- `https://discordapp.com/api/webhooks/<id>/<token>`

The sender does not follow redirects. Webhook URLs are not logged or written to notification state.
Discord mentions are disabled, `@` in Apple-supplied or other external text is neutralized, and
Slack control characters in that text are escaped.

## State

Baselines and pending notifications are stored in `notify-state.json` in the reviewer state
directory, even if you use API credentials only: `ASC_REVIEW_STATE_ROOT` if set, otherwise
`$HOME/Library/Application Support/ASC MCP/`. Docker Compose keeps it on the persistent `/state`
mount.

Keep this directory across restarts. Without the file, the next poll records a new silent baseline
and pending retries are lost. Run one notifying server per webhook: servers with separate state
directories post duplicate notifications.
