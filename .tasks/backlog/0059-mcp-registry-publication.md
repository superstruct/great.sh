# 0059 — Publish bridge to the official MCP registry

| Field | Value |
|---|---|
| Priority | P2 |
| Type | chore |
| Module | `server.json` (new), `.github/workflows/`, `docs/mcp-bridge.md` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

The official MCP registry (registry.modelcontextprotocol.io, still in preview)
is where clients look for MCP servers. The bridge is not listed.

## Proposed Fix

Add a `server.json` (schema 2025-12-11) for `io.github.superstruct/great-mcp-bridge`
with a `websiteUrl`, which suits a server shipped as a plain binary. Publish it
from the release workflow with `mcp-publisher login github-oidc`, so no human
login is needed. Published versions cannot be changed, so publish only after the
GitHub release has succeeded.

An `.mcpb` bundle would allow one-click installs, but its manifest selects by
operating system and not by CPU. Look at that separately.

## Acceptance Criteria

- The entry is live and points at a tagged release
- A `v*` tag updates it; a pre-release tag does not
- `docs/mcp-bridge.md` covers installing from the registry
