# 0057 — Upgrade rmcp 0.16 → 2.x

| Field | Value |
|---|---|
| Priority | P1 |
| Type | chore |
| Module | `Cargo.toml`, `src/mcp/`, `src/cli/mcp_bridge.rs` |
| Status | done |
| Estimated Complexity | M |

## Problem

The MCP bridge is built on rmcp 0.16 while upstream is at 2.2.0
(crates.io, 2026-07). The gap spans multiple breaking releases and includes
newer protocol capabilities (tool search / deferred tool loading) plus bug
and security fixes. Staying pinned blocks protocol-level features and makes
each future upgrade riskier.

## Proposed Fix

Upgrade to rmcp 2.x in one dedicated task. Expect API churn across the gap;
use the bridge smoke-test suite (from 0031) as the regression gate rather
than adapting call sites piecemeal.

## Acceptance Criteria

- Builds and passes clippy on rmcp 2.x
- Bridge smoke tests pass unchanged (stdio transport, tool listing, tool calls)
- No behavior change observable to connected clients
- CHANGELOG entry noting the SDK bump

## Outcome (2026-12-30)

Went to rmcp 3.17 instead of 2.x, which lacks the stateless 2026-07-28 revision that current clients try first. The criterion "no behavior change observable to connected clients" was dropped: the negotiated protocol version changes by design.
