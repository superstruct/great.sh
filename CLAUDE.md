# great.sh — The Managed AI Dev Environment

## What this is

Monorepo for great.sh: a Rust CLI (`great`) that configures AI dev environments, plus a React marketing site.

## Tech stack

- **CLI**: Rust 2021, clap 4 (derive), anyhow, tokio, reqwest (rustls), rmcp 3
- **Site**: React 18 + TypeScript, Vite 7, Tailwind CSS 3, Motion
- **Infra**: AWS CDK (S3 + CloudFront + Route53 + ACM + OIDC), GitHub Actions

## Commands

### Rust CLI
- `cargo build` — build the CLI
- `cargo run -- <subcommand>` — run a subcommand
- `cargo test` — run integration tests
- `cargo clippy` — lint

### Marketing site
- `pnpm dev` — site dev server
- `pnpm build:site` — typecheck + production build
- `pnpm --filter great-sh preview` — preview production build

## Project structure

```
Cargo.toml                # Rust CLI package
src/                      # Rust source
├── main.rs               # Entry point, CLI dispatch
├── cli/                  # Subcommand modules (init, apply, status, sync, vault, mcp, mcp_bridge, doctor, update, diff, template, loop_cmd, statusline, bootstrap, sudo, tuning, output, util)
├── config/               # great.toml loading, schema, atomic file writes, ${NAME} references
├── platform/             # OS/arch/WSL detection + PlatformCapabilities (package managers, WSL2)
├── mcp/                  # .mcp.json editing, known servers, connection probe, bridge/ server
├── vault/                # Secret providers and prompt
└── sync/                 # Local great.toml snapshots
tests/                    # Integration tests (assert_cmd)
site/                     # Marketing site (React + Vite)
├── index.html            # Vite entry point
├── src/                  # React components, data, hooks, styles
├── package.json          # Site dependencies
└── vite.config.ts        # Vite config
infra/cdk/                # AWS CDK stack
.github/workflows/        # ci, release (tags), deployment (site), cdk; site and deploy-site are reusable
```

## Conventions

### Rust
- Use `anyhow::Result` for application errors
- No `.unwrap()` in production code — propagate errors with `?`
- A command that could not do what was asked exits non-zero
- Never rewrite a user's config file from a parsed model: edit it in place (`toml_edit`, `serde_json::Value`), write it with `config::file::write_atomic`, and stop if it does not parse
- Backend CLI flags change often: check them against the installed CLI, and keep `docs/mcp-bridge.md` in step
- Each CLI subcommand: `Args` struct (clap derive) + `pub fn run(args) -> Result<()>`
- Nested subcommands (sync, vault, mcp, template) use inner enums

### Site
- Dark terminal theme: bg `#0a0a0a`, accent green `#22c55e`, red brand `#dc2626`
- Fonts: Space Grotesk (headings), Inter (body), JetBrains Mono (code)
- Section data in `site/src/data/`, components are presentation-only
- Path alias: `@/` → `./site/src/`

## Deployment

- `Cargo.toml` holds the version; `Cargo.lock` must match. A `v*` tag must name that version or the release stops
- Tag push (`v*`) runs `release.yml`: all of `ci.yml` (static Linux and macOS binaries, smoke-tested), then checksums, a build attestation and the GitHub Release, then the site. A pre-release tag (`v1.0.0-rc1`) never becomes `latest` and does not deploy the site
- Push to `release` branch deploys the site, and the CDK stack if `infra/cdk/` changed, via GitHub Actions OIDC
- `install.sh` and `site/public/install.sh` must stay identical, and refuse a download that does not match `SHA256SUMS`
- Actions are pinned by commit SHA. `deny.toml` gates advisories, licenses and sources; a waiver needs a reason and a revisit date
- CDK stack manages infra (S3 + CloudFront + ACM + Route53 + IAM OIDC roles)
- `CLOUDFRONT_DISTRIBUTION_ID` GitHub repo variable used for cache invalidation

## great.sh Loop (`loop/`)

The `loop/` directory contains the great.sh Loop — an evidence-gated AI agent methodology shipped as a Claude Code plugin: builder, verifier, and reviewer roles plus an optional scout, led by the user's own session. The build cycle runs as a plugin workflow (`workflows/build-cycle.js`), or with ordinary subagents where workflows are unavailable; it does not use agent teams. Phases end when exit criteria are met (quality gates green, no CONFIRMED blocking findings), never on fixed round caps. `great loop install` registers the `great-sh` marketplace and runs `claude plugin install great@great-sh`. These instructions are **stack-agnostic** and must work with any language/framework/toolchain.

### Structure
```
loop/
├── .claude-plugin/  # plugin.json manifest
├── agents/          # Role definitions (builder, verifier, reviewer, scout)
├── skills/          # Slash-command skills (/great:loop, /great:backlog, /great:bugfix, /great:deploy, /great:discover)
├── hooks/           # hooks.json — statusline state-tracking hooks
├── scripts/         # update-state.sh hook handler
├── workflows/       # build-cycle.js, the build → verify + review → fix cycle
├── evals/           # `claude plugin eval` cases
└── observer-template.md
```

### Key rules for loop files
- **Validate every change** — `claude plugin validate --strict ./loop`; bump `plugin.json` so installs update
- **No language-specific commands** — agents detect build system from config files
- **No repo-specific paths** — no hardcoded paths to any project
- **Only reference tools installed by great.sh** — `gh` CLI, standard Unix tools
- **Context7 MCP** for library docs, not language-specific package registries
