# Build provenance and single-checkout cutover

Two checkouts that both report `0.2.1` can serve different tools (gap D1). The
build therefore records the source commit.

## What is recorded

`build.rs` sets the compile-time variable `ASC_MCP_GIT_COMMIT`:

| Value | Meaning |
| --- | --- |
| `<hash>` | Built from that commit with unchanged build inputs |
| `<hash>-dirty` | `build.rs`, `Cargo.toml`, `Cargo.lock`, `src/` or `data/` had uncommitted or untracked changes |
| `unknown` | No explicit value and no readable Git checkout |

An explicit `ASC_MCP_GIT_COMMIT` environment value (7 to 64 hex digits, with an
optional `-dirty`) takes precedence and is trusted as given. Anything else is
reported as `unknown` with a build warning. Git is consulted only when the
package directory is itself a checkout, so an unpacked source archive does not
pick up the commit of a surrounding repository. A missing commit never fails the
build.

The server reports `serverInfo.version` as `0.2.1+<value>`. `asc-mcp version`
prints the package version and commit.

## Building

A native `cargo build` in a clone or linked worktree needs nothing extra.

The Docker build context has no `.git`, so the commit reaches the image as the
`ASC_MCP_GIT_COMMIT` build argument.

`script/docker/compose.sh` sets it for you. It reads the checkout that contains
the script, which is also the build context, whatever the current directory or
mode is. It applies the same rules as `build.rs`, including the `-dirty` suffix,
and passes `unknown` when that checkout has no readable Git data. A non-empty
`ASC_MCP_GIT_COMMIT` in your shell, other than `unknown`, takes precedence:

```sh
ASC_MCP_GIT_COMMIT=<hash> ./script/docker/compose.sh standalone build asc-mcp
```

Set the override in the shell, not in `runtime.env`: the script's value wins over
that file. `compose.yaml` defaults the argument to `unknown`, so a raw
`docker compose` command without the script records nothing unless you export the
variable yourself. The value is read when an image is built; `up` with
`--no-build` keeps whatever the existing image recorded.

For a direct `docker build`, run this from the checkout being built:

```sh
commit=$(git rev-parse HEAD)
changes=$(git status --porcelain --untracked-files=all -- build.rs Cargo.toml Cargo.lock src data)
[ -z "$changes" ] || commit=$commit-dirty
docker build --build-arg ASC_MCP_GIT_COMMIT="$commit" -t asc-mcp-local:candidate .
docker run --rm --network none asc-mcp-local:candidate version
```

The value is also stored as the `org.opencontainers.image.revision` label.
Images published by the deployment workflow record the commit that triggered it
(`github.sha`).

## Cut over to one checkout

These are operator steps. Run each block deliberately, in one shell; nothing here
is automated. Set `old` to the deployment checkout and `new` to this repository:

```sh
old=/absolute/path/to/deployment/checkout
new=/absolute/path/to/this/repository
```

### 1. Preserve the old checkout

Do not reset, clean, stash, switch branches in, or delete the old checkout. Copy
its state to a private directory outside both repositories:

```sh
umask 077
backup=$(mktemp -d "$HOME/asc-mcp-cutover.XXXXXX")
git -C "$old" rev-parse HEAD > "$backup/head"
git -C "$old" status --porcelain --untracked-files=all > "$backup/status"
git -C "$old" diff --binary HEAD > "$backup/tracked.patch"
git -C "$old" ls-files --others --exclude-standard -z > "$backup/untracked.list"
tar -C "$old" --null -T "$backup/untracked.list" -cf "$backup/untracked.tar"
```

Ignored files are not included; review them separately. The backup can contain
private data, so do not commit or share it. Changes unrelated to D1 stay where
they are until their author moves them.

### 2. Bring the new checkout up to date

Port or explicitly decline each right-hand item in the D1 table of
[the gap analysis](../development/asc-mcp-gap-analysis.md), including anything
the old `src/storefront.rs` adds. Commit through the normal review process so the
candidate is not `-dirty`.

### 3. Build and compare without touching the service

Build `asc-mcp-local:candidate` as above. Find the running image from its
container and give it a rollback tag:

```sh
running=$("$new/script/docker/compose.sh" standalone ps -q asc-mcp)
docker tag "$(docker inspect --format '{{.Image}}' "$running")" asc-mcp-local:rollback
```

Use `stack` instead of `standalone` throughout for the shared LocalGPT project.

Capture both images with the same settings in throwaway containers that have no
network, a read-only credential mount and an empty state directory. Listing tools
needs no Apple request.

```sh
config=${ASC_MCP_CONFIG_DIR:-$HOME/.config/asc-mcp}
snapshot() {
  printf '%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' |
  docker run --rm -i --network none --user "$(id -u):$(id -g)" \
    --env-file "$config/runtime.env" -e HOME=/state \
    -e ASC_REVIEW_COOKIE_PATH=/run/asc-mcp/session.cookie \
    --tmpfs "/state:uid=$(id -u),gid=$(id -g),mode=0700" \
    -v "$config/credentials:/run/asc-mcp:ro" "$1" serve
}
snapshot asc-mcp-local:rollback > "$backup/baseline.jsonl"
snapshot asc-mcp-local:candidate > "$backup/candidate.jsonl"
python3 -I "$new/script/verify-parity.py" \
  "$backup/baseline.jsonl" "$backup/candidate.jsonl" --expect-commit "$commit"
```

First check that the baseline tool count matches what the running server lists.
A much smaller count means a setting or credential file is missing from the
throwaway container, and the comparison would prove little. If a tool-visibility
setting hides tools, both snapshots must use the same one.

The script exits non-zero for a removed tool or argument, a newly required
argument, or a wrong commit. Read its `schema changed` notes too: it does not
judge whether a changed type or enum is compatible. For an item you decline, add
`--allow TOOL` or `--allow TOOL.ARG`, for example the duplicate build argument
`--allow update_app_store_version.build_id` if it is not ported.

### 4. Switch and verify

Only after the comparison passes, and in a window where a restart is acceptable:

```sh
docker tag asc-mcp-local:candidate asc-mcp-local:0.2.1
"$new/script/docker/compose.sh" standalone up -d --no-deps --no-build asc-mcp
```

Check `/healthz`, then confirm from the MCP client that `serverInfo.version` ends
in the expected commit. To roll back, tag `asc-mcp-local:rollback` as
`asc-mcp-local:0.2.1` and run the same `up` command.

Configuration and state under `~/.config/asc-mcp` are outside both checkouts and
are reused. The macOS renewal helper is a separate copy of a binary and its
scripts under `~/.local/share/asc-mcp/bin`; the container switch does not update
it. Reinstall it from the new checkout as described in
[the sidecar guide](../docker-sidecar.md), which can require Keychain
authorization again.

Retire the old checkout only after its owner confirms that every change they want
has been moved. Keeping it unused is safe.
