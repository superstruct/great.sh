# 0058 — Bridge: support MCP tool search / defer_loading

| Field | Value |
|---|---|
| Priority | P1 |
| Type | feature |
| Module | `src/mcp/`, `docs/mcp-bridge.md` |
| Status | done |
| Estimated Complexity | M |
| Depends on | 0057 |

## Problem

MCP clients (Claude Code since Jan 2026) support lazy tool discovery: when
tool descriptions would consume too much context, tools marked
`defer_loading: true` are discovered on demand via a search tool instead of
being loaded eagerly. The bridge currently advertises all tools eagerly, and
`docs/mcp-bridge.md` does not mention tool search at all. Without support,
bridging many backend servers penalizes client context.

## Proposed Fix

After the rmcp 2.x upgrade, mark bridged tools defer-loadable where the
protocol allows, keeping a small always-loaded core set configurable in
`great.toml`. Document the behavior and configuration in `docs/mcp-bridge.md`.

## Acceptance Criteria

- Bridged tools are discoverable via client tool search with defer_loading
- Always-loaded set configurable; sane default
- `docs/mcp-bridge.md` documents behavior and config
- Integration test covering deferred discovery of a bridged tool

## Outcome (2026-12-30)

Closed as based on a wrong premise. `defer_loading` is set by the API caller, not by an MCP server, and clients such as Claude Code already defer MCP tools. The bridge has at most 10 tools. It now does what a server can do: instructions that match the preset, descriptions that start with the words people search for, and bounded results.
