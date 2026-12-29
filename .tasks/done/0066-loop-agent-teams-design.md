# 0066 — Design: map loop roles onto Claude Code agent teams

| Field | Value |
|---|---|
| Priority | P3 |
| Type | design |
| Module | `loop/`, `.tasks/specs/` |
| Status | done |
| Estimated Complexity | S |

## Problem

Claude Code's agent teams feature (experimental, env-gated research preview)
provides a lead agent, teammates with separate context windows, a shared
file-locked task list with dependency tracking, and a delegate mode. The
loop's four roles (builder, verifier, reviewer, optional scout) map naturally
onto this, but the feature's current limitations (no session resumption, one
team per session, no nesting) make implementation premature.

## Proposed Fix

Design doc only — no implementation until the feature stabilizes. The doc
(in `.tasks/specs/`) should cover:

- Role → teammate mapping and what the lead delegates vs. does itself
- How the shared task list is generated from loop phase exit criteria
- Statusline tracking via the `agent_id`/`agent_type` hook fields
- What `great` would need to generate (team config, task list seed)
- Explicit go/no-go criteria for implementation (e.g. session resumption
  ships, feature leaves research preview)

Keep the design stack-agnostic per loop rules.

## Acceptance Criteria

- Spec document covering all five points above
- No changes to shipped loop plugin behavior
- Follow-up implementation task filed only when go criteria are met

## Outcome (2026-12-30)

Superseded. The loop no longer uses agent teams, which are still experimental. Its build cycle ships as a plugin workflow, with ordinary subagents as the fallback.
