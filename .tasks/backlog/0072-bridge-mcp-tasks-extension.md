# 0072 — Bridge: support the MCP Tasks extension

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/mcp/bridge/` |
| Status | backlog |
| Estimated Complexity | M |

## Problem

Long backend calls through `prompt`, `research` and `analyze_code` block the
client, or need the bridge's own `run`/`wait` tools. MCP now has an official
extension for this, `io.modelcontextprotocol/tasks`, which rmcp implements and
Claude Code supports over stdio.

## Proposed Fix

Return a task from those three tools when the client announces the extension.
Keep `run`, `wait`, `get_result` and `kill_task` for other clients and for
running several backends at once. Both must use the same task registry.

## Acceptance Criteria

- A client with the extension gets a task, and can poll and cancel it
- A client without it sees no change
- Cancelling a task stops the backend's process group
