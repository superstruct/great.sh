# 0068 — `great audit`: agent config and dependency hygiene scan

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/cli/audit.rs` (new) |
| Status | backlog |
| Estimated Complexity | M |

## Problem

An agent-enabled project accumulates security-relevant configuration that
nothing reviews: hook entries using shell-string interpolation, overly broad
permission allowlists, MCP servers launched via unpinned `npx` packages,
marketplace sources without sha pins, and lockfile dependencies with known
advisories. Each is individually checkable; nothing checks them together.

## Proposed Fix

`great audit` scans the project and reports findings with severities:

- `.claude/` settings: shell-form hooks, broad permissions, suspicious env
- MCP configs: unpinned package specs, non-allowlisted servers
- Marketplace/plugin sources: missing sha pins
- Lockfiles (npm, PyPI, Cargo): known advisories via the osv.dev API,
  with an offline mode that skips advisory lookup cleanly

## Acceptance Criteria

- Actionable findings with severity, location, and suggested fix
- Exit 0 on no findings, non-zero otherwise (CI-usable)
- Offline mode degrades gracefully (config checks still run)
- Fixture-based tests for each finding category
