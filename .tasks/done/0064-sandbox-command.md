# 0064 — `great sandbox`: native command sandboxing

| Field | Value |
|---|---|
| Priority | P3 |
| Type | feature |
| Module | `src/cli/sandbox.rs` (new), `src/platform/` |
| Status | done |
| Estimated Complexity | L |

## Problem

Agent-executed commands run with the user's full filesystem and network
access. Existing sandbox tooling for this either requires a Node runtime or
is platform-specific glue. A native `great sandbox -- <cmd>` fits the
single-binary model: allowlist-based confinement with no extra runtime.

## Proposed Fix

- **Linux**: Landlock via the `landlock` crate (0.4.x, actively maintained)
  for filesystem allowlisting; fall back to a `bubblewrap` shell-out when
  Landlock is unavailable. Note: the wrapper crates `extrasafe` and
  `birdcage` have been dormant since 2024 — depend on `landlock` directly.
- **macOS**: generate a `sandbox-exec` (Seatbelt) profile from the same
  allowlist config.
- Allowlist (deny-by-default) config in `great.toml`; write access limited
  to the project directory plus declared paths.
- Network confinement (proxy-based allowlist) is out of scope for the MVP;
  file separately once filesystem confinement lands.

## Acceptance Criteria

- `great sandbox -- <cmd>` blocks writes outside allowlisted paths on Linux (Landlock) and macOS (sandbox-exec)
- Deny-by-default: unlisted paths are read-only or invisible per config
- Clear error when no confinement mechanism is available (old kernels, missing bwrap)
- Linux CI test proving an out-of-allowlist write fails inside the sandbox

## Outcome (2026-12-30)

Not planned. Claude Code has a built-in sandbox with network control, and Codex and Grok ship their own. The bridge uses those through `access`.
