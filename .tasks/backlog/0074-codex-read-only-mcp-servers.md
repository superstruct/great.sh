# 0074 — Bridge: Codex MCP servers run outside its sandbox

| Field | Value |
|---|---|
| Priority | P2 |
| Type | security |
| Module | `src/mcp/bridge/backends.rs` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

At `read-only` the bridge gives every backend except Codex no MCP tools. Codex
has no switch to turn off all configured MCP servers, and it starts them outside
its sandbox, so one with write tools can still change things. This is documented
in `docs/mcp-bridge.md`.

## Proposed Fix

Look for a supported way to start `codex exec` without the user's MCP servers
(a config override per server, a profile, or an upstream flag) that keeps their
login working. If there is none, ask for one upstream.

## Acceptance Criteria

- At `read-only`, a configured MCP server is not started, shown by a test server
- Login and model settings still apply
- The limitation is removed from `docs/mcp-bridge.md`
