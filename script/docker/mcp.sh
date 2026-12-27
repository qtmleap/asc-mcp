#!/bin/sh
# Stdio MCP server backed by the already-running asc-mcp container. A local file named in
# file_path is copied into the container for that call only. ASC_MCP_CONTAINER selects the
# container when several run.
set -eu
script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# Clients started from a desktop often have a minimal PATH.
PATH=${PATH:-/usr/bin:/bin}:/usr/local/bin:/opt/homebrew/bin:$HOME/.orbstack/bin
export PATH
container=${ASC_MCP_CONTAINER:-}
if [ -z "$container" ]; then
  running=$(docker ps --filter label=com.docker.compose.service=asc-mcp \
    --filter label=com.docker.compose.oneoff=False --format '{{.Names}}')
  case "$running" in
    '') printf 'No running asc-mcp container. Start it with script/docker/compose.sh.\n' >&2; exit 1 ;;
    *'
'*) printf 'Several asc-mcp containers are running; set ASC_MCP_CONTAINER to one of:\n%s\n' "$running" >&2; exit 1 ;;
  esac
  container=$running
fi
exec python3 -I "$script_dir/mcp-stdio-proxy.py" "$container"
