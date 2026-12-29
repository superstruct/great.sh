# > great.sh

**One MCP server, five AI backends.** Alpha — open to testing and feedback.

great.sh is a single Rust binary that puts every AI CLI on your machine behind
one MCP server — Gemini, Codex, Claude, Grok, and local Ollama — and can
provision the rest of your AI dev environment while it's at it. Open source,
Apache-2.0, built by [Superstruct](https://superstruct.nz).

## Quick start — the MCP bridge in 30 seconds

```sh
curl -sS https://great.sh/install.sh | sh          # install the great binary
claude mcp add --scope user great-bridge -- great mcp-bridge
claude
```

That's it. Claude Code now has bridge tools: ask it to *"use great-bridge to
ask codex for a second opinion on this diff"* or *"run this refactor question
past the local ollama model"*. The bridge auto-detects whichever backend CLIs
are installed (`gemini`, `codex`, `claude`, `grok`, `ollama`) — no Node.js, no
extra config. Backends are **read-only by default**: they can read files and
answer, but not change anything until you allow it.

Drop `--scope user` to register it for the current project only.

## The MCP bridge

`great mcp-bridge` is a stdio MCP server that puts several AI CLIs behind one
tool surface:

```
                                        ┌──> gemini CLI   (GEMINI_API_KEY)
 Claude Code ─── MCP (stdio) ──> great ──┼──> codex CLI    (login or OPENAI_API_KEY)
 (or any MCP client)          mcp-bridge├──> claude CLI   (login)
                                        ├──> grok CLI     (login or XAI_API_KEY)
                                        └──> ollama       (local, no key)
```

- **Access levels** — `read-only` (default), `workspace-write` or `full`, mapped
  to each CLI's own sandbox and permission flags. A client cannot raise it.
- **Sync and async** — `prompt` for a single round trip; `run`/`wait`/
  `get_result`/`kill_task` for background tasks with timeouts and cleanup
- **Higher-level tools** — `research` (query + file context), `analyze_code`
  (review / explain / optimize / security / test), and `clink` for a subagent
  with its own system prompt
- **One result shape** — answer, session ID, model, token usage, cost and errors
  in the same structured object for every backend
- **Session resume** — continue Claude, Codex, Gemini and Grok conversations
- **Presets** — `minimal` (1 tool), `agent` (7, default), `research` (9),
  `full` (10). Tools outside the preset cannot be called.
- **Current protocol** — MCP 2026-07-28, and older clients back to 2024-11-05

Configure it in `great.toml` (all optional):

```toml
[mcp-bridge]
backends = ["codex", "ollama"]    # default: auto-detect all installed
default-backend = "codex"
preset = "agent"                  # minimal | agent | research | full
access = "read-only"              # read-only | workspace-write | full
timeout-secs = 300
allowed-dirs = ["~/src"]          # restrict file-reading tools
```

Full reference — backends, access levels, config, migrating from `auto-approve`:
[docs/mcp-bridge.md](docs/mcp-bridge.md).

## Environment provisioning

The same binary sets up an AI dev environment from a single `great.toml`:

- **Declared, then confirmed** — `great init` writes the file; `great apply` shows
  what it would install or change and asks first. It touches only what the file
  declares. Use `--dry-run` to preview and `--yes` for unattended runs.
- **MCP servers** — `great mcp add playwright` for well-known servers, or
  `--command`/`--url` for any other. `great apply` writes them to `.mcp.json`
  without touching entries it did not create, and `great mcp test` connects to
  each server to check that it works.
- **Secrets stay out of files** — `.mcp.json` keeps `${NAME}` references.
  `great vault run -- claude` looks the values up in your environment, 1Password,
  Bitwarden or the system keychain, and passes them to that command only.

| Command | Description |
|---------|-------------|
| `great init` | Create a `great.toml` |
| `great apply` | Install and configure what `great.toml` declares |
| `great status` | Show environment status |
| `great mcp-bridge` | Run the multi-backend MCP bridge server |
| `great mcp` | Add, list and test MCP servers |
| `great vault` | Store secrets, and run commands with them |
| `great doctor` | Diagnose environment issues |
| `great update` | Update great.sh, verifying the download |
| `great diff` | Show configuration diff |
| `great template` | Manage configuration templates |
| `great sync` | Export/import config snapshots (local storage) |
| `great loop` | Install and manage the great.sh Loop plugin |

## The great.sh Loop

A Claude Code plugin that takes one task from spec to commit. Nothing counts as
done until a second agent has run it.

- **builder** — implements the spec and makes the quality gates pass
- **verifier** — runs the change and tries to prove it broken or insecure; every
  finding that blocks cites a reproduction
- **reviewer** — judges structure, simplicity, UX and docs; cannot run commands or
  edit files
- **scout** (optional) — maps unfamiliar code before the spec is written

```
Spec (you) → Build → Verify + Review, in parallel → Fix → … → Commit (you)
```

Your session is the lead: it writes the spec and commits. The verifier and
reviewer start with fresh context and see the spec and the change, not the
builder's explanation. The cycle ends when every gate passes, no confirmed
critical or high finding is open and the reviewer approves — not after a fixed
number of rounds. It runs as a plugin workflow, or with subagents where workflows
are not available. No experimental settings are needed.

```sh
great loop install            # installs or updates the plugin
great loop install --project  # adds .tasks/ working state to the current repo
claude                        # then: /great:backlog → /great:loop
```

## Templates

Start from a template with `great init --template <name>`, or merge one into an
existing `great.toml` with `great template apply <name>`:

| Template | Contents |
|----------|----------|
| `ai-minimal` | Claude Code, the MCP bridge and `gh` |
| `ai-fullstack-ts` | Node 22, Deno, TypeScript and pnpm, with a filesystem MCP server |
| `ai-fullstack-py` | Python 3.12 with uv, Node 22, with a filesystem MCP server |
| `saas-multi-tenant` | Node, Python, Hasura and AWS CLIs, with every bridge tool |

## Development

```sh
# CLI
cargo build
cargo test                       # needs jq and node
cargo clippy

# Marketing site
pnpm dev
pnpm build:site
```

## Status and roadmap

Alpha. The MCP bridge, provisioning (`init`/`apply`/`doctor`), secret providers
and the Loop plugin work today; see the [changelog](CHANGELOG.md) for what changed.

`great sync` saves snapshots of `great.toml` on this machine. A hosted cloud-sync
service is **not planned** — commit `great.toml`, and use a shared secret provider
for credentials.

Questions, bugs and ideas: [Discussions](https://github.com/superstruct/great.sh/discussions)

## License

Apache-2.0 — see [LICENSE](LICENSE)

Built by [Superstruct](https://superstruct.nz). Copyright 2025 Superstruct Ltd
