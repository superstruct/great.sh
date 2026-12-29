# 0069 — `great spec`: AGENTS.md emit/consume interop

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/cli/spec.rs` (new), `src/config/` |
| Status | backlog |
| Estimated Complexity | M |

> Claude Code has read `AGENTS.md` natively since September 2026, so emitting it
> now serves every major client.

## Problem

AGENTS.md has become the cross-tool convention for machine-readable project
context (commands, conventions, constraints). `great.toml` holds overlapping
information but neither emits nor reads it, so projects using both maintain
the same facts twice and `great init` ignores context that already exists.

## Proposed Fix

- `great spec emit` — render an AGENTS.md section (commands, toolchain,
  conventions) from `great.toml` inside managed-block markers, preserving
  hand-written content outside them.
- `great init` — detect an existing AGENTS.md and prefill config from it.
- Delta-spec formats (e.g. OpenSpec) are out of scope for the MVP; file
  separately if demand appears.

## Acceptance Criteria

- Emit is idempotent and never touches content outside the managed block
- Init round-trip: emit → re-init in a fresh dir reproduces equivalent config
- Missing/malformed AGENTS.md handled gracefully during init
- Tests for emit, consume, and preservation of hand-written sections
