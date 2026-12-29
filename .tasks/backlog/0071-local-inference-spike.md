# 0071 — Spike: local model integration for background tasks

| Field | Value |
|---|---|
| Priority | P3 |
| Type | spike |
| Module | `.tasks/specs/` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

Some prospective features involve small, high-volume text tasks (memory
summarization on write, cost-report annotations, commit-message suggestions)
where routing to a local model via an existing Ollama install could be
cheaper and offline-capable. Whether any current feature actually warrants
this is unvalidated — this is a spike, not a committed feature.

## Proposed Fix

Time-boxed evaluation producing a decision doc in `.tasks/specs/`:

- Candidate integration: `ollama-rs` (0.3.x) against a user-provided Ollama
  endpoint only — embedding an inference runtime in the binary is out of
  scope (binary size, maintenance).
- Identify which (if any) shipped or planned feature has a concrete task
  where a small local model is good enough; measure quality on fixtures.
- Recommendation: adopt behind a cargo feature, defer, or drop.

## Acceptance Criteria

- Decision doc with measured results on at least one concrete task
- Clear adopt/defer/drop recommendation with rationale
- No production code changes as part of the spike
