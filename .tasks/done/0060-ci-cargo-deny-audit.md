# 0060 — CI: add cargo-deny and cargo-audit gates

| Field | Value |
|---|---|
| Priority | P2 |
| Type | chore |
| Module | `.github/workflows/`, `deny.toml` |
| Status | done |
| Estimated Complexity | S |

## Problem

CI has no automated scanning for security advisories, license violations, or
duplicate/yanked dependencies in the Rust dependency tree. Regressions in any
of these currently rely on manual review.

## Proposed Fix

Add a CI job running `cargo deny check` (advisories, licenses, bans, sources)
with a committed `deny.toml`, plus `cargo audit` against the RustSec advisory
DB. Document the triage process for advisories that need temporary waivers.

## Acceptance Criteria

- CI fails on new advisories, disallowed licenses, or banned sources
- `deny.toml` committed with an allowlist reflecting current dependencies
- Waiver entries require a comment with rationale and revisit date
- Contributor docs mention the gate and triage process

## Outcome (2026-12-30)

CI runs `cargo deny` with a committed `deny.toml`, and `pnpm audit` for the site. `cargo audit` was left out because it reads the same advisory database. There are no waivers.
