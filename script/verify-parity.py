#!/usr/bin/env python3
"""Compare two captured MCP tool lists, offline.

Each snapshot is JSON from `asc-mcp tools`, a `tools/list` result or response,
or the line-delimited (or SSE `data:`) output of a session that also ran
`initialize`. Nothing is executed and no network is used.

Exit status: 0 compatible, 1 the candidate would break a baseline caller or
reports the wrong commit, 2 unusable input.
"""

import argparse
import json
import sys


def documents(text):
    try:
        return [json.loads(text)]
    except ValueError:
        pass
    found = []
    for line in text.splitlines():
        line = line.removeprefix("data:").strip()
        if line.startswith(("{", "[")):
            found.append(json.loads(line))
    return found


def load(path):
    with open(path, encoding="utf-8") as handle:
        parts = documents(handle.read())
    tools, version = None, None
    for part in parts:
        body = part.get("result", part) if isinstance(part, dict) else {"tools": part}
        if "serverInfo" in body:
            version = body["serverInfo"].get("version")
        if "tools" in body:
            if body.get("nextCursor"):
                raise ValueError("tool list is paginated; capture every page")
            tools = body["tools"]
    if not tools:
        raise ValueError("no tools found")
    named = {tool["name"]: tool for tool in tools}
    if len(named) != len(tools):
        raise ValueError("duplicate tool names")
    return named, version


def shape(schema):
    """A schema without its prose, so wording changes are not differences."""
    if isinstance(schema, list):
        return [shape(item) for item in schema]
    if not isinstance(schema, dict):
        return schema
    result = {}
    for key, value in schema.items():
        if key == "properties":
            result[key] = {name: shape(item) for name, item in value.items()}
        elif key not in ("description", "title", "examples"):
            result[key] = shape(value)
    return result


def compare(name, old, new):
    """Yield (key, breaking, message) for one tool present in both lists."""
    old, new = old.get("inputSchema", {}), new.get("inputSchema", {})
    before, after = old.get("properties", {}), new.get("properties", {})
    for arg in sorted(before.keys() - after.keys()):
        yield f"{name}.{arg}", True, "argument removed"
    for arg in sorted(set(new.get("required", [])) - set(old.get("required", []))):
        yield f"{name}.{arg}", True, "argument newly required"
    for arg in sorted(before.keys() & after.keys()):
        left, right = shape(before[arg]), shape(after[arg])
        if left != right:
            yield f"{name}.{arg}", False, f"schema changed: {json.dumps(left)} -> {json.dumps(right)}"
    for arg in sorted(after.keys() - before.keys()):
        yield f"{name}.{arg}", False, "argument added"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("baseline", help="snapshot of the running server")
    parser.add_argument("candidate", help="snapshot of the new build")
    parser.add_argument("--allow", action="append", default=[], metavar="TOOL[.ARG]",
                        help="an explicitly declined tool or argument; repeatable")
    parser.add_argument("--expect-commit", metavar="HASH",
                        help="require this commit in the candidate serverInfo version")
    options = parser.parse_args()
    try:
        baseline, _ = load(options.baseline)
        candidate, version = load(options.candidate)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        print(f"unusable input: {error}", file=sys.stderr)
        return 2

    findings = [(name, True, "tool removed") for name in sorted(baseline.keys() - candidate.keys())]
    findings += [(name, False, "tool added") for name in sorted(candidate.keys() - baseline.keys())]
    for name in sorted(baseline.keys() & candidate.keys()):
        findings += compare(name, baseline[name], candidate[name])
    if options.expect_commit:
        actual = (version or "").partition("+")[2]
        if actual != options.expect_commit:
            findings.append(("serverInfo", True,
                             f"commit is {actual or 'absent'}, expected {options.expect_commit}"))

    failed = 0
    for key, breaking, message in findings:
        allowed = breaking and key in options.allow
        failed += breaking and not allowed
        label = "ALLOWED" if allowed else "BREAKING" if breaking else "note"
        print(f"{label}\t{key}\t{message}")
    print(f"baseline {len(baseline)} tools, candidate {len(candidate)} tools, {failed} breaking")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
