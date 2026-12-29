use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, Subcommand};

use crate::cli::output;
use crate::config::file::write_atomic;
use crate::config::schema::{McpConfig, McpEndpoint};
use crate::config::{self, refs, GreatConfig};
use crate::mcp::known::{self, Launch};
use crate::mcp::probe::{self, Outcome, Target};
use crate::mcp::{mcp_json_path, McpJson};
use crate::platform::command_exists;
use crate::vault::Resolver;

/// Arguments for the `great mcp` command group.
#[derive(ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: McpCommand,
}

/// Subcommands for MCP server management.
#[derive(Subcommand)]
pub enum McpCommand {
    /// List all configured MCP servers
    List,
    /// Add an MCP server to configuration
    ///
    /// Well-known servers can be added by name alone. For any other server,
    /// give its command or URL.
    Add {
        /// Server name
        name: String,
        /// Command that starts a local (stdio) server
        #[arg(long, conflicts_with = "url")]
        command: Option<String>,
        /// Argument for the command. Repeatable.
        #[arg(long = "arg", requires = "command", allow_hyphen_values = true)]
        args: Vec<String>,
        /// URL of a remote (streamable HTTP) server
        #[arg(long)]
        url: Option<String>,
    },
    /// Test MCP servers by connecting to them
    Test {
        /// Server name (tests all if omitted)
        name: Option<String>,
        /// Seconds to allow for each server
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
        timeout: u64,
    },
}

/// Dispatch the `great mcp <subcommand>` invocation.
pub fn run(args: Args) -> Result<()> {
    match args.command {
        McpCommand::List => run_list(),
        McpCommand::Add {
            name,
            command,
            args,
            url,
        } => run_add(&name, command, args, url),
        McpCommand::Test { name, timeout } => {
            run_test(name.as_deref(), Duration::from_secs(timeout))
        }
    }
}

/// Whether a server's command can be found, looking for relative paths from
/// the project directory.
pub fn command_available(command: &str, project_dir: &Path) -> bool {
    if command.contains(std::path::MAIN_SEPARATOR) {
        project_dir.join(command).is_file()
    } else {
        command_exists(command)
    }
}

/// The directory holding a config file.
pub fn project_dir(config_path: &Path) -> PathBuf {
    match config_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// List all MCP servers declared in `great.toml` and/or present in `.mcp.json`.
fn run_list() -> Result<()> {
    output::header("MCP Servers");
    println!();

    let (config_path, declared) = match config::discover_config() {
        Ok(path) => {
            let servers = config::load(path.to_str())?.mcp.unwrap_or_default();
            (path, servers)
        }
        Err(_) => (PathBuf::from("great.toml"), BTreeMap::new()),
    };
    let mcp_json = McpJson::load(&mcp_json_path(&config_path))?;

    if declared.is_empty() && mcp_json.server_names().next().is_none() {
        output::warning("No MCP servers configured.");
        output::info("Add one with: great mcp add <name>");
        return Ok(());
    }

    // Show declared servers from great.toml
    if !declared.is_empty() {
        output::info("From great.toml:");
        for (name, server) in &declared {
            let endpoint = match server.endpoint() {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    output::error(&format!("  {} — {}", name, e));
                    continue;
                }
            };
            let label = format!("  {} ({})", name, endpoint.describe());
            if !server.is_enabled() {
                output::info(&format!("{label} — disabled"));
                continue;
            }
            let usable = match endpoint {
                McpEndpoint::Stdio { command } => {
                    command_available(command, &project_dir(&config_path))
                }
                McpEndpoint::Http { .. } | McpEndpoint::Sse { .. } => true,
            };
            match (usable, mcp_json.server(name).is_some()) {
                (true, true) => output::success(&format!("{label} — configured")),
                (true, false) => {
                    output::warning(&format!("{label} — not in .mcp.json, run `great apply`"))
                }
                (false, true) => {
                    output::error(&format!("{label} — in .mcp.json, command missing"));
                }
                (false, false) => output::error(&format!("{label} — command missing")),
            }
        }
    }

    // Show any servers in .mcp.json not in great.toml
    let mut extra = mcp_json
        .server_names()
        .filter(|name| !declared.contains_key(*name))
        .peekable();
    if extra.peek().is_some() {
        println!();
        output::info("In .mcp.json only (not in great.toml):");
        for name in extra {
            let entry = mcp_json.server(name);
            let target = ["command", "url"]
                .into_iter()
                .find_map(|key| entry?.get(key)?.as_str())
                .unwrap_or("unknown");
            output::info(&format!("  {} ({})", name, target));
        }
    }

    Ok(())
}

/// Work out the entry `great mcp add` should write.
fn new_server(
    name: &str,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
) -> Result<McpConfig> {
    if command.is_some() || url.is_some() {
        let server = McpConfig {
            command,
            args: (!args.is_empty()).then_some(args),
            transport: url.is_some().then(|| "http".to_string()),
            url,
            ..Default::default()
        };
        server
            .endpoint()
            .map_err(|e| anyhow::anyhow!("mcp '{name}': {e}"))?;
        return Ok(server);
    }

    match known::find(name).map(|k| &k.launch) {
        Some(Launch::Command { command, args }) => Ok(McpConfig {
            command: Some((*command).to_string()),
            args: Some(args.iter().map(|a| (*a).to_string()).collect()),
            ..Default::default()
        }),
        Some(Launch::Remote { url, authorization }) => Ok(McpConfig {
            transport: Some("http".to_string()),
            url: Some((*url).to_string()),
            headers: authorization
                .map(|value| BTreeMap::from([("Authorization".to_string(), value.to_string())])),
            ..Default::default()
        }),
        None => {
            let names: Vec<&str> = known::KNOWN_SERVERS.iter().map(|s| s.name).collect();
            bail!(
                "'{name}' is not a well-known server, so say how to reach it:\n  \
                 great mcp add {name} --command <command> --arg <argument>\n  \
                 great mcp add {name} --url <https://...>\n\
                 Well-known servers: {}",
                names.join(", ")
            )
        }
    }
}

/// Add an MCP server entry to `great.toml` using format-preserving editing.
fn run_add(
    name: &str,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
) -> Result<()> {
    output::header(&format!("Adding MCP server: {}", name));

    // Check if great.toml exists
    let config_path = match config::discover_config() {
        Ok(p) => p,
        Err(_) => {
            output::error("No great.toml found. Run `great init` first.");
            return Ok(());
        }
    };

    // Read current config to check for duplicates
    let cfg = config::load(config_path.to_str())?;
    if cfg.mcp.is_some_and(|mcps| mcps.contains_key(name)) {
        output::warning(&format!("MCP server '{}' already in great.toml", name));
        return Ok(());
    }

    let server = new_server(name, command, args, url)?;

    // Use toml_edit for format-preserving modification
    let content = std::fs::read_to_string(&config_path).context("failed to read great.toml")?;
    let mut doc: toml_edit::DocumentMut = content
        .parse()
        .context("failed to parse great.toml for editing")?;

    let mut table = toml_edit::Table::new();
    if let Some(command) = &server.command {
        table.insert("command", toml_edit::value(command));
    }
    if let Some(args) = &server.args {
        table.insert(
            "args",
            toml_edit::value(args.iter().collect::<toml_edit::Array>()),
        );
    }
    if let Some(transport) = &server.transport {
        table.insert("transport", toml_edit::value(transport));
    }
    if let Some(url) = &server.url {
        table.insert("url", toml_edit::value(url));
    }
    if let Some(headers) = &server.headers {
        let headers: toml_edit::InlineTable = headers.iter().collect();
        table.insert("headers", toml_edit::value(headers));
    }

    let servers = doc
        .entry("mcp")
        .or_insert_with(|| {
            // Write only the [mcp.<name>] header.
            let mut parent = toml_edit::Table::new();
            parent.set_implicit(true);
            toml_edit::Item::Table(parent)
        })
        .as_table_like_mut()
        .context("'mcp' in great.toml is not a table")?;
    servers.insert(name, toml_edit::Item::Table(table));

    let updated = doc.to_string();
    toml::from_str::<GreatConfig>(&updated)
        .context("the edited great.toml would be invalid; nothing was written")?;
    write_atomic(&config_path, updated.as_bytes())?;

    output::success(&format!("Added MCP server '{}' to great.toml", name));
    let added: GreatConfig = GreatConfig {
        mcp: Some(BTreeMap::from([(name.to_string(), server)])),
        ..Default::default()
    };
    for secret in added.find_secret_refs() {
        output::info(&format!(
            "It needs {secret}: export it, or run `great vault set {secret}`."
        ));
    }
    output::info("Run `great apply` to configure it in .mcp.json.");

    Ok(())
}

/// Turn a declared server into something the probe can connect to.
///
/// Values of the secrets used are added to `secrets`, so that they can be
/// removed from anything the server says.
fn resolve_target(
    server: &McpConfig,
    dir: &Path,
    declared: &[String],
    resolver: &mut Resolver,
    secrets: &mut Vec<String>,
) -> Result<Target> {
    let endpoint = server.endpoint().map_err(anyhow::Error::msg)?;

    let mut resolve = |value: &str| -> Result<String> {
        let mut failure = None;
        let expanded = refs::expand(value, |name| match resolver.get(name) {
            Ok(found) => found.map(|(value, _)| {
                secrets.push(value.expose().to_string());
                value.expose().to_string()
            }),
            Err(e) => {
                failure.get_or_insert(e);
                None
            }
        });
        if let Some(e) = failure {
            return Err(e.into());
        }
        expanded.map_err(|missing| {
            anyhow::anyhow!(
                "{} not set -- store with: great vault set <NAME>",
                missing.join(", ")
            )
        })
    };
    let mut resolve_map = |map: &Option<BTreeMap<String, String>>| {
        map.iter()
            .flatten()
            .map(|(key, value)| Ok((key.clone(), resolve(value)?)))
            .collect::<Result<BTreeMap<_, _>>>()
    };

    match endpoint {
        McpEndpoint::Stdio { command } => {
            let env = resolve_map(&server.env)?;
            // Command lines are visible to every process on the machine, so
            // only ordinary environment variables are expanded here.
            let argument = |value: &str| -> Result<String> {
                if let Some(secret) = refs::find(value)
                    .into_iter()
                    .find(|r| declared.contains(&r.name))
                {
                    bail!(
                        "secret {} is used in 'command' or 'args', where other processes \
                         can see it -- pass it through 'env' instead",
                        secret.name
                    );
                }
                refs::expand(value, |name| std::env::var(name).ok())
                    .map_err(|missing| anyhow::anyhow!("{} not set", missing.join(", ")))
            };
            let command = argument(command)?;
            if !command_available(&command, dir) {
                bail!("command '{command}' not found");
            }
            Ok(Target::Stdio {
                command,
                args: server
                    .args
                    .iter()
                    .flatten()
                    .map(|a| argument(a))
                    .collect::<Result<_>>()?,
                env,
                dir: dir.to_path_buf(),
            })
        }
        McpEndpoint::Http { url } | McpEndpoint::Sse { url } => {
            let headers = resolve_map(&server.headers)?;
            Ok(Target::Http {
                url: resolve(url)?,
                headers,
            })
        }
    }
}

/// Make text received from a server safe to print.
fn clean(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_string();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(secret.as_str(), "***");
    }
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Test one or all MCP servers declared in `great.toml` by connecting to them.
fn run_test(name: Option<&str>, limit: Duration) -> Result<()> {
    output::header("Testing MCP Servers");
    println!();

    let Ok(config_path) = config::discover_config() else {
        output::error("No great.toml found.");
        return Ok(());
    };
    let cfg = config::load(config_path.to_str())?;
    let dir = project_dir(&config_path);
    let servers = cfg.mcp.clone().unwrap_or_default();

    if servers.is_empty() && name.is_none() {
        output::warning("No MCP servers declared in great.toml.");
        return Ok(());
    }

    let to_test: Vec<(&String, &McpConfig)> = match name {
        Some(n) => match servers.get_key_value(n) {
            Some(pair) => vec![pair],
            None => {
                output::error(&format!("MCP server '{}' not found in great.toml", n));
                return Ok(());
            }
        },
        None => servers.iter().collect(),
    };

    let runtime = tokio::runtime::Runtime::new().context("failed to create async runtime")?;
    let mut resolver = Resolver::for_config(Some(&cfg))?;
    let declared = cfg.declared_secrets();
    let (mut tested, mut failed) = (0, 0);

    for (server_name, server) in to_test {
        // A disabled server is still tested when asked for by name.
        if !server.is_enabled() && name.is_none() {
            output::info(&format!("  {} — disabled, skipped", server_name));
            continue;
        }
        tested += 1;

        let mut secrets = Vec::new();
        let target = resolve_target(server, &dir, &declared, &mut resolver, &mut secrets);
        let result = target.and_then(|target| {
            let spinner = output::spinner(&format!("Testing {}...", server_name));
            let result = runtime.block_on(probe::probe(&target, limit));
            spinner.finish_and_clear();
            result
        });

        match result {
            Ok(Outcome::Ready(report)) => {
                let version = report.version.map(|v| format!(" {v}")).unwrap_or_default();
                output::success(&format!(
                    "  {} — {}, {} tool{} (MCP {})",
                    server_name,
                    clean(&format!("{}{version}", report.name), &secrets),
                    report.tools,
                    if report.tools == 1 { "" } else { "s" },
                    clean(&report.protocol, &secrets),
                ));
            }
            // Without configured credentials this is what a server that signs
            // in with OAuth answers; Claude Code does that part.
            Ok(Outcome::NeedsAuthorization) if server.headers.is_none() => {
                output::warning(&format!(
                    "  {} — reachable, but needs you to sign in; not tested further \
                     (use /mcp in Claude Code)",
                    server_name
                ));
            }
            Ok(Outcome::NeedsAuthorization) => {
                failed += 1;
                output::error(&format!(
                    "  {} — the server rejected the configured credentials",
                    server_name
                ));
            }
            Err(e) if e.is::<probe::Interrupted>() => {
                output::warning("Interrupted.");
                std::process::exit(130);
            }
            Err(e) => {
                failed += 1;
                output::error(&format!(
                    "  {} — {}",
                    server_name,
                    clean(&format!("{e:#}"), &secrets)
                ));
            }
        }
    }

    if failed > 0 {
        bail!("{failed} of {tested} MCP servers failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_server_is_a_valid_entry() {
        for known in known::KNOWN_SERVERS {
            let server = new_server(known.name, None, vec![], None).unwrap();
            assert!(server.endpoint().is_ok(), "{}", known.name);
        }
    }

    #[test]
    fn unknown_server_needs_a_command_or_url() {
        let err = new_server("mystery", None, vec![], None).unwrap_err();
        assert!(err.to_string().contains("--command"), "{err}");
        assert!(err.to_string().contains("--url"), "{err}");

        let server = new_server("mystery", Some("srv".into()), vec!["-v".into()], None).unwrap();
        assert_eq!(server.args.unwrap(), ["-v"]);
        let server = new_server("mystery", None, vec![], Some("https://x".into())).unwrap();
        assert_eq!(server.transport.as_deref(), Some("http"));
    }

    #[test]
    fn server_text_is_cleaned() {
        let secrets = vec!["s3cret".to_string(), String::new()];
        assert_eq!(
            clean("bad key s3cret\u{1b}[2J", &secrets),
            "bad key *** [2J"
        );
    }
}
