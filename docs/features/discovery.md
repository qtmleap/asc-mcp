# Tool discovery and access policy

Settings that decide which tools a server offers and which apps they may touch (gap analysis items S4 and L1).
They apply to stdio, HTTP and `asc-mcp tools` alike. With none of them set, every configured tool is listed, as
before.

| Variable | Value | Effect |
| --- | --- | --- |
| `ASC_READ_ONLY` | `true` or `false` | Hides and refuses every tool that is not annotated `readOnlyHint: true` |
| `ASC_TOOLSETS` | comma-separated toolsets, `default` or `all` | Lists only these toolsets |
| `ASC_TOOLS_ALLOW` | comma-separated tools or toolsets | Enables these in addition to `ASC_TOOLSETS`; alone, enables only these |
| `ASC_TOOLS_DENY` | comma-separated tools or toolsets | Disables these, whatever else is set |
| `ASC_APP_ALLOWLIST` | comma-separated numeric app IDs | Refuses calls outside these apps |

Order of precedence: deny list, read-only mode, then toolsets and allow list.

A malformed value stops startup and names the variable. That includes a variable that is set but empty, an
unknown toolset and a misspelt tool name; ignoring one could leave a tool enabled that you meant to disable.
Restart the server after a change.

Recommended for a client that only runs releases and TestFlight:

```sh
ASC_TOOLSETS=default
```

## Toolsets

| Toolset | Contents |
| --- | --- |
| `core` | Apps, territories, categories, API key status, `search_tools` |
| `release` | App Store versions, builds, submissions, review details, phased and manual release |
| `metadata` | Store texts, screenshots, previews, product pages, experiments, age rating, customer reviews |
| `testflight` | Beta groups, testers, beta review, feedback, build delivery |
| `commerce` | Prices, availability, in-app purchases, subscriptions, offers, sandbox testers |
| `gamecenter` | Game Center |
| `reports` | Sales, finance, analytics, performance, diagnostics |
| `signing` | Bundle IDs, capabilities, certificates, profiles, devices, notarization, Fastlane match |
| `ci` | Xcode Cloud |
| `admin` | Users, invitations, webhooks, alternative distribution, and any tool without a better place |
| `reviewer` | App Review messages, rejections, App Privacy (Apple ID session) |
| `portal` | Developer Portal App Groups and pinned capabilities (separate opt-in) |

A tool can be in more than one toolset: `list_builds` is in `release` and `testflight`. Toolsets do not imply each
other, so combine `core` with a workflow, for example `ASC_TOOLSETS=core,testflight`. A toolset never enables a
surface whose credential is not configured.

`default` is a fixed list of 44 tools for a routine release, TestFlight and reading App Review feedback. A test
keeps it under 60 KB of JSON; it was about 52 KB when introduced, against about 550 KB for everything.
It is opt-in: an unset `ASC_TOOLSETS` still means `all`, so existing clients keep their tools.

## Finding and enabling tools

`search_tools` is added when any setting above is present. It takes a task in plain English and returns names,
purpose, toolsets, required credential (`api_key`, `apple_id_session`, `developer_session`, `fastlane_match` or
`none`), whether the tool changes state, and whether it is enabled. It also finds disabled tools and says which
setting enables them. Without arguments it lists the toolsets. It works offline.

The toolset filter does not apply to it, so remove it with `ASC_TOOLS_DENY=search_tools` if you do not want it.
Ranking is by words, not meaning. A test checks 20 everyday tasks against the first five results; it does not
measure which tool a model then picks.

Calling a disabled tool by name returns an error that names the setting, or the toolset that enables it.

## Read-only mode

The check runs before argument validation, previews and HTTP (the app allowlist runs after validation), so a refused write never reaches Apple. A test calls
every write tool and counts zero requests. Another test compares the annotation of each recipe-based catalogue tool
with its HTTP method; tools without a recipe rely on their annotation.

Tools that only change local state, such as `check_reviewer_updates`, count as writes. So does
`sync_fastlane_match`, including a local-only sync, because it installs certificates and profiles.

## Cursors

A `cursor` must be the `next_cursor` (or Apple's `links.next`) that the same tool returned, unchanged and with the
same IDs. A cursor for another path, or for
another app or parent ID, is refused before HTTP. This is always on. Before, `list_apps` would follow a cursor to
`/v1/users`.

## App allowlist

Every resource a call names must belong to a listed app. The server:

1. compares app IDs in the path, filters, body and arguments with the list, without a request;
2. for other resources, follows Apple's parent links with GET requests (for example screenshot, set, localization,
   version, app) and refuses the call unless they end at a listed app;
3. refuses everything else.

One foreign build among several is enough to refuse the call. With a cursor, the app filter inside the cursor
counts, not the `app_id` argument next to it. Expect up to six extra GET requests for each named resource.

Refused, because the app cannot be determined:

- account-wide data: users, certificates, devices, Bundle ID creation, sales and finance reports, notarization;
- resources without a parent link in Apple's OpenAPI 4.6.1: in-app purchases, subscriptions, customer reviews by ID,
  build uploads, analytics report requests, app events and others;
- `get_reviewer_messages`, which takes only a thread ID, and tools that cover every visible app;
- `list_apps` without `filter: {"id": [...]}`;
- `sync_fastlane_match`: match selects Bundle IDs, which are not resolved to an app;
- newer tools that have not been reviewed for this check. `BY_ARGUMENTS` in `src/discovery/apps.rs` lists the
  reviewed ones.

`apply_metadata_plan` takes only a plan ID and is allowed: `plan_metadata_update` checks every version and app info
when it makes the plan, and the plan stays in the server process under a random, single-use ID. An unknown
plan ID fails before any request.

Territories, categories, `search_tools`, `get_review_connection_status` and `get_fastlane_match_status` stay
available.

The parent links come from Apple's specification and were tested offline; they were **not verified live**. A wrong
link makes a call fail, not pass. The allowlist limits what tools are asked to do. It does not replace an API key
restricted to the apps, because Apple still accepts the key for everything it covers.

## HTTP

`POST /mcp` uses the same checks. `POST /v1/builds/upload` counts as `upload_build` and must call
`Server::authorize` before it contacts Apple.

## Command line

`asc-mcp tools` prints the list of a stdio server with the same environment, including provisioning, notary, upload and
release tools that it used to leave out. If the API key settings are incomplete it prints a note on stderr and
lists what remains, although the server would not start. `asc-mcp version` prints the version the server reports,
including the source commit (see [provenance](provenance.md)).

Fastlane match is offered on stdio only, so `asc-mcp tools` lists its tools when they are enabled but an HTTP server
with the same environment does not. `asc-mcp validate` accepts a configuration that enables only Fastlane match.
