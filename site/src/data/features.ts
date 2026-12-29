export interface Feature {
  title: string
  description: string
  icon: string
}

export const features: Feature[] = [
  {
    title: 'One MCP Server, Five Backends',
    description:
      'The great.sh MCP bridge puts Gemini, Codex, Claude, Grok, and local Ollama behind one stdio MCP server: sync prompts, background tasks, research and code-analysis tools. Read-only by default. One claude mcp add and every backend is on tap.',
    icon: 'bridge',
  },
  {
    title: 'Declared, Then Confirmed',
    description:
      'One great.toml describes your tools, runtimes and shell. great apply shows what it would change and asks first. It touches only what the file declares.',
    icon: 'terminal',
  },
  {
    title: 'MCP Server Management',
    description:
      'Add well-known servers by name, or any other by command or URL. Entries you wrote yourself in .mcp.json are never touched, and great mcp test connects to each server to check that it works.',
    icon: 'server',
  },
  {
    title: 'Credential Vault',
    description:
      'Config files hold references, never values. great vault run looks secrets up in your environment, 1Password, Bitwarden or system keychain, and passes them to one command only.',
    icon: 'shield',
  },
  {
    title: 'An Evidence-Gated Loop',
    description:
      'A Claude Code plugin that takes a task from spec to commit. A builder implements it, an adversarial verifier tries to break it, a reviewer guards quality, and nothing ships without cited command output. Run great loop install to set it up.',
    icon: 'brain',
  },
]
