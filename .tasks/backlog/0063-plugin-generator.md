# 0063 — `great plugin`: generate Claude Code plugin from great.toml

| Field | Value |
|---|---|
| Priority | P2 |
| Type | feature |
| Module | `src/cli/plugin.rs` (new), `src/config/` |
| Status | backlog |
| Estimated Complexity | M |

## Problem

Claude Code plugin and marketplace manifests are hand-written, and the
manifest schema has sharp edges (strict schema allows only 8 fields;
`repository` must be a string URL, the object form fails validation; sha
pins take precedence in marketplace sources). `great.toml` already describes
MCP servers — that content can be emitted as a
spec-accurate plugin instead of maintained twice.

## Proposed Fix

`great plugin generate` emits `.claude-plugin/plugin.json`, optional
`marketplace.json`, `hooks/hooks.json`, and `.mcp.json` from `great.toml`,
validating against the manifest schema before writing. Reuse the
marketplace-registration code already in `great loop install`. Reject
reserved marketplace names.

## Acceptance Criteria

- Generated plugin installs cleanly in Claude Code from a local marketplace
- Schema validation catches the known sharp edges (field allowlist, repository string form) with actionable errors
- Round-trip test: generate → install → components (hooks, MCP servers) function
- Regeneration is idempotent and does not clobber files it did not generate
