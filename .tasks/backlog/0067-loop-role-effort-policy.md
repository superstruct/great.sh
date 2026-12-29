# 0067 — great.toml: per-role model/effort policy for loop agents

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/config/`, `src/cli/loop_cmd.rs` |
| Status | backlog |
| Estimated Complexity | M |

> The plugin's agent frontmatter now sets `effort` where the need is clear, and
> `model` is inherited. This task is only about letting users override both.

## Problem

Loop roles all run at the session's default model and effort. The roles have
very different needs — mechanical build steps don't need the effort level
that deep review does — but there is no configuration surface to express
that, so users either overpay on easy phases or under-power hard ones.

## Proposed Fix

Add a `[loop.roles]` policy section to `great.toml` mapping role → model and
reasoning-effort. `great loop install` (and `great apply`) render the policy
into the installed plugin's agent frontmatter, which is where Claude Code
reads per-agent model settings. Shipped plugin defaults stay unchanged when
no policy is set — the loop plugin itself must remain stack- and
config-agnostic.

## Acceptance Criteria

- Schema validation for role names, model identifiers, and effort levels
- Installed agent files carry the configured model/effort; unset roles untouched
- Re-running install/apply reconciles policy changes idempotently
- Shipped `loop/` plugin files unchanged (policy applied at install time only)
