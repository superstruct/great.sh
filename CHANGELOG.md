# Changelog

## 0.6.0 — unreleased

The Codex and Grok backends work again, backends are read-only by default, and
`great apply` asks before it changes anything.

### Breaking changes

- **Bridge backends are read-only by default.** They used to run with every
  approval check turned off. Set `access = "workspace-write"` or `"full"` in
  `[mcp-bridge]` to allow changes. `auto-approve` still works, with a warning:
  `true` means `full`, `false` means `read-only`.
- **Bridge results have one shape** for every backend. The answer is in `result`
  (`get_result` and `wait` called it `stdout`), and backend failures are errors.
  See [the migration notes](docs/mcp-bridge.md#migrating-from-auto-approve).
- **`great apply` shows its plan and asks.** Unattended runs need `--yes`. It
  installs only what `great.toml` declares, and exits non-zero if a step fails.
- **Unknown tool names are errors.** Name the package explicitly instead:
  `tool = { manager = "npm", package = "…", binary = "…" }`.
- **`.mcp.json` keeps `${NAME}` references** instead of secret values. Start
  Claude Code with `great vault run -- claude` to supply them.
- **`great mcp add` no longer guesses packages.** Names that are not well known
  need `--command` or `--url`.
- Commands that cannot do what was asked now exit non-zero.

If an earlier `great apply` wrote secrets into a `.mcp.json` that you committed,
rotate them.

### Fixed

- Codex and Grok calls failed because both CLIs dropped the flags the bridge used.
- A preset only hid tools from the list; clients could still call them.
- `allowed-dirs = ["~/src"]`, as documented, blocked every file. `~` now works.
- The bridge ignored an invalid `great.toml`, and any restrictions in it.
- Timeouts and cancelled calls left backend processes running.
- Prompts over 128 KiB could not be sent on Linux.
- `great apply` erased an existing `.mcp.json` that it could not parse, including
  any with an HTTP server. It now edits the file in place, and leaves entries it
  did not create alone.
- `great apply` could install unrelated npm packages named `gh`, `jq` or `rg`.
- `great mcp test` reported success for servers that did not start.
- Misspelled settings in `[mcp-bridge]`, and unknown sections, were ignored.
- `great apply` installed Claude Code and mise again when `~/.local/bin` was not on
  `PATH`.
- `great vault import` stored a trailing `# comment` as part of the secret.
- Locked or signed-out secret providers looked like missing secrets.
- `great template update` had no effect, and `template apply` dropped comments.
- Linux binaries needed glibc 2.39. They are now static and run on any distribution.
- `great update` exits non-zero when it fails, and replaces the binary atomically.

### Added

- MCP 2026-07-28 support, next to clients that use `initialize`.
- Session resume for Gemini and Grok; `model` and `effort` on every tool that
  calls a backend; token usage and cost in results; paging for long results.
- `great vault run -- <command>` runs a command with the project's secrets.
- HTTP MCP servers, `enabled = false`, and 13 well-known servers by name.
- Rate limits, reasoning effort and worktree in the statusline.
- Releases include `SHA256SUMS`, which `install.sh` and `great update` check before
  installing, and a build attestation for `gh attestation verify`.

## Loop plugin 0.5.0 — unreleased

- Hooks load. `hooks.json` had the wrong shape, so the statusline never showed
  the loop's agents.
- The build cycle runs as a plugin workflow, or with ordinary subagents. It no
  longer needs Claude Code's experimental agent teams, and `great loop install`
  no longer turns them on.
- The verifier and reviewer run in parallel, with fresh context. The reviewer and
  scout cannot edit files or run commands.
- `great loop install` updates an older plugin, grants no permissions, and leaves
  a custom statusline alone. It removes the teams config that earlier versions
  wrote, which Claude Code never read.
- Installing over a version from before the plugin removed your own hooks if they
  shared a matcher with one of ours. They are kept.
- Shorter prompts, and evals for the reviewer and backlog skill.

## Loop plugin 0.4.0 — 2026-07-11

Recalibrated the great.sh Loop for models with stronger self-direction: fewer
roles, evidence-gated termination.

### Changed

- Collapsed the 16-persona roster into 4 functional roles: **builder**,
  **verifier** (adversarial — tries to prove the change broken or insecure),
  **reviewer** (read-only quality), and an optional **scout**. The personas'
  checklists (testing, security audit, regression watch, performance, code
  structure, UX heuristics, output design, docs accuracy) are folded into the
  role prompts as review dimensions.
- Removed fixed inter-role round caps (3 plan rounds, 3 build-fix cycles,
  2 security, 2 UX, …). A phase now ends when its exit criteria are met —
  quality gates green plus no CONFIRMED blocking findings — with a single
  generous safety ceiling as a stuck-loop backstop.
- Verification is artifact-driven: a finding without a cited reproduction is
  PLAUSIBLE, not CONFIRMED, and only CONFIRMED CRITICAL/HIGH findings block.
  The builder answers findings with rerun evidence, not re-argument.
- Per-role model tiering now defaults to inheriting the session model. Pinning
  a tier per role remains supported in the teams config — e.g. Opus for
  security-audit-heavy verification, since Fable-class cyber safety
  classifiers can refuse security-probing work mid-audit.
- Spec writing and plan review moved from dedicated agents into the team-lead
  session, which self-reviews the spec against the retired reviewer's gap
  checklist before building.

### Removed

- 15 persona agent files (`nightingale`, `lovelace`, `socrates`, `humboldt`,
  `davinci`, `vonbraun`, `turing`, `kerckhoffs`, `rams`, `nielsen`, `knuth`,
  `gutenberg`, `hopper`, `dijkstra`, `wirth`). Legacy pre-plugin installs of
  these files are still cleaned up by `great loop install`.
