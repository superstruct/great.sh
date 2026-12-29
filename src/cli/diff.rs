use std::collections::BTreeSet;

use anyhow::Result;
use clap::Args as ClapArgs;
use colored::Colorize;

use crate::cli::mcp::{command_available, project_dir};
use crate::cli::output;
use crate::cli::util;
use crate::config::{self, schema::McpEndpoint};
use crate::mcp::{self, mcp_json_path, Change, McpJson};
use crate::platform::{command_exists, tools};
use crate::vault::Resolver;

/// Arguments for the `great diff` subcommand.
///
/// Compares declared configuration in `great.toml` against the actual system
/// state, showing what tools, MCP servers, and secrets need to be installed,
/// configured, or set.
#[derive(ClapArgs)]
pub struct Args {
    /// Path to configuration file to diff against
    #[arg(long)]
    pub config: Option<String>,
}

/// Run the `great diff` subcommand.
///
/// Loads the project's `great.toml` (or the file given by `--config`) and
/// compares each declared item against what is actually present on the system.
/// Differences are printed using colored markers:
///
/// - `+` (green) — needs to be added / installed
/// - `~` (yellow) — partially configured, needs attention
/// - `-` (red) — blocked, requires manual resolution (e.g., missing secret)
pub fn run(args: Args) -> Result<()> {
    // Load config
    let config_path = match &args.config {
        Some(p) => std::path::PathBuf::from(p),
        None => match config::discover_config() {
            Ok(p) => p,
            Err(_) => {
                output::error("No great.toml found. Run `great init` to create one.");
                std::process::exit(1);
            }
        },
    };

    let config_path_str = config_path.to_str().unwrap_or_default();
    let cfg = config::load(Some(config_path_str))?;

    output::header_stdout("great diff");
    output::info_stdout(&format!(
        "Comparing {} against system state",
        config_path.display()
    ));
    println!();

    let mut has_diff = false;
    let mut install_count: usize = 0;
    let mut configure_count: usize = 0;

    // Tools diff
    if let Some(tools) = &cfg.tools {
        let mut tool_diffs = Vec::new();

        // Runtime tools
        for (name, declared_version) in &tools.runtimes {
            if name == "cli" {
                continue;
            }
            let installed = command_exists(name);
            if !installed {
                install_count += 1;
                tool_diffs.push(format!(
                    "  {} {} {}",
                    "+".green(),
                    name.bold(),
                    format!("(need {})", declared_version).dimmed()
                ));
            } else if declared_version != "latest" && declared_version != "stable" {
                if let Some(actual) = util::get_command_version(name) {
                    if !actual.contains(declared_version.as_str()) {
                        configure_count += 1;
                        tool_diffs.push(format!(
                            "  {} {} {}",
                            "~".yellow(),
                            name.bold(),
                            format!("(want {}, have {})", declared_version, actual).dimmed()
                        ));
                    }
                }
            }
        }

        // CLI tools
        if let Some(cli_tools) = &tools.cli {
            for (name, tool) in cli_tools {
                let binary = tools::binary_name(name, tool);
                let declared_version = tool.version();
                let installed = command_exists(binary);
                if !installed {
                    install_count += 1;
                    tool_diffs.push(format!(
                        "  {} {} {}",
                        "+".green(),
                        name.bold(),
                        format!("(need {})", declared_version).dimmed()
                    ));
                } else if declared_version != "latest" && declared_version != "stable" {
                    if let Some(actual) = util::get_command_version(binary) {
                        if !actual.contains(declared_version) {
                            configure_count += 1;
                            tool_diffs.push(format!(
                                "  {} {} {}",
                                "~".yellow(),
                                name.bold(),
                                format!("(want {}, have {})", declared_version, actual).dimmed()
                            ));
                        }
                    }
                }
            }
        }

        if !tool_diffs.is_empty() {
            has_diff = true;
            output::header_stdout("Tools");
            for diff in &tool_diffs {
                println!("{}", diff);
            }
            println!();
        }
    }

    // MCP Servers diff
    let mcp_json = McpJson::load(&mcp_json_path(&config_path))?;
    let mut mcp_diffs = Vec::new();
    for (name, change) in mcp::changes(&cfg, &mcp_json)? {
        // A missing command has to be installed before anything else matters
        let missing_command = cfg
            .mcp
            .as_ref()
            .and_then(|servers| servers.get(&name))
            .filter(|server| server.is_enabled())
            .and_then(|server| match server.endpoint() {
                Ok(McpEndpoint::Stdio { command })
                    if !command_available(command, &project_dir(&config_path)) =>
                {
                    Some(command)
                }
                _ => None,
            });
        let (marker, note) = match (missing_command, change) {
            (Some(command), _) => {
                install_count += 1;
                ("+".green(), format!("({command} — not found)"))
            }
            (None, Change::None) => continue,
            (None, Change::Foreign) => (
                "~".yellow(),
                "(differs in .mcp.json, not managed by great)".to_string(),
            ),
            (None, change) => {
                configure_count += 1;
                let note = match change {
                    Change::Remove => "(disabled, still in .mcp.json)",
                    Change::Update(_) => "(changed, needs updating in .mcp.json)",
                    _ => "(needs .mcp.json config)",
                };
                ("~".yellow(), note.to_string())
            }
        };
        mcp_diffs.push(format!("  {} {} {}", marker, name.bold(), note.dimmed()));
    }
    if !mcp_diffs.is_empty() {
        has_diff = true;
        output::header_stdout("MCP Servers");
        for diff in &mcp_diffs {
            println!("{}", diff);
        }
        println!();
    }

    // Secrets diff: required ones and those referenced in the config
    let mut all_missing_secrets: BTreeSet<String> = BTreeSet::new();
    let mut secret_diffs: Vec<String> = Vec::new();
    let required: Vec<&String> = cfg
        .secrets
        .iter()
        .filter_map(|s| s.required.as_ref())
        .flatten()
        .collect();
    let mut resolver = Resolver::for_config(Some(&cfg))?;
    for key in cfg.declared_secrets() {
        let note = match resolver.get(&key) {
            Ok(Some(_)) => continue,
            Ok(None) => {
                let place = match resolver.provider_name() {
                    "env" => "environment".to_string(),
                    provider => format!("{provider} or environment"),
                };
                if required.contains(&&key) {
                    format!("(not set in {place})")
                } else {
                    format!("(referenced in config, not set in {place})")
                }
            }
            Err(e) => format!("({e})"),
        };
        secret_diffs.push(format!("  {} {} {}", "-".red(), key.bold(), note.dimmed()));
        all_missing_secrets.insert(key);
    }

    let secrets_count = all_missing_secrets.len();

    if !secret_diffs.is_empty() {
        has_diff = true;
        output::header_stdout("Secrets");
        for diff in &secret_diffs {
            println!("{}", diff);
        }
        println!();
    }

    if !has_diff {
        output::success_stdout("Environment matches configuration — nothing to do.");
    } else {
        let mut parts = Vec::new();
        if install_count > 0 {
            parts.push(format!("{} to install", install_count));
        }
        if configure_count > 0 {
            parts.push(format!("{} to configure", configure_count));
        }
        if secrets_count > 0 {
            parts.push(format!("{} secrets to resolve", secrets_count));
        }
        let summary = parts.join(", ");
        output::info_stdout(&format!("{} — run `great apply` to reconcile.", summary));
    }

    Ok(())
}
