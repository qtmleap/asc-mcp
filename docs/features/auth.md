# Public API authentication

Covers gap A1. Credentials are chosen once, when the server starts; no tool argument can change them.

## One key from the environment

| Variable | Team key | Individual key |
| --- | --- | --- |
| `ASC_KEY_TYPE` | unset or `team` | `individual` (required) |
| `ASC_ISSUER_ID` | required | must be unset |
| `ASC_KEY_ID` | required | required |
| `ASC_PRIVATE_KEY_PATH` | required | required |

Both use an ES256 JWT with a 15 minute lifetime and audience `appstoreconnect-v1`. Team keys send `iss`;
Individual keys send `sub: "user"` and no `iss`. A missing issuer alone never selects an Individual key.

Apple documents that Individual keys cannot use provisioning endpoints, Sales and Finance, or `notarytool`, and
act with the roles and app access of their user. The server does not hide those tools.

## Named profiles

For several teams, set `ASC_PROFILES_PATH` to a JSON file and `ASC_PROFILE` to one of its names:

```json
{
  "profiles": {
    "acme": {
      "key_type": "team",
      "issuer_id": "00000000-0000-0000-0000-000000000000",
      "key_id": "XXXXXXXXXX",
      "private_key_path": "/private/path/AuthKey_XXXXXXXXXX.p8"
    },
    "personal": {
      "key_type": "individual",
      "key_id": "YYYYYYYYYY",
      "private_key_path": "/private/path/AuthKey_YYYYYYYYYY.p8"
    }
  }
}
```

- There is no default, even with a single profile. The server does not start without a known `ASC_PROFILE`.
- The file cannot be combined with `ASC_KEY_TYPE`, `ASC_ISSUER_ID`, `ASC_KEY_ID` or `ASC_PRIVATE_KEY_PATH`.
- Every entry is validated: unknown fields, repeated names, names outside `A-Z a-z 0-9 . _ -` (1-64), relative key
  paths, a Team key without `issuer_id` and an Individual key with one are all errors. Limit: 64 KiB.
- Only the selected key file is read. One process serves one profile; run one server per team for concurrent use.
- Configuration errors never include file contents, IDs or paths.

## `get_api_connection_status`

Read-only. Sends at most one GET per check, without retries, with a 15 second limit each. Successful response
bodies are not read.

| Check | Request | Meaning when `ok` |
| --- | --- | --- |
| `apps` (always) | `GET /v1/apps?limit=1` | The key authenticates and can read apps |
| `users` | `GET /v1/users?limit=1` | The key's role can read users |
| `provisioning` | `GET /v1/bundleIds?limit=1` | The key can use provisioning; `unsupported_for_key_type` for Individual keys |

The top-level `status` and `next_step` repeat the `apps` result.

| Status | Cause |
| --- | --- |
| `authentication_failed` | HTTP 401 |
| `forbidden` | HTTP 403 |
| `agreement_required` | HTTP 403 whose Apple error code mentions an agreement (heuristic) |
| `rate_limited` | HTTP 429 |
| `apple_server_error` | HTTP 5xx |
| `network_error`, `timeout` | No HTTP response; the key was not evaluated |
| `invalid_private_key` | The key loaded but cannot sign ES256 |
| `unsupported_for_key_type` | Not available to Individual keys |
| `unexpected_status` | Any other HTTP status |
| `skipped` | An earlier failure other than 403 made the request pointless |

Apple error text is size-bounded and sanitized; key ID, issuer ID and token are redacted.

## Limits

- Not verified against Apple; tests use throwaway keys and a loopback mock.
- A missing, unreadable or malformed key stops server startup, so the tool cannot report it.
- Sales and Finance and the notary service are not probed.
- Reviewer and Developer Portal sessions are separate; see `get_review_connection_status`.
