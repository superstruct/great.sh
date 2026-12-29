# 0065 — Cross-client memory through the bridge

| Field | Value |
|---|---|
| Priority | P3 |
| Type | spike |
| Module | `.tasks/specs/` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

Claude Code now has its own auto memory and per-agent memory, so a separate
memory store for it would duplicate them. What is still missing is memory that
several AI clients share, for example facts that Claude Code and Codex both use.

## Proposed Fix

Decide whether that gap is worth filling before building anything. Write a short
decision doc: which clients would use it, what they would share, how it stays
correct when several of them write, and whether plain files that every client
already reads (`AGENTS.md`, committed notes) are enough.

## Acceptance Criteria

- Decision doc with a clear build or drop recommendation
- No production code
