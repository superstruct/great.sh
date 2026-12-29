# 0062 — `great cost`: usage and cost across sessions and backends

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/cli/cost.rs` (new), `src/mcp/bridge/` |
| Status | backlog |
| Estimated Complexity | M |

## Problem

Claude Code's `/usage` covers the current session and recent subscription usage.
Nothing shows cost per project over time, or what bridge calls to other backends
cost. The bridge now returns usage and cost for each call but keeps no record.

## Proposed Fix

Have the bridge append one line per call (time, backend, model, project, tokens,
cost, duration, never the prompt) to a file in the user's state directory. Add
`great cost`, which reports that log together with Claude Code's transcripts, by
project, day, backend and model.

The transcript format is not a contract, so skip what is not understood. Cache
writes have two prices (5 minutes and 1 hour). Resumed sessions report a
cumulative cost, so use the figure for the single run.

## Acceptance Criteria

- Totals match hand-computed figures on fixtures, including both cache prices and
  a resumed session
- Bridge calls are logged without prompts or answers, and logging can be disabled
- Works offline; unknown records are skipped and counted
