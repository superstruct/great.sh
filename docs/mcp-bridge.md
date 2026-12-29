# The great.sh MCP Bridge

`great mcp-bridge` is an MCP server that lets one AI client call other AI
command-line tools. It speaks MCP over stdio and is part of the `great`
binary — no Node.js, no daemon, no configuration required to get started.

```
                                        ┌──> gemini CLI   (GEMINI_API_KEY)
 Claude Code ─── MCP (stdio) ──> great ──┼──> codex CLI    (login or OPENAI_API_KEY)
 (or any MCP client)          mcp-bridge├──> claude CLI   (login)
                                        ├──> grok CLI     (login or XAI_API_KEY)
                                        └──> ollama       (local, no key)
```

## Quickstart

```sh
# 1. Install great.sh
curl -sS https://great.sh/install.sh | sh

# 2. Register the bridge with Claude Code (all projects)
claude mcp add --scope user great-bridge -- great mcp-bridge

# 3. Use it
claude
> Use great-bridge to ask codex for a second opinion on this diff.
```

The bridge finds every supported CLI on your `PATH` when it starts. If there
are none, it still starts, but offers no tools and says so on stderr.

Any MCP client works. The bridge supports the stateless 2026-07-28 revision of
MCP (`server/discover`) and clients that open with `initialize`, back to
2024-11-05.

**Backends are read-only by default.** They can read files and answer, but not
edit files or change anything else. See [Access levels](#access-levels).

## Backends

| Backend | Binary | Authentication | Path override | Resume | `effort` |
|---------|--------|----------------|---------------|--------|----------|
| Gemini CLI | `gemini` | `GEMINI_API_KEY` | `GREAT_GEMINI_CLI` | yes | no |
| Codex CLI | `codex` | login or `OPENAI_API_KEY` | `GREAT_CODEX_CLI` | yes | yes |
| Claude CLI | `claude` | login | `GREAT_CLAUDE_CLI` | yes | `low` to `max` |
| Grok CLI | `grok` | login or `XAI_API_KEY` | `GREAT_GROK_CLI` | yes | yes |
| Ollama | `ollama` | none (local) | `GREAT_OLLAMA_CLI` | no | as `--think=<level>` |

- The bridge needs current CLIs. It was written against Codex 0.180, Grok
  1.0.77, Claude 2.1.358 and Gemini 0.74.1. Older versions may reject the flags
  it passes.
- The path override is checked before `PATH`. Set it to an absolute path to pin
  a specific build.
- Ollama's default model is `gemma4`. Override it with `GREAT_OLLAMA_MODEL` or
  the `model` parameter. Ollama downloads a missing model on first use, which
  can take longer than the timeout.
- Google moved individual Gemini accounts to its Antigravity CLI (`agy`), which
  the bridge does not support. Paid API keys and enterprise accounts still work
  with `gemini`.
- Anthropic has announced that `claude -p` will use `--bare` by default in a
  future version. Bare mode ignores subscription logins and needs
  `ANTHROPIC_API_KEY`. There is no flag to opt out of it yet.
- `great doctor` reports which backends are installed and which API keys are
  set.

## Access levels

`access` decides what backends may do on your machine. Set it in `great.toml`
or with `--access`. It applies to every call, and a client cannot change the
setting.

| Backend | `read-only` *(default)* | `workspace-write` | `full` |
|---------|-------------------------|-------------------|--------|
| Claude | `--tools Read,Grep,Glob,WebSearch,WebFetch --permission-mode dontAsk --strict-mcp-config --setting-sources user`: no shell, edit or MCP tools | `--permission-mode acceptEdits`: edits files in the working directory; other actions run only if your settings allow them | `--dangerously-skip-permissions` |
| Codex | `--sandbox read-only`: commands run, but cannot write | `--sandbox workspace-write`: writes only in the working directory and temporary directories | `--sandbox danger-full-access` |
| Gemini | `--approval-mode default` with an admin policy that allows only read tools; no MCP servers | `--approval-mode auto_edit`: edits files in the workspace; shell commands run only if your policies allow them | `--approval-mode yolo` |
| Grok | `--permission-mode dontAsk` with only read and web tools, MCP tools denied | `--sandbox workspace --permission-mode acceptEdits`: writes only in the working directory, `~/.grok` and temporary directories | `--always-approve` |
| Ollama | Plain text in and out, so nothing to restrict | same | same |

What the levels do **not** cover:

- **Reading.** No level limits which files a backend can read, and answers can
  contain what it read. `allowed-dirs` limits the bridge, not the backends.
- **CLI configuration and hooks.** Backends load your settings, and your own hooks
  run at every level. At `read-only`, Claude ignores the settings of the directory
  it runs in, hooks included, and does not read its `CLAUDE.md`. The other backends may still load theirs, and Gemini
  is told to trust the directory (`--skip-trust`), so a hook there could run
  commands at any level. A client can choose that directory with `work_dir`. Only
  use directories you trust, and set `allowed-dirs` to limit the choice.
- **MCP servers of Codex.** Codex has no switch to turn off all configured MCP
  servers, and they run outside its sandbox. At `read-only`, the other backends
  get no MCP tools. At higher levels, all backends keep yours. The exception is
  Grok, which normally also loads Claude's servers; the bridge turns that off.
- **Gemini with system-wide policies.** If an administrator installed Gemini
  policies on the machine, Gemini ignores the bridge's policy and applies only
  those, along with your own.
- **Grok on Linux without `bubblewrap`.** Grok then refuses to start at
  `workspace-write`. Its error says how to install it.

A resumed Grok session keeps the sandbox it was started with. Grok reports an
error if the access level asks for another one.

## Tools

| Tool | What it does |
|------|--------------|
| `prompt` | Ask a backend and wait for the answer |
| `run` | Start a background task; returns a `task_id` at once |
| `wait` | Wait for up to 50 tasks and return their results |
| `list_tasks` | List tasks with status and duration, without their results |
| `get_result` | Get a task's result or status, in parts if it is long |
| `kill_task` | Stop a running task and its processes |
| `cleanup_tasks` | Remove finished tasks: those past the TTL, or all with `force` |
| `research` | Ask a question with local files as context |
| `analyze_code` | Work on a snippet or file: `review`, `explain`, `optimize`, `security`, `test` |
| `clink` | Start a background subagent with its own system prompt |

Tools that call a backend (`prompt`, `run`, `research`, `analyze_code`,
`clink`) accept:

- `backend`: which CLI to call. The default is `default-backend`, or else the
  first one found.
- `model`: passed to the CLI as is.
- `effort`: reasoning effort. Gemini has no such setting and returns an error.

`prompt`, `run` and `clink` also accept `session_id`, which continues an earlier
conversation. `run` and `clink` accept `work_dir`. Most CLIs look for sessions
in the current directory, so resume with the same `work_dir` as before.

`research` and `analyze_code` include at most 100 KiB of each file and mark where
they cut it. A prompt can be up to 8 MiB in total.

### Results

`prompt`, `research`, `analyze_code` and `get_result` return the same object
for every backend, and `wait` returns a list of them:

```json
{
  "backend": "claude",
  "status": "completed",
  "result": "The answer",
  "session_id": "03deb573-...",
  "model": "claude-opus-5-6",
  "usage": { "input_tokens": 8331, "cached_input_tokens": 4158, "output_tokens": 12 },
  "cost_usd": 0.034,
  "duration_ms": 7949,
  "exit_code": 0,
  "total_chars": 10,
  "output_truncated": false
}
```

- `status` is `running`, `completed`, `failed`, `timed_out` or `killed`.
- `error` explains any status other than `running` and `completed`. `result`
  can then hold a partial answer.
- `input_tokens` includes cached tokens. Fields the backend does not report are
  left out. `cost_usd` is the cost of this call alone, also in a resumed session.
- `output_truncated` means that the CLI printed more than 8 MiB, and the bridge
  dropped the middle of it.

The object is sent as structured content and as JSON text. If `prompt`,
`research` or `analyze_code` fails, the tool result has `isError: true` and its
text is the error message. A failed background task has the status `failed`;
`wait` and `get_result` report it as a normal result.

**Long results.** A reply holds up to 40,000 characters, which `wait` divides
among its tasks. If there is more, `next_offset` is set: call
`get_result(task_id, offset)` with it for the next part. Long answers from
`prompt`, `research` and `analyze_code` get a `task_id` for this. `max_chars`
raises the limit to at most 100,000. With the `minimal` preset there is no
`get_result`, so long answers are cut.

### Presets

A preset decides which tools clients can see and call:

| Preset | Tools |
|--------|-------|
| `minimal` | `prompt` (1) |
| `agent` *(default)* | + `run`, `wait`, `list_tasks`, `get_result`, `kill_task`, `cleanup_tasks` (7) |
| `research` | + `research`, `analyze_code` (9) |
| `full` | + `clink` (10) |

## Configuration

The bridge reads the `[mcp-bridge]` section of the nearest `great.toml`, in the
current directory or above it. Command-line flags win. Everything is optional:

```toml
[mcp-bridge]
# Restrict to a subset of backends (default: all that are installed)
backends = ["gemini", "ollama"]

# Backend used when a tool call omits `backend`
# (default: the first one found)
default-backend = "gemini"

# Tool preset: minimal | agent | research | full (default: agent)
preset = "agent"

# What backends may do: read-only | workspace-write | full (default: read-only)
access = "read-only"

# Time limit for one backend call, in seconds (default: 300)
timeout-secs = 300

# Directories that research and analyze_code may read from, and that work_dir
# must be in (default: unrestricted). `~` is your home directory.
allowed-dirs = ["~/src"]

# Remove finished tasks after this many seconds (default: 1800)
cleanup-ttl-secs = 1800
```

Flags: `--backends`, `--preset`, `--access`, `--timeout`, `--allowed-dirs`, and
`--log-level` (`off` to `trace`; logs go to stderr).

The bridge refuses to start if `great.toml` exists but cannot be read or is
invalid, if `[mcp-bridge]` has a setting it does not know, or if none of the `allowed-dirs` exist. Starting anyway would drop
restrictions you rely on.

## Migrating from `auto-approve`

Earlier versions had `auto-approve`, which was on by default. `access` replaces
it, and the default is now `read-only`.

| Before | Now |
|--------|-----|
| not set | `read-only`. To let backends make changes, set `access = "workspace-write"` or `"full"` |
| `auto-approve = true` | same as `access = "full"`, with a deprecation warning |
| `auto-approve = false` | same as `access = "read-only"`, with a deprecation warning |

If both keys are set, `access` wins.

Other changes that scripts may notice:

- Results have the shape described above. The answer is in `result`;
  `get_result` and `wait` used to call it `stdout`. `is_structured` is gone, and
  `stderr` is returned only by `get_result` with `verbose`. `research` and
  `analyze_code` used to return plain text.
- `run`, `clink`, `kill_task` and `list_tasks` return objects. The status of a
  failed task is `failed`, with the message in `error`.
- Backend failures are errors. Before, many looked like normal answers.
- `research` returns an error if it cannot read a file, instead of asking the
  backend anyway.
- `session_id` with Ollama is an error instead of being ignored.

## Security notes

- **Credentials.** The bridge never stores, reads or logs API keys. Each CLI uses
  its own login or environment. To manage keys, use `great vault` and
  `great apply`.
- **Prompts** go to backends through stdin. Grok prompts and Claude system prompts
  go through a temporary file that only you can read and that is deleted after
  the call. They are never part of the command line, where other users could see
  them. The bridge uses no shell.
- **Arguments.** Values such as `model` and `session_id` cannot start with a dash,
  so a client cannot add flags that lift the restrictions.
- **File access.** Without `allowed-dirs`, `research` and `analyze_code` can read
  any file you can. Symbolic links are resolved before the check.
- **Processes.** Each call runs in its own process group. The whole group is
  stopped on a timeout, when the client cancels the request, on `kill_task`, and
  when the bridge exits. A process that moves itself to another group, or a
  bridge killed with SIGKILL, escapes this.
- **Nesting.** Backends load your MCP servers, which can include this bridge. A
  bridge started below another one offers no tools, so backends cannot call each
  other without end. It recognizes this by the `GREAT_BRIDGE_DEPTH` environment
  variable and by its parent processes.

## Adding a backend

1. **`src/mcp/bridge/backends.rs`** — add a variant to `Backend`, an entry to
   `BACKEND_SPECS`, and an arm to `build_command`. Map all three access levels
   to flags that the CLI enforces, and document any gap in this file. Pass the
   prompt through stdin or a private file.
2. **`src/mcp/bridge/parsers.rs`** — add a parser for the CLI's output and an arm
   in `parse_output`. Prefer structured output. Set `error` for failures the CLI
   reports and `problem` for incomplete output.
3. **`src/config/schema.rs`** — add the name to `KNOWN_BRIDGE_BACKENDS`.
4. **Tests** — add the exact command lines in `backends.rs`, a parser test with
   real output in `tests/fixtures/bridge/`, and the CLI's output format to
   `fake-cli.sh` there, which `tests/mcp_bridge.rs` uses.

`great doctor` picks the new backend up through `all_backend_specs()`.

## Troubleshooting

- **"No AI CLI backends found"** — nothing on `PATH`. Install a backend CLI, or
  set `GREAT_<BACKEND>_CLI` to its absolute path.
- **"backend failed (exit code N)"** — the rest of the message comes from the CLI.
  `unexpected argument` means that its version does not match the bridge; update
  it. For more detail, call `get_result` with `verbose`.
- **The backend says it cannot edit files** — that is the default. Set `access`
  to `workspace-write` or `full`.
- **Calls time out** — raise `timeout-secs`, or `timeout_secs` on `run`. If the
  client gives up first, use `run` and `wait` instead of `prompt`.
- **No tools are listed** — either no backend was found or the bridge is nested.
  The server instructions and stderr say which.
- **Debugging** — `great mcp-bridge --log-level debug` logs the command line and
  status of each call to stderr, without the prompt. At `trace`, whole requests
  are logged, prompts included.
