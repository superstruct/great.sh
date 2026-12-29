# 0073 — Bridge: Antigravity CLI (`agy`) backend

| Field | Value |
|---|---|
| Priority | P2 |
| Type | feature |
| Module | `src/mcp/bridge/` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

Google moved individual accounts from Gemini CLI to Antigravity CLI in June 2026.
Those users have no working Google backend. Gemini CLI still works with paid API
keys and enterprise accounts.

## Proposed Fix

Add an `agy` backend. Its documented headless flags match the installed 1.6.5
binary (`-p`, `--output-format json`, `--conversation`, `--effort`). What is
missing is a check with a signed-in account: the shape of a successful reply, and
whether its read-only mode really prevents writes. Gemini's `plan` mode did not.

## Acceptance Criteria

- Success, error and resume are parsed from captured, sanitized output
- An attempt to write a file at `read-only` fails, tested against the real CLI
- `docs/mcp-bridge.md` lists the backend and its access levels
