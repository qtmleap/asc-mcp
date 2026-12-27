# Local files in upload tools

These tools take the file as either `file_path` or `file_data_base64`, never both:

- `upload_build`, `upload_build_file`
- `upload_app_screenshot`, `upload_app_preview`
- `upload_review_attachment`
- `upload_background_asset_file`
- `upload_game_center_leaderboard_set_image`, `upload_game_center_activity_image`,
  `upload_game_center_challenge_image`

`file_path` is a path on the server, not on the client. It follows the same policy as `submit_notarization` and
`staple_notarization`. A refused path fails before any request reaches Apple.

## Allowed directories

One setting covers uploads and notarization: `ASC_NOTARY_ALLOWED_DIRS`, or `--notary-allowed-dirs` for
`serve-http`, which overrides the variable. The value is a list of absolute directories separated by `:`
(`;` on Windows). The name is historical.

| Transport | Setting absent | Setting present |
| --- | --- | --- |
| HTTP | `file_path` is refused | Only files inside the listed directories |
| stdio | Any regular file except credentials | Only files inside the listed directories |

`file_data_base64` works in every case. So does `POST /v1/builds/upload`, which takes the bytes in the request body.

```sh
ASC_NOTARY_ALLOWED_DIRS="/srv/artifacts:/srv/screenshots" asc-mcp serve-http
```

**Upgrading:** a stdio server that already sets `ASC_NOTARY_ALLOWED_DIRS` now applies it to uploads too. An HTTP
server without it no longer reads `file_path`. Add the artifact directory, or send base64.

## Docker

The container cannot see host files. Connect the MCP client through `script/docker/mcp.sh` and pass ordinary local
paths; no mount or manual copy is needed. For each `tools/call` whose `file_path` is an existing local file, the bridge:

1. streams the file to `/tmp/asc-stage-<id>/<file name>` in the container and sends that path to the server;
2. removes the copy when the call is answered or cancelled, or when the bridge exits.

- The bridge refuses symlinks, anything that is not a regular file, and everything in the asc-mcp configuration
  directory, by any path or hardlink. The server's own checks still apply to the copy.
- `/tmp` is the only allowed directory in the container. If you change `ASC_NOTARY_ALLOWED_DIRS`, keep `/tmp` in it.
- Each bridge accepts up to 16 staged calls at once, including copies still being removed. Retry excess calls later.
- `/tmp` holds 2 GB in memory, shared by all running uploads. It is emptied when the container restarts, which also
  clears a copy left behind if the bridge was killed with `SIGKILL` or Docker finished a transfer after cleanup.
- `download_review_attachment` and `staple_notarization` write to `file_path`, so their paths are not translated.
- A path that does not exist locally is passed on unchanged.
- The bridge needs `asc-mcp` of the same version in the container: it uses its internal `stage-file` command.

HTTP clients and a plain `docker exec ... serve` have no bridge. They need `POST /v1/builds/upload`,
`file_data_base64`, or a file already in the container's `/tmp`. One stdio message may be at most 64 MiB and one
`/mcp` request 256 MiB, so base64 fits files up to about 48 MB and 190 MB.

**Upgrading:** `docker exec ... serve` used to read any file in the container. It now reads only `/tmp`.

## What is always refused

- A path whose last component is a symlink. With allowed directories, a symlinked directory below the listed one
  is refused too, as is `..` leading outside. Without them, symlinked parent directories are resolved first.
- asc-mcp credential files, by any path. On Unix this includes hardlinks. It covers the API private key, the
  profiles file and every key it names, the `serve-http` TLS key, the reviewer and Developer Portal cookies, and the
  session files in their state directories.
- Directories, FIFOs, devices, empty files, files over 600 MiB, and files that change size while being read.

## Limits

- The credential check knows only files that asc-mcp is configured to use. It cannot recognize a *copy* of a key,
  or an unrelated secret. On stdio, set allowed directories if the client also reads untrusted text such as review
  messages.
- Do not put credentials, or directories that others can write to, inside an allowed directory.
- On systems other than Unix the check compares canonical paths, so hardlinks are not detected.

## For contributors

Never open a caller-supplied path directly. `src/uploads/files.rs` has:

- `load_source` for tools that accept either argument, and `read_local_file` for a path alone.
- `save_new_file` for downloads. It requires allowed directories on every transport, creates the file with mode
  0600 on Unix, and never replaces an existing entry. Call `ensure_save_allowed` before contacting Apple.

`uploads::deliver` sends a reserved asset's chunks to Apple's storage hosts. A feature that keeps credentials in a
new location must pass each path to `notary::denylist::register_credential_path` at startup.

The Docker bridge is `script/docker/mcp-stdio-proxy.py`, tested by `mcp_stdio_proxy_test.py` beside it.

The policy tests are in `src/uploads/files_tests.rs` and `tests/upload_file_policy.rs`. The second one fails if a
catalogue tool with `file_path` is not covered.
