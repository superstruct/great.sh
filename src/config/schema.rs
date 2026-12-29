use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::config::refs;
use crate::platform::package_manager::Manager;

/// Top-level great.toml configuration.
///
/// Represents the full schema for a project's `great.toml` file, including
/// project metadata, tool versions, AI agent definitions, MCP server configs,
/// secret management, and platform-specific overrides.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GreatConfig {
    /// Project metadata (name, description).
    pub project: Option<ProjectConfig>,
    /// Tool versions and CLI tool declarations.
    pub tools: Option<ToolsConfig>,
    /// Named AI agent configurations.
    pub agents: Option<BTreeMap<String, AgentConfig>>,
    /// Named MCP (Model Context Protocol) server configurations.
    pub mcp: Option<BTreeMap<String, McpConfig>>,
    /// Secret/credential management configuration.
    pub secrets: Option<SecretsConfig>,
    /// Platform-specific overrides (macOS, Linux, WSL2).
    pub platform: Option<PlatformConfig>,
    /// MCP bridge server configuration.
    #[serde(rename = "mcp-bridge", skip_serializing_if = "Option::is_none")]
    pub mcp_bridge: Option<McpBridgeConfig>,
}

impl GreatConfig {
    /// The section names `great.toml` can have.
    const SECTIONS: [&'static str; 7] = [
        "project",
        "tools",
        "agents",
        "mcp",
        "secrets",
        "platform",
        "mcp-bridge",
    ];

    /// Check for sections that would be ignored because of their name.
    ///
    /// One that looks like a misspelled `[mcp-bridge]` or `[mcp]` is an error,
    /// as it may hold restrictions. Others only get a warning, so that a file
    /// written for a newer version still loads.
    pub fn check_sections(document: &toml::Table) -> Vec<ConfigMessage> {
        document
            .keys()
            .filter(|key| !Self::SECTIONS.contains(&key.as_str()))
            .map(|key| {
                if key.to_ascii_lowercase().starts_with("mcp") {
                    ConfigMessage::Error(format!(
                        "unknown section [{key}] -- did you mean [mcp-bridge] or [mcp.<name>]?"
                    ))
                } else {
                    ConfigMessage::Warning(format!(
                        "unknown section [{key}] is ignored -- known sections: {}",
                        Self::SECTIONS.join(", ")
                    ))
                }
            })
            .collect()
    }
}

/// Project metadata section.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    /// The project name.
    pub name: Option<String>,
    /// Project version string (e.g., "1.0.0"). Informational only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// A brief description of the project.
    pub description: Option<String>,
}

/// Tools section — top-level keys are runtime versions, `[tools.cli]` holds CLI tools.
///
/// Templates can declare their own `[tools.cli]` entries (e.g. `hasura-cli`,
/// `aws`, `cdk`) which get merged into the user's config when applied via
/// `great template apply`. This lets domain-specific templates pull in the
/// CLI tools they need.
///
/// A `[tools.cli]` value is normally just a version. That works for the tools
/// `great` knows how to install (see `platform::tools`); any other tool has to
/// say where it comes from, because the same name often belongs to unrelated
/// packages in different registries:
///
/// ```toml
/// [tools.cli]
/// my-tool = { manager = "npm", package = "@scope/my-tool", version = "1.2.3", binary = "mytool" }
/// ```
///
/// Example:
/// ```toml
/// [tools]
/// node = "22"
/// python = "3.12"
/// deno = "latest"
///
/// [tools.cli]
/// ripgrep = "latest"
/// gh = "latest"
/// bat = "latest"
/// pnpm = "latest"
/// uv = "latest"
/// starship = "latest"
/// # Cloud CLIs
/// aws = "latest"
/// cdk = "latest"          # npm package aws-cdk
/// az = "latest"           # Homebrew cask azure-cli (macOS)
/// gcloud = "latest"       # Homebrew cask gcloud-cli (macOS)
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolsConfig {
    /// Runtime tools with their version strings (e.g., `node = "22"`).
    /// These are collected via `#[serde(flatten)]` from any top-level key
    /// in the `[tools]` table that is not `cli`.
    #[serde(flatten)]
    pub runtimes: BTreeMap<String, String>,
    /// CLI tools under `[tools.cli]`: a version, or an explicit package.
    pub cli: Option<BTreeMap<String, CliTool>>,
}

/// One `[tools.cli]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "expected a version string such as \"latest\", or a table such as \
                 { manager = \"npm\", package = \"some-package\", version = \"1.2.3\", binary = \"cmd\" } \
                 where manager is brew, brew-cask, npm, apt or cargo, and version and binary are optional"
)]
pub enum CliTool {
    /// Version of a tool `great` knows how to install (`"latest"` for any).
    Version(String),
    /// Exactly which package to install, and from which manager.
    Package(PackageSpec),
}

impl CliTool {
    /// The declared version, `"latest"` when none was given.
    pub fn version(&self) -> &str {
        match self {
            CliTool::Version(v) => v,
            CliTool::Package(p) => p.version.as_deref().unwrap_or("latest"),
        }
    }
}

/// An explicitly named package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSpec {
    /// The package manager to install from.
    pub manager: Manager,
    /// The package's name in that manager.
    pub package: String,
    /// Version to install; the manager's current version when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Command the package provides, when it differs from the tool's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

/// One entry of a platform's `extra_tools`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "expected the name of a known tool, or a table such as \
                 { manager = \"brew\", package = \"some-package\", binary = \"cmd\" }"
)]
pub enum ExtraTool {
    /// Name of a tool `great` knows how to install.
    Name(String),
    /// Exactly which package to install, and from which manager.
    Package(PackageSpec),
}

/// Configuration for a named AI agent.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentConfig {
    /// The provider for this agent (e.g., "anthropic", "openai").
    pub provider: Option<String>,
    /// The model identifier (e.g., "claude-sonnet-5").
    pub model: Option<String>,
    /// API key or secret reference (e.g., "${ANTHROPIC_API_KEY}").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Whether this agent is active. Defaults to true when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Configuration for a named MCP (Model Context Protocol) server.
///
/// A server is either a local process (`command`, with `args` and `env`) or a
/// remote endpoint (`url`, with `headers`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpConfig {
    /// The command that starts a local server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments to pass to the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// Environment variables for the server process.
    /// Values may contain `${SECRET_NAME}` references.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    /// Transport type: `"stdio"` or `"http"`. Inferred from `command` or `url`
    /// when absent. `"sse"` is accepted for servers that offer nothing newer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Endpoint of a remote server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// HTTP headers to send to a remote server.
    /// Values may contain `${SECRET_NAME}` references.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    /// Whether this MCP server is active. Defaults to true when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// How to reach an MCP server, borrowed from a valid [`McpConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpEndpoint<'a> {
    /// A local process speaking over its standard streams.
    Stdio { command: &'a str },
    /// A remote streamable HTTP endpoint.
    Http { url: &'a str },
    /// A remote endpoint using the deprecated HTTP+SSE transport.
    Sse { url: &'a str },
}

impl McpEndpoint<'_> {
    /// Short description for status output.
    pub fn describe(&self) -> &str {
        match self {
            McpEndpoint::Stdio { command } => command,
            McpEndpoint::Http { url } | McpEndpoint::Sse { url } => url,
        }
    }

    /// The transport's name, as used in `.mcp.json`.
    pub fn transport(&self) -> &'static str {
        match self {
            McpEndpoint::Stdio { .. } => "stdio",
            McpEndpoint::Http { .. } => "http",
            McpEndpoint::Sse { .. } => "sse",
        }
    }
}

impl McpConfig {
    /// Whether the server should be configured.
    pub fn is_enabled(&self) -> bool {
        self.enabled != Some(false)
    }

    /// Work out the server's transport, or explain why the entry is invalid.
    pub fn endpoint(&self) -> Result<McpEndpoint<'_>, String> {
        let command = self.command.as_deref().filter(|c| !c.trim().is_empty());
        let url = self.url.as_deref().filter(|u| !u.trim().is_empty());

        match (self.transport.as_deref(), command, url) {
            (None | Some("stdio"), Some(command), None) | (Some("stdio"), Some(command), _) => {
                Ok(McpEndpoint::Stdio { command })
            }
            (Some("stdio"), None, _) => Err("transport 'stdio' requires a 'command'".into()),
            (None | Some("http"), None, Some(url)) | (Some("http"), _, Some(url)) => {
                Ok(McpEndpoint::Http { url })
            }
            (Some("sse"), _, Some(url)) => Ok(McpEndpoint::Sse { url }),
            (Some(t @ ("http" | "sse")), _, None) => {
                Err(format!("transport '{t}' requires a 'url' field"))
            }
            (Some(other), _, _) => Err(format!(
                "unknown transport '{other}' -- expected 'stdio' or 'http'"
            )),
            (None, Some(_), Some(_)) => {
                Err("has both 'command' and 'url' -- set transport to 'stdio' or 'http'".into())
            }
            (None, None, None) => {
                Err("needs a non-empty 'command' (local server) or 'url' (remote server)".into())
            }
        }
    }
}

/// Secret and credential management configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SecretsConfig {
    /// The secret provider: `"env"`, `"1password"`, `"bitwarden"`, `"keychain"`.
    pub provider: Option<String>,
    /// Secret keys that must be present for the project to function.
    pub required: Option<Vec<String>>,
}

/// Platform-specific override container.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlatformConfig {
    /// Overrides applied on macOS.
    pub macos: Option<PlatformOverride>,
    /// Overrides applied on WSL2.
    pub wsl2: Option<PlatformOverride>,
    /// Overrides applied on native Linux.
    pub linux: Option<PlatformOverride>,
}

/// Platform-specific overrides that augment the base configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlatformOverride {
    /// Additional tools to install on this platform: names of known tools, or
    /// `{ manager = "...", package = "..." }` tables as in `[tools.cli]`.
    pub extra_tools: Option<Vec<ExtraTool>>,
}

/// Configuration for the `[mcp-bridge]` section of `great.toml`.
///
/// Controls which AI CLI backends the bridge exposes, the default backend
/// for tool calls that omit a backend parameter, and per-task timeout.
///
/// An unknown key is an error: a misspelled `allowed-dirs` or `access` would
/// otherwise drop a restriction without a word.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct McpBridgeConfig {
    /// Restrict to a subset of backends (default: auto-detect all installed).
    /// Valid values: "gemini", "codex", "claude", "grok", "ollama".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backends: Option<Vec<String>>,

    /// Backend to use when a tool call omits the `backend` parameter.
    /// Falls back to the first discovered backend if unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_backend: Option<String>,

    /// Per-task timeout in seconds (default: 300).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,

    /// Tool preset: "minimal", "agent", "research", "full" (default: "agent").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,

    /// What backends may do: "read-only" (default), "workspace-write" or "full".
    /// Mapped to each CLI's own sandbox and permission flags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessLevel>,

    /// Deprecated predecessor of `access`: `true` means "full" and `false`
    /// means "read-only". Ignored when `access` is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_approve: Option<bool>,

    /// Optional directory allowlist for file-reading tools (research, analyze_code).
    /// When set, only files under these directories can be read, and `work_dir`
    /// must be inside them. A leading `~` is the home directory; relative paths
    /// are resolved from the bridge's working directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_dirs: Option<Vec<String>>,

    /// How long (in seconds) to keep completed/failed tasks before auto-cleanup.
    /// Default: 1800 (30 minutes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_ttl_secs: Option<u64>,
}

impl McpBridgeConfig {
    /// The configured access level, honouring the deprecated `auto-approve`
    /// key when `access` is absent. `None` when neither is set.
    pub fn access_level(&self) -> Option<AccessLevel> {
        self.access.or(self.auto_approve.map(|approve| {
            if approve {
                AccessLevel::Full
            } else {
                AccessLevel::ReadOnly
            }
        }))
    }
}

/// How much a bridge backend may change on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum AccessLevel {
    /// Read files and answer; no edits and no state-changing commands.
    #[default]
    ReadOnly,
    /// Also edit files in the working directory.
    WorkspaceWrite,
    /// No restrictions and no approval prompts.
    Full,
}

impl AccessLevel {
    /// The spelling used in `great.toml` and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::Full => "full",
        }
    }
}

/// Backend names accepted in the `[mcp-bridge]` section.
const KNOWN_BRIDGE_BACKENDS: [&str; 5] = ["gemini", "codex", "claude", "grok", "ollama"];

/// A validation message produced by [`GreatConfig::validate`].
#[derive(Debug, Clone)]
pub enum ConfigMessage {
    /// A non-fatal issue that should be reported to the user.
    Warning(String),
    /// A fatal issue that prevents the config from being used.
    Error(String),
}

impl GreatConfig {
    /// Validate the configuration, returning a list of warnings and errors.
    ///
    /// Checks include:
    /// - Agents should have at least a provider or model specified.
    /// - Secret names in `secrets.required` must be valid environment variable names
    ///   (ASCII alphanumeric and underscores only).
    pub fn validate(&self) -> Vec<ConfigMessage> {
        let mut messages = Vec::new();

        // Check: if agents are declared, at least one should have a provider
        if let Some(agents) = &self.agents {
            for (name, agent) in agents {
                if agent.provider.is_none() && agent.model.is_none() {
                    messages.push(ConfigMessage::Warning(format!(
                        "agent '{}' has no provider or model specified",
                        name
                    )));
                }
            }
        }

        // Check: if secrets.required is set, validate they look like env var names
        if let Some(secrets) = &self.secrets {
            if let Some(required) = &secrets.required {
                for key in required {
                    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        messages.push(ConfigMessage::Error(format!(
                            "invalid secret name '{}': must be alphanumeric with underscores",
                            key
                        )));
                    }
                }
            }
        }

        // Check: explicit packages must be passed to the manager as a name,
        // never as an option
        for (tool, spec) in self.explicit_packages() {
            let version = spec.version.as_deref().unwrap_or("latest");
            for (field, value) in [("package", spec.package.as_str()), ("version", version)] {
                if value.trim().is_empty() || value.starts_with('-') {
                    messages.push(ConfigMessage::Error(format!(
                        "tool '{tool}': '{value}' is not a valid {field}"
                    )));
                }
            }
        }

        // Check: MCP servers must describe exactly one way to reach them
        if let Some(mcps) = &self.mcp {
            for (name, mcp) in mcps {
                match mcp.endpoint() {
                    Err(e) => messages.push(ConfigMessage::Error(format!("mcp '{name}': {e}"))),
                    Ok(McpEndpoint::Stdio { .. }) if mcp.url.is_some() => {
                        messages.push(ConfigMessage::Warning(format!(
                            "mcp '{name}': 'url' is ignored for transport 'stdio'"
                        )));
                    }
                    Ok(endpoint @ (McpEndpoint::Http { .. } | McpEndpoint::Sse { .. })) => {
                        if mcp.command.is_some() {
                            messages.push(ConfigMessage::Warning(format!(
                                "mcp '{name}': 'command' is ignored for transport '{}'",
                                endpoint.transport()
                            )));
                        }
                        if matches!(endpoint, McpEndpoint::Sse { .. }) {
                            messages.push(ConfigMessage::Warning(format!(
                                "mcp '{name}': the 'sse' transport is deprecated -- \
                                 use 'http' if the server supports it"
                            )));
                        }
                    }
                    Ok(McpEndpoint::Stdio { .. }) => {}
                }
            }
        }

        // Check: mcp-bridge preset and backends must be known values
        if let Some(bridge) = &self.mcp_bridge {
            if let Some(preset) = &bridge.preset {
                let known_presets = ["minimal", "agent", "research", "full"];
                if !known_presets.contains(&preset.as_str()) {
                    messages.push(ConfigMessage::Warning(format!(
                        "mcp-bridge: unknown preset '{}' -- known presets: {}",
                        preset,
                        known_presets.join(", ")
                    )));
                }
            }
            for b in bridge
                .backends
                .iter()
                .flatten()
                .chain(&bridge.default_backend)
            {
                if !KNOWN_BRIDGE_BACKENDS.contains(&b.as_str()) {
                    messages.push(ConfigMessage::Warning(format!(
                        "mcp-bridge: unknown backend '{}' -- known backends: {}",
                        b,
                        KNOWN_BRIDGE_BACKENDS.join(", ")
                    )));
                }
            }
            if let Some(approve) = bridge.auto_approve {
                let advice = match bridge.access {
                    Some(access) => format!("ignored because access = \"{}\"", access.as_str()),
                    None => format!(
                        "use access = \"{}\" instead of auto-approve = {approve}",
                        bridge.access_level().unwrap_or_default().as_str()
                    ),
                };
                messages.push(ConfigMessage::Warning(format!(
                    "mcp-bridge: 'auto-approve' is deprecated -- {advice}"
                )));
            }
            if bridge.timeout_secs == Some(0) {
                messages.push(ConfigMessage::Error(
                    "mcp-bridge: 'timeout-secs' must be at least 1".to_string(),
                ));
            }
        }

        // Check: if secrets.provider is set, warn on unknown providers
        if let Some(secrets) = &self.secrets {
            if let Some(provider) = &secrets.provider {
                let known = ["env", "1password", "bitwarden", "keychain"];
                if !known.contains(&provider.as_str()) {
                    messages.push(ConfigMessage::Warning(format!(
                        "secrets: unknown provider '{}' -- known providers: {}",
                        provider,
                        known.join(", ")
                    )));
                }
            }
        }

        // Check: agent provider whitelist (warning, not error)
        if let Some(agents) = &self.agents {
            for (name, agent) in agents {
                if let Some(provider) = &agent.provider {
                    let known = ["anthropic", "openai", "google"];
                    if !known.contains(&provider.as_str()) {
                        messages.push(ConfigMessage::Warning(format!(
                            "agent '{}': unknown provider '{}' -- known providers: {}",
                            name,
                            provider,
                            known.join(", ")
                        )));
                    }
                }
            }
        }

        messages
    }

    /// Every explicitly specified package, with the tool it was declared for.
    fn explicit_packages(&self) -> Vec<(&str, &PackageSpec)> {
        let mut specs = Vec::new();
        if let Some(cli) = self.tools.as_ref().and_then(|t| t.cli.as_ref()) {
            for (name, tool) in cli {
                if let CliTool::Package(spec) = tool {
                    specs.push((name.as_str(), spec));
                }
            }
        }
        if let Some(platform) = &self.platform {
            let overrides = [&platform.macos, &platform.wsl2, &platform.linux];
            for extra in overrides
                .into_iter()
                .flatten()
                .filter_map(|o| o.extra_tools.as_ref())
                .flatten()
            {
                if let ExtraTool::Package(spec) = extra {
                    specs.push((spec.package.as_str(), spec));
                }
            }
        }
        specs
    }

    /// Names referenced as `${NAME}` that must resolve for the config to work.
    ///
    /// Scans agent API keys and the `env`, `url` and `headers` of enabled MCP
    /// servers. References with a fallback (`${NAME:-default}`) are not
    /// included. The result is sorted and deduplicated.
    pub fn find_secret_refs(&self) -> Vec<String> {
        self.collect_refs()
            .into_iter()
            .filter(|(_, optional)| !optional)
            .map(|(name, _)| name)
            .collect()
    }

    /// Names every secret the project declares: `secrets.required` plus the
    /// references found by [`Self::find_secret_refs`], sorted.
    pub fn declared_secrets(&self) -> Vec<String> {
        let mut names: BTreeSet<String> = self.find_secret_refs().into_iter().collect();
        if let Some(required) = self.secrets.as_ref().and_then(|s| s.required.as_ref()) {
            names.extend(required.iter().cloned());
        }
        names.into_iter().collect()
    }

    /// Names that are only ever referenced with a fallback value.
    pub fn optional_secrets(&self) -> Vec<String> {
        let declared = self.declared_secrets();
        self.collect_refs()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| !declared.contains(name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// All references as `(name, has_fallback)` pairs.
    fn collect_refs(&self) -> BTreeSet<(String, bool)> {
        let api_keys = self
            .agents
            .iter()
            .flat_map(|agents| agents.values())
            .filter_map(|agent| agent.api_key.as_deref());

        let mcp_values = self
            .mcp
            .iter()
            .flat_map(|mcps| mcps.values())
            .filter(|mcp| mcp.is_enabled())
            .flat_map(|mcp| {
                let env = mcp.env.iter().flat_map(|m| m.values());
                let headers = mcp.headers.iter().flat_map(|m| m.values());
                env.chain(headers)
                    .chain(&mcp.url)
                    .chain(&mcp.command)
                    .chain(mcp.args.iter().flatten())
                    .map(String::as_str)
            });

        api_keys
            .chain(mcp_values)
            .flat_map(refs::find)
            .map(|r| (r.name, r.default.is_some()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_minimal_config() {
        let toml_str = r#"
[project]
name = "test"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.project.unwrap().name.unwrap(), "test");
    }

    #[test]
    fn test_parse_full_config() {
        let toml_str = r#"
[project]
name = "my-project"
description = "Test project"

[tools]
node = "22"
python = "3.12"

[tools.cli]
ripgrep = "latest"

[agents.claude]
provider = "anthropic"
model = "claude-sonnet-5"

[mcp.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem"]

[secrets]
provider = "env"
required = ["ANTHROPIC_API_KEY"]

[platform.macos]
extra_tools = ["coreutils"]
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        assert!(config.project.is_some());
        assert!(config.tools.is_some());
        let tools = config.tools.unwrap();
        assert_eq!(tools.runtimes.get("node").unwrap(), "22");
        assert_eq!(tools.runtimes.get("python").unwrap(), "3.12");
        assert_eq!(tools.cli.unwrap()["ripgrep"].version(), "latest");
        assert!(config.agents.unwrap().contains_key("claude"));
        assert!(config.mcp.unwrap().contains_key("filesystem"));
    }

    #[test]
    fn test_parse_empty_config() {
        let config: GreatConfig = toml::from_str("").unwrap();
        assert!(config.project.is_none());
        assert!(config.tools.is_none());
    }

    #[test]
    fn test_find_secret_refs() {
        let toml_str = r#"
[mcp.postgres]
command = "npx"
env = { DATABASE_URL = "${POSTGRES_URL}", API_KEY = "${MY_API_KEY}" }

[mcp.other]
command = "test"
env = { PLAIN = "no-secrets-here" }
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert_eq!(refs, vec!["MY_API_KEY", "POSTGRES_URL"]);
    }

    #[test]
    fn test_validate_warns_on_empty_agent() {
        let toml_str = r#"
[agents.empty]
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        assert!(!messages.is_empty());
    }

    #[test]
    fn test_validate_invalid_secret_name() {
        let toml_str = r#"
[secrets]
provider = "env"
required = ["VALID_KEY", "invalid-key-with-dashes"]
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_error = messages
            .iter()
            .any(|m| matches!(m, ConfigMessage::Error(_)));
        assert!(has_error, "expected an error for invalid secret name");
    }

    #[test]
    fn test_validate_valid_config_no_messages() {
        let toml_str = r#"
[project]
name = "valid"

[agents.claude]
provider = "anthropic"
model = "claude-sonnet-5"

[secrets]
provider = "env"
required = ["ANTHROPIC_API_KEY"]
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        assert!(
            messages.is_empty(),
            "expected no warnings or errors for valid config"
        );
    }

    #[test]
    fn test_roundtrip_serialize() {
        let toml_str = r#"
[project]
name = "test"

[tools]
node = "22"

[agents.claude]
provider = "anthropic"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let serialized = toml::to_string(&config).unwrap();
        let config2: GreatConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(
            config.project.as_ref().unwrap().name,
            config2.project.as_ref().unwrap().name
        );
    }

    #[test]
    fn test_tools_cli_only() {
        let toml_str = r#"
[tools.cli]
ripgrep = "latest"
fd-find = "latest"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let tools = config.tools.unwrap();
        assert!(tools.runtimes.is_empty());
        let cli = tools.cli.unwrap();
        assert_eq!(cli["ripgrep"].version(), "latest");
        assert_eq!(cli["fd-find"].version(), "latest");
    }

    #[test]
    fn test_mcp_with_transport() {
        let toml_str = r#"
[mcp.remote]
command = "great-mcp"
transport = "http"
url = "http://localhost:8080"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let mcps = config.mcp.unwrap();
        let remote = mcps.get("remote").unwrap();
        assert_eq!(remote.transport.as_deref(), Some("http"));
        assert_eq!(remote.url.as_deref(), Some("http://localhost:8080"));
    }

    #[test]
    fn test_platform_overrides() {
        let toml_str = r#"
[platform.macos]
extra_tools = ["coreutils", "gnu-sed"]

[platform.wsl2]
extra_tools = ["wslu"]

[platform.linux]
extra_tools = ["build-essential"]
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let platform = config.platform.unwrap();
        assert_eq!(
            platform.macos.unwrap().extra_tools.unwrap(),
            ["coreutils", "gnu-sed"].map(|n| ExtraTool::Name(n.into()))
        );
        assert_eq!(
            platform.wsl2.unwrap().extra_tools.unwrap(),
            [ExtraTool::Name("wslu".into())]
        );
        assert_eq!(
            platform.linux.unwrap().extra_tools.unwrap(),
            [ExtraTool::Name("build-essential".into())]
        );
    }

    #[test]
    fn test_find_secret_refs_no_mcps() {
        let config = GreatConfig::default();
        let refs = config.find_secret_refs();
        assert!(refs.is_empty());
    }

    #[test]
    fn test_find_secret_refs_deduplicates() {
        let toml_str = r#"
[mcp.a]
command = "cmd"
env = { X = "${SHARED}", Y = "${SHARED}" }

[mcp.b]
command = "cmd"
env = { Z = "${SHARED}" }
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert_eq!(refs, vec!["SHARED"]);
    }

    // --- New tests for enriched schema ---

    #[test]
    fn test_agent_api_key_parse() {
        let toml_str = r#"
[agents.claude]
provider = "anthropic"
model = "claude-sonnet-5"
api_key = "${ANTHROPIC_API_KEY}"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let agent = config.agents.unwrap().remove("claude").unwrap();
        assert_eq!(agent.api_key.as_deref(), Some("${ANTHROPIC_API_KEY}"));
    }

    #[test]
    fn test_agent_enabled_field() {
        let toml_str = r#"
[agents.claude]
provider = "anthropic"
enabled = true

[agents.codex]
provider = "openai"
enabled = false
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let agents = config.agents.unwrap();
        assert_eq!(agents["claude"].enabled, Some(true));
        assert_eq!(agents["codex"].enabled, Some(false));
    }

    #[test]
    fn test_agent_enabled_absent_is_none() {
        let toml_str = r#"
[agents.claude]
provider = "anthropic"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let agents = config.agents.unwrap();
        assert_eq!(agents["claude"].enabled, None);
    }

    #[test]
    fn test_mcp_enabled_field() {
        let toml_str = r#"
[mcp.filesystem]
command = "npx"
enabled = false
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let mcps = config.mcp.unwrap();
        assert_eq!(mcps["filesystem"].enabled, Some(false));
    }

    #[test]
    fn test_project_version_field() {
        let toml_str = r#"
[project]
name = "my-project"
version = "2.1.0"
description = "A test project"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let project = config.project.unwrap();
        assert_eq!(project.version.as_deref(), Some("2.1.0"));
    }

    #[test]
    fn test_find_secret_refs_from_agent_api_key() {
        let toml_str = r#"
[agents.claude]
provider = "anthropic"
api_key = "${ANTHROPIC_API_KEY}"

[agents.codex]
provider = "openai"
api_key = "${OPENAI_API_KEY}"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert_eq!(refs, vec!["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);
    }

    #[test]
    fn test_find_secret_refs_combined_agents_and_mcp() {
        let toml_str = r#"
[agents.claude]
api_key = "${ANTHROPIC_API_KEY}"

[mcp.db]
command = "npx"
env = { URL = "${POSTGRES_URL}", KEY = "${ANTHROPIC_API_KEY}" }
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert_eq!(refs, vec!["ANTHROPIC_API_KEY", "POSTGRES_URL"]);
    }

    #[test]
    fn test_find_secret_refs_literal_api_key_no_match() {
        let toml_str = r#"
[agents.claude]
provider = "anthropic"
api_key = "sk-ant-literal-key-not-a-reference"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert!(refs.is_empty());
    }

    #[test]
    fn test_validate_mcp_empty_command() {
        let toml_str = r#"
[mcp.broken]
command = ""
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_error = messages.iter().any(|m| match m {
            ConfigMessage::Error(e) => e.contains("command") && e.contains("broken"),
            _ => false,
        });
        assert!(
            has_error,
            "expected error for empty command: {:?}",
            messages
        );
    }

    #[test]
    fn test_validate_mcp_unknown_transport() {
        let toml_str = r#"
[mcp.weird]
command = "test"
transport = "grpc"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_error = messages.iter().any(|m| match m {
            ConfigMessage::Error(e) => e.contains("grpc"),
            _ => false,
        });
        assert!(
            has_error,
            "expected error for unknown transport: {:?}",
            messages
        );
    }

    #[test]
    fn test_validate_mcp_http_requires_url() {
        let toml_str = r#"
[mcp.remote]
command = "test"
transport = "http"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_error = messages.iter().any(|m| match m {
            ConfigMessage::Error(e) => e.contains("http") && e.contains("url"),
            _ => false,
        });
        assert!(
            has_error,
            "expected error for http without url: {:?}",
            messages
        );
    }

    #[test]
    fn test_validate_unknown_secrets_provider() {
        let toml_str = r#"
[secrets]
provider = "hashicorp-vault"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_warning = messages.iter().any(|m| match m {
            ConfigMessage::Warning(w) => w.contains("hashicorp-vault"),
            _ => false,
        });
        assert!(
            has_warning,
            "expected warning for unknown secrets provider: {:?}",
            messages
        );
    }

    #[test]
    fn test_validate_unknown_agent_provider() {
        let toml_str = r#"
[agents.custom]
provider = "azure-openai"
model = "gpt-4"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        let has_warning = messages.iter().any(|m| match m {
            ConfigMessage::Warning(w) => w.contains("azure-openai"),
            _ => false,
        });
        assert!(
            has_warning,
            "expected warning for unknown agent provider: {:?}",
            messages
        );
    }

    #[test]
    fn test_validate_known_providers_no_warnings() {
        let toml_str = r#"
[agents.a]
provider = "anthropic"

[agents.b]
provider = "openai"

[agents.c]
provider = "google"

[secrets]
provider = "env"
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let messages = config.validate();
        assert!(
            messages.is_empty(),
            "known providers should produce no warnings: {:?}",
            messages
        );
    }

    #[test]
    fn test_roundtrip_with_new_fields() {
        let toml_str = r#"
[project]
name = "roundtrip"
version = "1.0.0"

[agents.claude]
provider = "anthropic"
model = "claude-sonnet-5"
api_key = "${ANTHROPIC_API_KEY}"
enabled = true

[mcp.fs]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem"]
enabled = false
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let serialized = toml::to_string(&config).unwrap();
        let config2: GreatConfig = toml::from_str(&serialized).unwrap();

        let project2 = config2.project.unwrap();
        assert_eq!(project2.version.as_deref(), Some("1.0.0"));

        let agents2 = config2.agents.unwrap();
        assert_eq!(
            agents2["claude"].api_key.as_deref(),
            Some("${ANTHROPIC_API_KEY}")
        );
        assert_eq!(agents2["claude"].enabled, Some(true));

        let mcps2 = config2.mcp.unwrap();
        assert_eq!(mcps2["fs"].enabled, Some(false));
    }

    #[test]
    fn test_agent_default() {
        let agent = AgentConfig::default();
        assert!(agent.provider.is_none());
        assert!(agent.model.is_none());
        assert!(agent.api_key.is_none());
        assert!(agent.enabled.is_none());
    }

    #[test]
    fn test_project_default() {
        let project = ProjectConfig::default();
        assert!(project.name.is_none());
        assert!(project.version.is_none());
        assert!(project.description.is_none());
    }

    #[test]
    fn test_secrets_default() {
        let secrets = SecretsConfig::default();
        assert!(secrets.provider.is_none());
        assert!(secrets.required.is_none());
    }

    #[test]
    fn test_find_secret_refs_multiple_in_one_value() {
        let toml_str = r#"
[mcp.combo]
command = "test"
env = { CONN = "postgres://${DB_USER}:${DB_PASS}@localhost" }
"#;
        let config: GreatConfig = toml::from_str(toml_str).unwrap();
        let refs = config.find_secret_refs();
        assert_eq!(refs, vec!["DB_PASS", "DB_USER"]);
    }

    fn server(toml_str: &str) -> McpConfig {
        toml::from_str(toml_str).unwrap()
    }

    #[test]
    fn test_mcp_transport_is_inferred() {
        assert_eq!(
            server("url = \"https://x\"").endpoint(),
            Ok(McpEndpoint::Http { url: "https://x" })
        );
        assert_eq!(
            server("command = \"srv\"").endpoint(),
            Ok(McpEndpoint::Stdio { command: "srv" })
        );
        assert!(server("command = \"srv\"\nurl = \"https://x\"")
            .endpoint()
            .unwrap_err()
            .contains("both"));
        assert!(server("").endpoint().is_err());
    }

    #[test]
    fn test_validate_sse_is_a_deprecated_transport() {
        let config: GreatConfig =
            toml::from_str("[mcp.old]\ntransport = \"sse\"\nurl = \"https://x/sse\"").unwrap();
        let messages = config.validate();
        assert!(
            matches!(&messages[..], [ConfigMessage::Warning(w)] if w.contains("deprecated")),
            "{messages:?}"
        );
    }

    #[test]
    fn test_validate_rejects_packages_that_look_like_options() {
        let config: GreatConfig = toml::from_str(
            "[tools.cli]\nx = { manager = \"npm\", package = \"--unsafe\" }\n\
             [platform.linux]\nextra_tools = [{ manager = \"apt\", package = \"y\", version = \"-q\" }]",
        )
        .unwrap();
        let errors = config
            .validate()
            .into_iter()
            .filter(|m| matches!(m, ConfigMessage::Error(_)))
            .count();
        assert_eq!(errors, 2);
    }

    #[test]
    fn test_secret_refs_cover_headers_and_skip_disabled_servers() {
        let config: GreatConfig = toml::from_str(
            r#"
[mcp.remote]
url = "https://${HOST:-example.com}/mcp"
headers = { Authorization = "Bearer ${TOKEN}" }

[mcp.off]
command = "x"
enabled = false
env = { K = "${UNUSED}" }

[secrets]
required = ["REQUIRED"]
"#,
        )
        .unwrap();
        assert_eq!(config.find_secret_refs(), ["TOKEN"]);
        assert_eq!(config.declared_secrets(), ["REQUIRED", "TOKEN"]);
        assert_eq!(config.optional_secrets(), ["HOST"]);
    }

    #[test]
    fn test_unknown_bridge_keys_are_errors() {
        for key in ["allowed_dirs = [\"x\"]", "acess = \"read-only\""] {
            let error = toml::from_str::<GreatConfig>(&format!("[mcp-bridge]\n{key}")).unwrap_err();
            assert!(error.to_string().contains("unknown field"), "{error}");
        }
    }

    #[test]
    fn test_unknown_sections_are_reported() {
        let check = |toml: &str| GreatConfig::check_sections(&toml.parse().unwrap());
        assert!(check("[project]\n[mcp.a]\ncommand = \"x\"\n[mcp-bridge]").is_empty());
        for typo in ["[mcp-brigde]", "[mcp_bridge]", "[mcps.a]"] {
            assert!(
                matches!(&check(typo)[..], [ConfigMessage::Error(e)] if e.contains("[mcp-bridge]")),
                "{typo}"
            );
        }
        assert!(
            matches!(&check("[hooks]")[..], [ConfigMessage::Warning(w)] if w.contains("[hooks]"))
        );
    }

    #[test]
    fn test_secret_refs_cover_command_and_args() {
        let config: GreatConfig = toml::from_str(
            "[mcp.a]\ncommand = \"${BIN_DIR}/srv\"\nargs = [\"--token\", \"${ARG_TOKEN}\"]",
        )
        .unwrap();
        assert_eq!(config.declared_secrets(), ["ARG_TOKEN", "BIN_DIR"]);
    }

    fn bridge_config(section: &str) -> GreatConfig {
        toml::from_str(&format!("[mcp-bridge]\n{section}\n")).unwrap()
    }

    #[test]
    fn test_bridge_access_level() {
        for (section, expected) in [
            ("", None),
            (
                "access = \"workspace-write\"",
                Some(AccessLevel::WorkspaceWrite),
            ),
            ("auto-approve = true", Some(AccessLevel::Full)),
            ("auto-approve = false", Some(AccessLevel::ReadOnly)),
            (
                "auto-approve = true\naccess = \"read-only\"",
                Some(AccessLevel::ReadOnly),
            ),
        ] {
            let bridge = bridge_config(section).mcp_bridge.unwrap();
            assert_eq!(bridge.access_level(), expected, "{section}");
        }
        assert_eq!(AccessLevel::default(), AccessLevel::ReadOnly);
        let unknown = "[mcp-bridge]\naccess = \"everything\"";
        assert!(toml::from_str::<GreatConfig>(unknown).is_err());
    }

    #[test]
    fn test_validate_bridge_section() {
        for (section, expected) in [
            ("auto-approve = true", "use access = \"full\""),
            ("auto-approve = false", "use access = \"read-only\""),
            (
                "auto-approve = true\naccess = \"read-only\"",
                "ignored because access",
            ),
            ("default-backend = \"gpt\"", "unknown backend 'gpt'"),
            ("timeout-secs = 0", "at least 1"),
        ] {
            let messages = bridge_config(section).validate();
            assert_eq!(messages.len(), 1, "{section}");
            let (ConfigMessage::Warning(text) | ConfigMessage::Error(text)) = &messages[0];
            assert!(text.contains(expected), "{text}");
        }
        assert!(bridge_config("access = \"full\"").validate().is_empty());
    }
}
