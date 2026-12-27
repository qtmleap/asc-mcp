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
| `build_activity` | no | yes | A build is processing or has expired |
| `beta_review` | yes | yes | External TestFlight beta review state changes |
| `beta_distribution` | yes | yes | Internal or external TestFlight distribution state changes |
| `reviewer_auth_required` | yes | yes | The reviewer session needs your attention |

For a custom selection:

```dotenv
ASC_NOTIFY_EVENTS=custom
ASC_NOTIFY_CUSTOM_EVENTS=app_store_version,review_submission_issue,reviewer_message
```

**A review submission in `COMPLETE` is not an approval.** It means the submission finished; check
the App Store version state for the outcome.

What you can receive depends on the configured credentials:

- Build, beta review and beta distribution events need API credentials.
- App Review messages and reviewer session alerts need a reviewer session.
- With only a reviewer session, version and submission states are read through that session.

## What polling does and does not report

- Each app keeps a separate baseline for versions, submissions, builds and reviewer messages. Each
  is recorded silently after its first complete read. A failed or partial read leaves it unchanged.
- Only differences between successful polls are visible. A state that appears and disappears
  between two polls is not reported.
- Build polling covers the 50 most recently uploaded builds per app and follows up on a bounded set
  of tracked, unfinished builds.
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
build numbers, states and rejection codes. Anyone with access to the channel can read them.

**Message text is excluded by default.** `ASC_NOTIFY_INCLUDE_MESSAGE_BODY=true` adds a plain-text
excerpt of up to 500 characters from Apple's message, and keeps it in the outbox until delivery ends.
The current setting is checked again before every send: after you set it to `false` and restart,
pending retries go out without the excerpt. Messages already posted are not removed.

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
