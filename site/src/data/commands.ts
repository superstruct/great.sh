export const installCommand = 'curl -sSL https://great.sh/install.sh | sh'

export const initWizardOutput = `$ great init --template ai-fullstack-ts

✓ Created great.toml from template 'ai-fullstack-ts'

$ great apply

Runtimes (via mise)
ℹ   deno latest — install
ℹ   node 22 — install

CLI Tools
✓   gh — already installed
✓   pnpm — already installed
ℹ   typescript — install 'typescript' with npm

MCP Servers
ℹ   filesystem — add to .mcp.json
ℹ   great-bridge — add to .mcp.json

Claude Code
✓   Claude Code — already installed`

export const sampleToml = `# great.toml

[project]
name = "my-saas-app"

[tools]
node = "22"
python = "3.12"

[tools.cli]
gh = "latest"
uv = "latest"
starship = "latest"

[agents.claude]
provider = "anthropic"

[mcp.playwright]
command = "npx"
args = ["-y", "@playwright/mcp@latest"]

[mcp.github]
url = "https://api.githubcopilot.com/mcp/"
headers = { Authorization = "Bearer \${GITHUB_PAT}" }

[mcp-bridge]
preset = "agent"
access = "read-only"

[secrets]
provider = "1password"
required = ["GITHUB_PAT"]`

export const loopInstallOutput = `$ great loop install --project

great.sh Loop — Installing plugin

✓ Marketplace registered
✓ Plugin installed via claude plugin install
✓ statusLine -> ~/.claude/settings.json
✓ .tasks/ created, .gitignore updated

great.sh Loop installed!

ℹ Roles: builder, verifier, reviewer + optional scout
ℹ Model: inherits your session model
ℹ Usage: claude -> /great:loop [task description]`

export const bridgeAddCommand =
  'claude mcp add --scope user great-bridge -- great mcp-bridge'

export const bridgeDemoOutput = `$ claude
> Get a second opinion on this diff: ask codex to review it,
  and ask the local ollama model to summarize the risk.

* great-bridge - prompt (backend: "codex")
  |- Codex: Rename is safe, but line 42 drops the error
     context — propagate the source error instead.

* great-bridge - prompt (backend: "ollama")
  |- Ollama: Low risk. One behavioral change in retry logic.

* Both backends agree the rename is safe. Fixing line 42.`

export const bridgeConfigToml = `[mcp-bridge]
backends = ["codex", "ollama"]
default-backend = "codex"
preset = "agent"

# read-only: read files and answer (default)
# workspace-write: also edit the working directory
# full: no sandbox, no approval prompts
access = "read-only"

allowed-dirs = ["~/src"]
timeout-secs = 300`
