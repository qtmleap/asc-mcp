# Fastlane `match` (opt-in, macOS, stdio, readonly)

Two tools install existing signing certificates and provisioning profiles from your `match` git repository onto the
Mac that runs `asc-mcp serve`. The feature is off by default. It has been tested only against a mock executable,
never against a real Fastlane or match repository.

> **Trust warning:** `Matchfile` and `Appfile` are Ruby code, and Fastlane evaluates them with access to your match
> secrets. Keep both files, and the `fastlane` executable, where no agent or untrusted user can write to them.

## Limitations

- Native macOS and stdio only. The tools are never listed or dispatched over HTTP, and do not sync in Docker.
- Readonly sync only. It cannot create, renew, revoke or delete (`nuke`) anything.
- Git storage only, with a directly installed Fastlane 2.237.0 or later. No Bundler or `Gemfile`.
- Only copies of the `Matchfile` and optional `Appfile` are staged, in a private temporary directory. Relative
  paths in them, `Fastfile` lanes, plugins, custom actions and `.env` files are not supported.
- One sync at a time in each server process.
- No profile counts, names or Fastlane logs are returned.
- On timeout or cancellation the process group is stopped. A `git` process that Fastlane started in a separate
  terminal session may outlive it.

## Setup

Set these in the MCP server's environment, then restart it. No App Store Connect API key is needed for match alone.

```json
{
  "mcpServers": {
    "asc-mcp": {
      "command": "/absolute/path/to/asc-mcp",
      "args": ["serve"],
      "env": {
        "ASC_FASTLANE_MATCH_ENABLED": "true",
        "ASC_FASTLANE_MATCH_MATCHFILE": "/absolute/path/to/fastlane/Matchfile"
      }
    }
  }
}
```

Supply `MATCH_PASSWORD` and git credentials through the environment that starts the server. Do not commit them in
a client configuration file. For SSH, the key must already be in your agent (`SSH_AUTH_SOCK`) or usable without a
prompt, and the host must be in `known_hosts`. Nothing can answer a password or host-key prompt.

| Variable | Default | Rule |
| --- | --- | --- |
| `ASC_FASTLANE_MATCH_ENABLED` | `false` | `true`, `1`, `false` or `0`. When off, the other `ASC_FASTLANE_MATCH_*` values are ignored |
| `ASC_FASTLANE_MATCH_MATCHFILE` | none, required | Absolute path to a regular file, not a symlink or world-writable, at most 64 KiB |
| `ASC_FASTLANE_MATCH_APPFILE` | none | Same rules |
| `ASC_FASTLANE_MATCH_BIN` | `/opt/homebrew/bin/fastlane`, else `/usr/local/bin/fastlane` | Absolute path to an executable named `fastlane`, not world-writable |
| `ASC_FASTLANE_MATCH_ALLOWED_TYPES` | `development,adhoc,appstore` | Also accepts `enterprise`, `developer_id` |
| `ASC_FASTLANE_MATCH_ALLOWED_PLATFORMS` | `ios,macos,catalyst` | Subset of these |
| `ASC_FASTLANE_MATCH_TIMEOUT_SECS` | `120` | 15 to 150 |

An invalid value stops startup. The files and executable are pinned at startup: restart after changing the
`Matchfile` or `Appfile`, or after upgrading Fastlane.

Fastlane receives a cleared environment with fixed basics plus, when set, `SSH_AUTH_SOCK`, `MATCH_PASSWORD`,
`MATCH_KEYCHAIN_NAME`, `MATCH_KEYCHAIN_PASSWORD`, `MATCH_GIT_BASIC_AUTHORIZATION`,
`MATCH_GIT_BEARER_AUTHORIZATION` and `MATCH_GIT_PRIVATE_KEY`. Server credentials and `MATCH_FORCE*` are not passed.

## Use

1. Call `get_fastlane_match_status` and check that `ready` is `true`. If not, read `blocking_reasons`. `ready` does
   not prove that the repository password or git access work; `auth_configured` only says which settings exist.
2. Preview with `sync_fastlane_match`. This runs the checks but not the sync:

   ```json
   {"type": "appstore", "platform": "ios", "dry_run": true}
   ```

3. Repeat without `dry_run` to sync. A success reports `status: "completed"`.

The sync always runs as:

```text
fastlane match <type> --platform <platform> --storage_mode git --readonly true --force false
  --force_for_new_devices false --force_for_new_certificates false --renew_expired_certs false
```

"Readonly" refers to the match repository and the Developer Portal. The sync still writes to your Keychain and
provisioning profile directory, so it counts as a write:

- `ASC_READ_ONLY=true` blocks sync; status stays available.
- `ASC_APP_ALLOWLIST` blocks sync, because match selects apps that the server cannot verify.
- Both tools are in the `signing` toolset, not `default`. `ASC_TOOLS_DENY` can switch either off.

## Errors

| Code | What to do |
| --- | --- |
| `macos_only`, `stdio_only` | Run `asc-mcp serve` natively on a Mac |
| `type_not_allowed`, `platform_not_allowed` | Use an allowed value, or have the operator widen the setting |
| `match_busy` | Wait for the current sync, then check status |
| `config_drift`, `fastlane_binary_changed` | Review the change, then restart the server |
| `fastlane_version_unsupported` | Upgrade to Fastlane 2.237.0 or later, then restart |
| `fastlane_launch_failed` | Check that the executable runs for the server's user |
| `match_password_invalid` | Check `MATCH_PASSWORD` |
| `git_access_failed` | Check the repository URL, credentials and `known_hosts` |
| `keychain_import_failed`, `keychain_error` | Unlock the keychain, or set the `MATCH_KEYCHAIN_*` values. Can occur although Fastlane exited 0 |
| `readonly_missing_assets` | The repository lacks the certificate or profile. Create it outside `asc-mcp` |
| `match_configuration_error` | Fix the `Matchfile`, for example a relative path or a missing app identifier |
| `cancelled`, `timeout` | Check the Keychain and profiles before retrying; the sync may be partial |
| `fastlane_failed` | Unclassified. Run the same command in a terminal to see the log |

The status tool's `last_run` holds the latest result until the server restarts.
