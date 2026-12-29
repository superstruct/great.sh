# 0075 — Bridge: directory hooks of Codex, Grok and Gemini at read-only

| Field | Value |
|---|---|
| Priority | P1 |
| Type | security |
| Module | `src/mcp/bridge/backends.rs`, `docs/mcp-bridge.md` |
| Status | backlog |
| Estimated Complexity | S |

## Problem

A client chooses the directory a backend runs in (`work_dir` on `run` and
`clink`). If the CLI executes hooks from that directory's settings, commands run
although the access level is `read-only`. For Claude this was reproduced with a
marker file and closed with `--setting-sources user`. The gap for the others is
documented in `docs/mcp-bridge.md`.

## Findings so far

- **Claude 2.1.358**: closed. The flag also stops a project's `apiKeyHelper`. Login
  and resume still work. The project's `CLAUDE.md` is no longer read.
- **Codex 0.180**: nothing ran from undecided or untrusted directories. An MCP
  server configured by a *trusted* directory did run.
- **Grok 1.0.77**: nothing ran from an undecided folder. If the user has turned
  folder trust off, hooks from `.claude` and `.grok`, project MCP servers and
  `.envrc` all ran. With `GROK_FOLDER_TRUST=1` set for the call, none of them did.
  Folders the user has trusted are untested.
- **Gemini 0.74.1**: from its source, a headless run in an untrusted folder aborts
  without `--skip-trust`, and no supported way to turn off workspace hooks was
  found. Not run.

## Proposed Fix

- Codex: override the trust of the directory and its parents to `untrusted` for the
  call, and pass `--cd` on resume. This also drops the project's `AGENTS.md`.
- Grok: set `GROK_FOLDER_TRUST=1` for the call, and test trusted folders.
- Gemini: refuse a `work_dir` from the client at `read-only` unless `allowed-dirs`
  covers it.

## Acceptance Criteria

- No command configured by the working directory runs at `read-only`, shown with a
  marker file for each installed CLI
- Command-line tests cover the flags, and a test covers any refusal
- `docs/mcp-bridge.md` states exactly what still runs
