use std::time::Duration;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;

use crate::config;
use crate::config::schema::{AccessLevel, McpBridgeConfig};
use crate::mcp::bridge::backends::{all_backend_specs, discover_backends};
use crate::mcp::bridge::paths::Allowlist;
use crate::mcp::bridge::server::{start_bridge, BridgeOptions};
use crate::mcp::bridge::tools::Preset;

/// Start an inbuilt MCP bridge server (stdio JSON-RPC 2.0) — no Node.js required.
#[derive(ClapArgs)]
#[command(next_help_heading = "Bridge Options")]
pub struct Args {
    /// Tool preset: minimal, agent, research, full.
    /// Controls which tools clients can see and call.
    #[arg(long)]
    pub preset: Option<String>,

    /// Comma-separated list of enabled backends: gemini, codex, claude, grok, ollama.
    /// Omit to auto-detect all installed.
    #[arg(long, value_delimiter = ',')]
    pub backends: Option<Vec<String>>,

    /// What backends may do on this machine (default: read-only).
    #[arg(long, value_enum)]
    pub access: Option<AccessLevel>,

    /// Per-task timeout in seconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: Option<u64>,

    /// Logging verbosity for stderr: off, error, warn, info, debug, trace
    /// (overrides --verbose/--quiet).
    #[arg(long)]
    pub log_level: Option<String>,

    /// Restrict the files that research and analyze_code read, and the
    /// work_dir of tasks, to these directories. Comma-separated; `~` is the
    /// home directory. Omit to allow all paths.
    #[arg(long, value_delimiter = ',')]
    pub allowed_dirs: Option<Vec<String>>,

    /// Set by main.rs from the global --verbose flag.
    #[arg(skip)]
    pub verbose: bool,
    /// Set by main.rs from the global --quiet flag.
    #[arg(skip)]
    pub quiet: bool,
}

pub fn run(args: Args) -> Result<()> {
    // Resolve log level: explicit --log-level wins over global flags.
    // Global flags: --verbose -> debug, --quiet -> error, default -> warn.
    let log_level = if let Some(explicit) = args.log_level {
        explicit
    } else if args.verbose {
        "debug".to_string()
    } else if args.quiet {
        "error".to_string()
    } else {
        "warn".to_string()
    };

    let filter = match log_level.as_str() {
        "off" => "off",
        "error" => "error",
        "warn" => "warn",
        "info" => "info",
        "debug" => "debug",
        "trace" => "trace",
        other => {
            eprintln!(
                "warning: unknown log level '{}', defaulting to 'warn'",
                other
            );
            "warn"
        }
    };
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .try_init();

    // Rust programs normally ignore SIGPIPE, but main() restores the default
    // so that `great ... | head` ends quietly. Here it would kill the bridge
    // whenever a backend exits without reading its whole prompt.
    #[cfg(unix)]
    // SAFETY: SIG_IGN installs no handler, and no other thread is running yet.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let config = load_config()?;

    // Merge config with CLI args (CLI args win via Option — no sentinel values)
    let backend_filter: Vec<String> = args
        .backends
        .or(config.backends.clone())
        .unwrap_or_default()
        .iter()
        .map(|name| name.trim().to_string())
        .collect();
    let known = all_backend_specs();
    for name in &backend_filter {
        if !known.iter().any(|(known, _, _)| known == name) {
            tracing::warn!("unknown backend '{name}' ignored");
        }
    }

    let preset_str = args
        .preset
        .or(config.preset.clone())
        .unwrap_or_else(|| "agent".to_string());
    let preset = Preset::from_str(&preset_str).context(format!(
        "invalid preset '{}' — use: minimal, agent, research, full",
        preset_str
    ))?;

    let allowlist = Allowlist::resolve(
        args.allowed_dirs
            .as_deref()
            .or(config.allowed_dirs.as_deref()),
    )?;

    // Discover backends
    let backends = discover_backends(&backend_filter);
    if backends.is_empty() {
        tracing::warn!(
            "No AI CLI backends found on PATH; bridge starting in degraded mode. \
             Install at least one of: gemini, codex, claude, grok, ollama"
        );
    } else if let Some(default) = &config.default_backend {
        if !backends.iter().any(|b| b.name == default) {
            tracing::warn!(
                "default-backend '{default}' is not available; \
                 tool calls must name a backend"
            );
        }
    }

    let options = BridgeOptions {
        backends,
        default_backend: config.default_backend.clone(),
        preset,
        access: args.access.or(config.access_level()).unwrap_or_default(),
        allowlist,
        timeout: Duration::from_secs(args.timeout.or(config.timeout_secs).unwrap_or(300)),
        cleanup_ttl: Duration::from_secs(config.cleanup_ttl_secs.unwrap_or(30 * 60)),
    };

    // Build and run the tokio runtime (third-site pattern, same as update.rs)
    let rt = tokio::runtime::Runtime::new().context("failed to create tokio runtime")?;
    let result = rt.block_on(start_bridge(options));
    // A pending read of stdin cannot be cancelled, so do not wait for it.
    rt.shutdown_background();
    result
}

/// Read the `[mcp-bridge]` section of the nearest `great.toml`, if there is one.
///
/// A file that exists but cannot be used is an error: carrying on without it
/// would drop the restrictions it sets.
fn load_config() -> Result<McpBridgeConfig> {
    let Ok(path) = config::discover_config() else {
        return Ok(McpBridgeConfig::default());
    };
    let config = config::load(path.to_str())
        .with_context(|| format!("cannot start the bridge with {}", path.display()))?;
    Ok(config.mcp_bridge.unwrap_or_default())
}
