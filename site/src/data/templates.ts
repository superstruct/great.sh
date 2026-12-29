export interface Template {
  name: string
  id: string
  description: string
  tools: string[]
  mcpServers: string[]
}

export const templates: Template[] = [
  {
    name: 'Minimal',
    id: 'ai-minimal',
    description: 'The lightest starting point: Claude Code and the bridge with a single tool.',
    tools: ['gh'],
    mcpServers: ['great-bridge'],
  },
  {
    name: 'Full Stack (TypeScript)',
    id: 'ai-fullstack-ts',
    description: 'TypeScript development on Node and Deno, with Claude Code and the bridge.',
    tools: ['Node 22', 'Deno', 'TypeScript', 'pnpm', 'uv', 'gh', 'bat', 'Starship'],
    mcpServers: ['filesystem', 'great-bridge'],
  },
  {
    name: 'Full Stack (Python)',
    id: 'ai-fullstack-py',
    description: 'Python development with uv, plus Node for JavaScript tooling.',
    tools: ['Python 3.12', 'Node 22', 'uv', 'gh', 'bat', 'Starship'],
    mcpServers: ['filesystem', 'great-bridge'],
  },
  {
    name: 'Multi-tenant SaaS',
    id: 'saas-multi-tenant',
    description: 'Hasura and AWS tooling for a multi-tenant product, with every bridge tool.',
    tools: ['Node 22', 'Python 3.12', 'pnpm', 'uv', 'gh', 'Hasura CLI', 'AWS CLI', 'CDK', 'bat', 'Starship'],
    mcpServers: ['filesystem', 'great-bridge'],
  },
]
