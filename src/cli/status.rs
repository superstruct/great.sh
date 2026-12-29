use anyhow::Result;
use clap::Args as ClapArgs;
use serde::Serialize;

use std::path::Path;

use crate::cli::mcp::{command_available, project_dir};
use crate::cli::{output, util};
use crate::config::{self, schema::McpEndpoint};
use crate::platform::{self, command_exists, tools};
use crate::vault::Resolver;

// ---------------------------------------------------------------------------
// JSON serialization structs
// ---------------------------------------------------------------------------

/// Top-level JSON output for `great status --json`.
#[derive(Serialize)]
struct StatusReport {
    platform: String,
    arch: String,
    shell: String,
    is_root: bool,
    config_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ToolStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mcp: Option<Vec<McpStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents: Option<Vec<AgentStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secrets: Option<Vec<SecretStatus>>,
    has_issues: bool,
    issues: Vec<String>,
}

#[derive(Serialize)]
struct ToolStatus {
    name: String,
    declared_version: String,
    installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_version: Option<String>,
}

#[derive(Serialize)]
struct McpStatus {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    command_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    transport: Option<String>,
}

#[derive(Serialize)]
struct AgentStatus {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Serialize)]
struct SecretStatus {
    name: String,
    is_set: bool,
    /// Why the provider could not say, if it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// CLI args
// ---------------------------------------------------------------------------

/// Arguments for the `great status` subcommand.
#[derive(ClapArgs)]
pub struct Args {
    /// Show detailed status information
    #[arg(long, short)]
    pub verbose: bool,

    /// Output status as JSON
    #[arg(long)]
    pub json: bool,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Run the `great status` command.
///
/// Detects the current platform, attempts to load `great.toml`, and prints a
/// color-coded report covering declared tools, MCP servers, agents, and
/// required secrets. When no config file is found the command still succeeds,
/// showing platform-only information with a helpful hint.
pub fn run(args: Args) -> Result<()> {
    let info = platform::detect_platform_info();

    // -- Discover and load config (shared by both output modes) ---------
    let (config_path_str, config) = match config::discover_config() {
        Ok(path) => {
            let path_str = path.to_str().ok_or_else(|| {
                anyhow::anyhow!(
                    "config path contains non-UTF-8 characters: {}",
                    path.display()
                )
            })?;
            let path_owned = path_str.to_string();
            match config::load(Some(&path_owned)) {
                Ok(cfg) => (Some(path_owned), Some(cfg)),
                Err(e) => {
                    if !args.json {
                        output::error(&format!("Failed to parse config: {}", e));
                    }
                    (Some(path_owned), None)
                }
            }
        }
        Err(_) => (None, None),
    };

    // -- JSON mode: serialize and exit (always exit 0) ------------------
    if args.json {
        return run_json(&info, config_path_str.as_deref(), config.as_ref());
    }

    // -- Human-readable mode --------------------------------------------
    let mut has_issues = false;
    output::header("great status");
    println!();

    // Platform section
    output::info(&format!("Platform: {}", info.platform.display_detailed()));
    if args.verbose {
        let caps = &info.capabilities;
        let mut cap_list = Vec::new();
        if caps.has_homebrew {
            cap_list.push("homebrew");
        }
        if caps.has_apt {
            cap_list.push("apt");
        }
        if caps.has_dnf {
            cap_list.push("dnf");
        }
        if caps.has_snap {
            cap_list.push("snap");
        }
        if caps.has_systemd {
            cap_list.push("systemd");
        }
        if caps.has_docker {
            cap_list.push("docker");
        }
        if !cap_list.is_empty() {
            output::info(&format!("Capabilities: {}", cap_list.join(", ")));
        }
        output::info(&format!("Shell: {}", info.shell));
        output::info(&format!("Root: {}", info.is_root));
    }

    // Config section
    if let Some(ref path) = config_path_str {
        output::info(&format!("Config: {}", path));
    } else {
        output::warning("No great.toml found. Run `great init` to create one.");
    }

    if let Some(cfg) = &config {
        // Tools section
        if let Some(tools) = &cfg.tools {
            println!();
            output::header("Tools");

            for (name, version) in &tools.runtimes {
                if name == "cli" {
                    continue;
                }
                let installed = command_exists(name);
                let actual_version = if installed {
                    util::get_command_version(name)
                } else {
                    None
                };
                print_tool_status(
                    name,
                    version,
                    installed,
                    actual_version.as_deref(),
                    args.verbose,
                );
                if !installed {
                    has_issues = true;
                }
            }

            if let Some(cli_tools) = &tools.cli {
                for (name, tool) in cli_tools {
                    let binary = tools::binary_name(name, tool);
                    let version = tool.version();
                    let installed = command_exists(binary);
                    let actual_version = if installed {
                        util::get_command_version(binary)
                    } else {
                        None
                    };
                    print_tool_status(
                        name,
                        version,
                        installed,
                        actual_version.as_deref(),
                        args.verbose,
                    );
                    if !installed {
                        has_issues = true;
                    }
                }
            }
        }

        // Agents section
        if let Some(agents) = &cfg.agents {
            println!();
            output::header("Agents");
            for (name, agent) in agents {
                let provider = agent.provider.as_deref().unwrap_or("unknown");
                let model = agent.model.as_deref().unwrap_or("default");
                output::info(&format!("  {} ({}/{})", name, provider, model));
            }
        }

        // MCP Servers section
        if let Some(mcps) = &cfg.mcp {
            println!();
            output::header("MCP Servers");
            let dir = project_dir(Path::new(config_path_str.as_deref().unwrap_or_default()));
            for (name, mcp) in mcps {
                let endpoint = match mcp.endpoint() {
                    Ok(endpoint) => endpoint,
                    Err(e) => {
                        output::error(&format!("  {} ({})", name, e));
                        has_issues = true;
                        continue;
                    }
                };
                if !mcp.is_enabled() {
                    output::info(&format!("  {} (disabled)", name));
                    continue;
                }
                if let McpEndpoint::Stdio { command } = endpoint {
                    if !command_available(command, &dir) {
                        output::error(&format!("  {} ({} -- not found)", name, command));
                        has_issues = true;
                        continue;
                    }
                }
                if args.verbose {
                    let mut words = vec![endpoint.describe()];
                    if let McpEndpoint::Stdio { .. } = endpoint {
                        words.extend(mcp.args.iter().flatten().map(String::as_str));
                    }
                    output::success(&format!(
                        "  {} ({} [{}])",
                        name,
                        words.join(" "),
                        endpoint.transport()
                    ));
                } else {
                    output::success(&format!("  {} ({})", name, endpoint.describe()));
                }
            }
        }

        // Secrets section
        if let Some(secrets) = &cfg.secrets {
            if let Some(required) = &secrets.required {
                println!();
                output::header("Secrets");
                let mut resolver = Resolver::for_config(Some(cfg))?;
                for key in required {
                    match resolver.get(key) {
                        Ok(Some(_)) => output::success(&format!("  {} -- set", key)),
                        Ok(None) => {
                            output::error(&format!("  {} -- missing", key));
                            has_issues = true;
                        }
                        Err(e) => {
                            output::error(&format!("  {} -- unknown ({})", key, e));
                            has_issues = true;
                        }
                    }
                }
            }
        }
    }

    println!();

    if has_issues {
        output::info("Run `great doctor` for exit-code health checks in CI.");
    }

    // Exit 0 regardless of issues found. The status command is informational:
    // missing tools/secrets are reported via colored output above, not via
    // exit code. This matches `great status --json` (which uses has_issues)
    // and the convention of git-status(1).

    Ok(())
}

// ---------------------------------------------------------------------------
// JSON output
// ---------------------------------------------------------------------------

/// Serialize full status report as JSON to stdout.
///
/// Both human and JSON modes always exit 0. Issues are signalled via the
/// `has_issues` field and `issues` array in the JSON payload.
fn run_json(
    info: &platform::PlatformInfo,
    config_path: Option<&str>,
    config: Option<&config::GreatConfig>,
) -> Result<()> {
    let mut issues: Vec<String> = Vec::new();

    if config.is_none() {
        issues.push("no great.toml found — run `great init` to create one".to_string());
    }

    // Build tools list using explicit if-let for consistency and to allow
    // mutable access to `issues` inside the loop body.
    let tools = if let Some(cfg) = config {
        if let Some(t) = cfg.tools.as_ref() {
            let mut result = Vec::new();
            for (name, version) in &t.runtimes {
                if name == "cli" {
                    continue;
                }
                let installed = command_exists(name);
                let actual_version = if installed {
                    util::get_command_version(name)
                } else {
                    issues.push(format!("tool '{}' is not installed", name));
                    None
                };
                result.push(ToolStatus {
                    name: name.clone(),
                    declared_version: version.clone(),
                    installed,
                    actual_version,
                });
            }
            if let Some(cli_tools) = &t.cli {
                for (name, tool) in cli_tools {
                    let binary = tools::binary_name(name, tool);
                    let version = tool.version();
                    let installed = command_exists(binary);
                    let actual_version = if installed {
                        util::get_command_version(binary)
                    } else {
                        issues.push(format!("tool '{}' is not installed", name));
                        None
                    };
                    result.push(ToolStatus {
                        name: name.clone(),
                        declared_version: version.to_string(),
                        installed,
                        actual_version,
                    });
                }
            }
            Some(result)
        } else {
            None
        }
    } else {
        None
    };

    let mcp = if let Some(cfg) = config {
        if let Some(mcps) = cfg.mcp.as_ref() {
            let mut result = Vec::new();
            let dir = project_dir(Path::new(config_path.unwrap_or_default()));
            for (name, m) in mcps {
                let endpoint = m.endpoint().ok();
                let available = match endpoint {
                    Some(McpEndpoint::Stdio { command }) => command_available(command, &dir),
                    Some(McpEndpoint::Http { .. } | McpEndpoint::Sse { .. }) => true,
                    None => false,
                };
                if !available && m.is_enabled() {
                    issues.push(format!(
                        "MCP server '{}' command '{}' not found",
                        name,
                        m.command.as_deref().unwrap_or_default()
                    ));
                }
                result.push(McpStatus {
                    name: name.clone(),
                    command: m.command.clone(),
                    url: m.url.clone(),
                    enabled: m.is_enabled(),
                    args: m.args.clone(),
                    command_available: available,
                    transport: endpoint.map(|e| e.transport().to_string()),
                });
            }
            Some(result)
        } else {
            None
        }
    } else {
        None
    };

    let agents = config.and_then(|cfg| {
        cfg.agents.as_ref().map(|a| {
            a.iter()
                .map(|(name, agent)| AgentStatus {
                    name: name.clone(),
                    provider: agent.provider.clone(),
                    model: agent.model.clone(),
                })
                .collect()
        })
    });

    let secrets = if let Some(cfg) = config {
        if let Some(s) = cfg.secrets.as_ref() {
            if let Some(required) = s.required.as_ref() {
                let mut resolver = Resolver::for_config(Some(cfg))?;
                let mut result = Vec::new();
                for key in required {
                    let (is_set, error) = match resolver.get(key) {
                        Ok(found) => (found.is_some(), None),
                        Err(e) => (false, Some(e.to_string())),
                    };
                    if let Some(error) = &error {
                        issues.push(format!("required secret '{key}' is unknown: {error}"));
                    } else if !is_set {
                        issues.push(format!("required secret '{}' is missing", key));
                    }
                    result.push(SecretStatus {
                        name: key.clone(),
                        is_set,
                        error,
                    });
                }
                Some(result)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let report = StatusReport {
        platform: info.platform.to_string(),
        arch: info.platform.arch().to_string(),
        shell: info.shell.clone(),
        is_root: info.is_root,
        config_path: config_path.map(|s| s.to_string()),
        has_issues: !issues.is_empty(),
        issues,
        tools,
        mcp,
        agents,
        secrets,
    };

    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Print a single tool's status line with color coding.
fn print_tool_status(
    name: &str,
    declared_version: &str,
    installed: bool,
    actual_version: Option<&str>,
    verbose: bool,
) {
    if installed {
        let ver_info = match (actual_version, verbose) {
            (Some(full), true) => full,
            (Some(full), false) => full.split_whitespace().last().unwrap_or(full),
            (None, _) => "installed",
        };
        output::success(&format!("  {} {} ({})", name, declared_version, ver_info));
    } else {
        output::error(&format!("  {} {} -- not installed", name, declared_version));
    }
}
