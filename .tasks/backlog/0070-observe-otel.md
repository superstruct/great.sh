# 0070 — `great observe`: local OTLP receiver and session metrics view

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/cli/observe.rs` (new) |
| Status | backlog |
| Estimated Complexity | L |

## Problem

Claude Code can export OpenTelemetry metrics/logs via `OTEL_*` env vars, but
consuming them locally requires standing up a collector stack. There is no
lightweight way to see live session metrics (tokens, tool calls, active
sessions) on the machine where they originate.

## Proposed Fix

`great observe` runs an embedded OTLP receiver (opentelemetry 0.32 — the
metrics SDK is stable as of this line) and renders a ratatui summary view.
`great apply` can write the exporter env config Claude Code needs. A web
dashboard is explicitly out of scope for the MVP; revisit only if
multi-user demand appears.

## Acceptance Criteria

- Receives OTLP (http/protobuf at minimum) from a Claude Code session configured by `great apply`
- Ratatui view: token totals, tool-call counts, per-session breakdown
- Clean startup/shutdown; port configurable; no data persisted by default
- Documented setup covering the exporter env vars
