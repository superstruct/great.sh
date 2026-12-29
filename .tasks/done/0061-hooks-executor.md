# 0061 — `great hooks`: native Claude Code hook executor

| Field | Value |
|---|---|
| Priority | P2 |
| Type | feature |
| Module | `src/cli/hooks.rs` (new), `src/config/` |
| Status | done |
| Estimated Complexity | L |

## Problem

Claude Code hooks are typically ad-hoc shell or Node scripts: slow to start,
easy to get wrong (the protocol's blocking semantics are exit-code 2, and
exit 1 blocks nothing), and scattered across settings files. There is no
single place to define policy hooks alongside the rest of the environment
config.

## Proposed Fix

Add `great hooks run <name>`, a compiled hook executor that reads the event
JSON from stdin and implements the hook protocol correctly: exit 0 with
optional JSON on stdout (including `hookSpecificOutput.permissionDecision`),
exit 2 with the reason on stderr for blocking, other codes non-blocking.
Ship built-in hooks configured via `great.toml`:

- `budget-guard` — block (exit 2) when session spend exceeds a configured cap
- `security-scan` — block reads/edits of secret-bearing files (`.env`, key globs)
- `test-on-edit` — run the project's test command after edits, report failures
- `commit-lint` — enforce conventional-commit format on Bash `git commit` calls

`great apply` writes the corresponding hook entries into Claude Code
settings using the args-array form (no shell string interpolation).

## Acceptance Criteria

- Handles PreToolUse, PostToolUse, UserPromptSubmit, Stop, SessionStart events
- Blocking paths use exit 2; permission decisions emitted as protocol JSON
- All four built-ins covered by tests with fixture event payloads
- Generated settings entries use the args-array form
- Misconfigured/unknown hook names fail loudly, never silently allow

## Outcome (2026-12-30)

Not planned. Claude Code covers this natively: hooks take an argument array, `if` filters and `onFailure: "block"`, and permission rules protect secret files.
