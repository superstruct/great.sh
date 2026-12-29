use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;

use crate::cli::bootstrap::{self, Prerequisite};
use crate::cli::mcp::{command_available, project_dir};
use crate::cli::{output, tuning, util};
use crate::config::schema::{CliTool, McpEndpoint};
use crate::config::{self, GreatConfig};
use crate::mcp::{mcp_json_path, McpJson, BRIDGE_SERVER};
use crate::platform::package_manager::Installer;
use crate::platform::tools::{self, Available};
use crate::platform::{self, command_exists, Platform, PlatformInfo, Privileges};
use crate::vault::{env_value, Resolver};

/// Arguments for the `great doctor` subcommand.
#[derive(ClapArgs)]
pub struct Args {
    /// Attempt to fix issues automatically
    #[arg(long)]
    pub fix: bool,

    /// Set by main.rs from the global --non-interactive flag.
    /// Not a CLI argument -- hidden from clap.
    #[arg(skip)]
    pub non_interactive: bool,
}

#[derive(Default)]
struct DiagnosticResult {
    checks_passed: usize,
    checks_warned: usize,
    checks_failed: usize,
    fixable: Vec<FixableIssue>,
}

/// An issue that can potentially be auto-fixed.
struct FixableIssue {
    description: String,
    action: FixAction,
}

/// Actions the doctor can take to fix an issue.
enum FixAction {
    /// Install a tool from the table of known packages.
    InstallTool { name: String },
    /// Install Homebrew itself.
    InstallHomebrew,
    /// Create the ~/.claude/ directory.
    CreateClaudeDir,
    /// Add ~/.local/bin to PATH in shell profile.
    AddLocalBinToPath,
    /// Install a system prerequisite (curl, git, build tools, unzip).
    InstallSystemPrerequisite(Prerequisite),
    /// Install Docker CE via official apt repository.
    InstallDocker,
    /// Install Claude Code via the official installer.
    InstallClaudeCode,
    /// Fix inotify max_user_watches below threshold.
    FixInotifyWatches,
}

/// Run the `great doctor` diagnostic command.
pub fn run(args: Args) -> Result<()> {
    if args.fix {
        output::info("Auto-fix mode enabled.");
        println!();
    }

    output::header("great doctor");
    println!();

    let mut result = DiagnosticResult::default();
    let info = platform::detect_platform_info();

    // 1. Platform check
    check_platform(&mut result);

    // 2. System prerequisites check
    check_system_prerequisites(&mut result, &info);

    // 3. Essential tools check
    check_essential_tools(&mut result);

    // 4. Docker check
    check_docker(&mut result, &info);

    // 5. AI agents check
    check_ai_agents(&mut result);

    // 6. Config check — load config here so it can be shared with MCP check
    let loaded_config = check_config(&mut result);

    // 7. MCP server checks (only if config was loaded successfully)
    if let Some((ref path, ref cfg)) = loaded_config {
        check_mcp_servers(&mut result, cfg, path);
    }

    // 7b. MCP bridge checks, also without an [mcp-bridge] section: the bridge
    // can be registered with an MCP client directly.
    check_mcp_bridge(
        &mut result,
        loaded_config.as_ref().map(|(p, c)| (p.as_path(), c)),
    );

    // 8. Shell check
    check_shell(&mut result);

    // 9. System tuning check (Linux/WSL only)
    check_system_tuning(&mut result, &info);

    // Attempt auto-fixes if --fix was passed
    if args.fix && !result.fixable.is_empty() {
        println!();
        output::header("Auto-fix");

        // Pre-cache sudo if any fix might need it.
        let has_sudo_fix = result.fixable.iter().any(|issue| {
            matches!(
                issue.action,
                FixAction::InstallHomebrew
                    | FixAction::InstallSystemPrerequisite { .. }
                    | FixAction::InstallDocker
                    | FixAction::FixInotifyWatches
            )
        });

        let _sudo_keepalive = if has_sudo_fix {
            use crate::cli::sudo::{ensure_sudo_cached, SudoCacheResult};
            match ensure_sudo_cached(info.is_root, args.non_interactive) {
                SudoCacheResult::Cached(keepalive) => Some(keepalive),
                _ => None,
            }
        } else {
            None
        };

        let privileges = Privileges {
            is_root: info.is_root,
            non_interactive: args.non_interactive,
        };
        let installer = Installer::new(privileges);
        let mut fixed = 0;

        for issue in &result.fixable {
            output::info(&format!("Fixing: {}", issue.description));
            match apply_fix(&issue.action, &info, privileges, &installer) {
                Ok(()) => {
                    output::success(&format!("  {} — done", issue.description));
                    fixed += 1;
                }
                Err(e) => output::error(&format!("  {} — {:#}", issue.description, e)),
            }
        }

        println!();
        output::info(&format!(
            "Fixed {} of {} issues.",
            fixed,
            result.fixable.len()
        ));
        output::info("Re-run `great doctor` to verify fixes.");
    }

    // Summary
    println!();
    output::header("Summary");
    output::info(&format!(
        "  {} passed, {} warnings, {} errors",
        result.checks_passed, result.checks_warned, result.checks_failed
    ));

    if result.checks_failed > 0 && !args.fix {
        println!();
        output::warning("Run `great doctor --fix` to attempt automatic fixes.");
    } else if result.checks_failed > 0 {
        println!();
        output::warning("Some issues remain — re-run `great doctor` to verify.");
    } else if result.checks_warned > 0 {
        println!();
        output::success("No critical issues found.");
    } else {
        println!();
        output::success("Environment is healthy!");
    }

    // NOTE: Intentional use of process::exit — the doctor command must print
    // its full report before exiting non-zero. Using bail!() would abort
    // mid-report, which is wrong for a diagnostic command.
    if result.checks_failed > 0 {
        std::process::exit(1);
    }

    Ok(())
}

/// Carry out one fix.
fn apply_fix(
    action: &FixAction,
    info: &PlatformInfo,
    privileges: Privileges,
    installer: &Installer,
) -> Result<()> {
    match action {
        FixAction::InstallTool { name } => {
            if command_exists(name) {
                return Ok(()); // An earlier fix provided it, as node does npm.
            }
            let latest = CliTool::Version("latest".into());
            let package = tools::resolve(name, &latest, Available::detect(info, None))
                .map_err(anyhow::Error::msg)?;
            installer.install(package.manager, &package.package, None)?;
            if !command_exists(name) {
                bail!("installed with {}, but not on PATH", package.manager);
            }
            Ok(())
        }
        FixAction::InstallHomebrew => bootstrap::install_homebrew(),
        FixAction::CreateClaudeDir => {
            let home = dirs::home_dir().context("could not determine the home directory")?;
            std::fs::create_dir_all(home.join(".claude")).context("failed to create ~/.claude")
        }
        FixAction::AddLocalBinToPath => add_local_bin_to_profile(),
        FixAction::InstallSystemPrerequisite(prerequisite) => {
            prerequisite.install(&info.platform, installer)
        }
        FixAction::InstallDocker => bootstrap::install_docker_for_doctor(info, privileges),
        FixAction::InstallClaudeCode => bootstrap::install_claude_code(),
        FixAction::FixInotifyWatches => tuning::raise_inotify_watches(privileges),
    }
}

fn add_local_bin_to_profile() -> Result<()> {
    use std::io::Write;
    let home = dirs::home_dir().context("could not determine the home directory")?;
    let shell = std::env::var("SHELL").unwrap_or_default();
    let profile = if shell.contains("zsh") {
        home.join(".zshrc")
    } else {
        home.join(".bashrc")
    };
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&profile)
        .and_then(|mut f| {
            f.write_all(
                b"\n# Added by great doctor --fix\nexport PATH=\"$HOME/.local/bin:$PATH\"\n",
            )
        })
        .with_context(|| format!("failed to update {}", profile.display()))
}

fn pass(result: &mut DiagnosticResult, msg: &str) {
    result.checks_passed += 1;
    output::success(msg);
}

fn warn(result: &mut DiagnosticResult, msg: &str) {
    result.checks_warned += 1;
    output::warning(msg);
}

fn fail(result: &mut DiagnosticResult, msg: &str) {
    result.checks_failed += 1;
    output::error(msg);
}

fn check_platform(result: &mut DiagnosticResult) {
    output::header("Platform");
    let info = platform::detect_platform_info();

    pass(
        result,
        &format!("Platform detected: {}", info.platform.display_detailed()),
    );

    // Check architecture
    match info.platform.arch() {
        platform::Architecture::X86_64 | platform::Architecture::Aarch64 => {
            pass(result, &format!("Architecture: {}", info.platform.arch()));
        }
        _ => {
            warn(
                result,
                "Unknown architecture — some tools may not be available",
            );
        }
    }

    // Check if running as root (not recommended)
    if info.is_root {
        warn(result, "Running as root — not recommended for development");
    } else {
        pass(result, "Running as regular user");
    }

    // Package manager availability — Homebrew is the primary package manager
    // on macOS, Ubuntu, and WSL Ubuntu. Apt is a fallback for system packages only.
    let caps = &info.capabilities;
    match &info.platform {
        Platform::MacOS { .. } => {
            if caps.has_homebrew {
                pass(result, "Homebrew: installed (primary package manager)");
            } else {
                fail(
                    result,
                    "Homebrew: not installed — run: /bin/bash -c \"$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)\"",
                );
                result.fixable.push(FixableIssue {
                    description: "Install Homebrew".to_string(),
                    action: FixAction::InstallHomebrew,
                });
            }
        }
        Platform::Linux { distro, .. } | Platform::Wsl { distro, .. } => {
            let is_ubuntu_debian = matches!(
                distro,
                platform::LinuxDistro::Ubuntu | platform::LinuxDistro::Debian
            );
            if caps.has_homebrew {
                pass(
                    result,
                    "Homebrew (Linuxbrew): installed (primary package manager)",
                );
            } else if is_ubuntu_debian {
                fail(
                    result,
                    "Homebrew (Linuxbrew): not installed — required as primary package manager.",
                );
                result.fixable.push(FixableIssue {
                    description: "Install Homebrew (Linuxbrew)".to_string(),
                    action: FixAction::InstallHomebrew,
                });
            } else if caps.has_dnf {
                pass(result, "dnf: available");
            } else {
                warn(
                    result,
                    "No supported package manager found (homebrew recommended)",
                );
            }

            // Apt reported as available fallback, not as primary
            if caps.has_apt {
                pass(result, "apt: available (fallback for system packages)");
            }
        }
        _ => {}
    }
    println!();
}

fn check_essential_tools(result: &mut DiagnosticResult) {
    output::header("Essential Tools");

    // (binary, display name, install hint)
    let essential: &[(&str, &str, &str)] = &[
        (
            "git",
            "Git version control",
            "https://git-scm.com/downloads",
        ),
        ("curl", "curl HTTP client", "brew install curl"),
        ("gh", "GitHub CLI", "brew install gh"),
        ("node", "Node.js runtime", "https://nodejs.org or use mise"),
        ("npm", "npm package manager", "Comes with Node.js"),
        ("pnpm", "pnpm package manager", "brew install pnpm"),
        ("cargo", "Rust toolchain", "https://rustup.rs"),
    ];

    for (cmd, name, install_hint) in essential {
        if command_exists(cmd) {
            let version = util::get_command_version(cmd);
            let ver_str = version.as_deref().unwrap_or("version unknown");
            pass(result, &format!("{}: {} ({})", name, cmd, ver_str));
        } else {
            fail(
                result,
                &format!("{}: not found — install: {}", name, install_hint),
            );
            result.fixable.push(FixableIssue {
                description: format!("Install {}", name),
                action: FixAction::InstallTool {
                    name: cmd.to_string(),
                },
            });
        }
    }

    // Check for mise (runtime version manager)
    if command_exists("mise") {
        pass(result, "mise: installed (runtime version manager)");
    } else {
        warn(
            result,
            "mise: not installed — recommended for managing tool versions. Install: https://mise.jdx.dev",
        );
    }

    // Recommended extras
    let recommended = [
        ("bat", "bat (cat with syntax highlighting)"),
        ("uv", "uv (fast Python package manager)"),
        ("deno", "Deno runtime"),
        ("starship", "Starship prompt"),
    ];
    for (cmd, name) in &recommended {
        if command_exists(cmd) {
            pass(result, &format!("{}: installed", name));
        } else {
            warn(result, &format!("{}: not found (optional)", name));
            result.fixable.push(FixableIssue {
                description: format!("Install {}", name),
                action: FixAction::InstallTool {
                    name: cmd.to_string(),
                },
            });
        }
    }

    println!();
}

fn check_ai_agents(result: &mut DiagnosticResult) {
    output::header("AI Agents");

    // Check Claude Code
    if command_exists("claude") {
        pass(result, "Claude Code: installed");
    } else {
        fail(
            result,
            "Claude Code: not found — install: curl -fsSL https://claude.ai/install.sh | bash",
        );
        result.fixable.push(FixableIssue {
            description: "Install Claude Code".to_string(),
            action: FixAction::InstallClaudeCode,
        });
    }

    // Check OpenAI Codex (optional)
    if command_exists("codex") {
        pass(result, "OpenAI Codex CLI: installed");
    } else {
        warn(result, "OpenAI Codex CLI: not found (optional)");
    }

    // Check common API keys
    let api_keys = [
        ("ANTHROPIC_API_KEY", "Anthropic API key"),
        ("OPENAI_API_KEY", "OpenAI API key"),
    ];

    for (key, name) in &api_keys {
        if env_value(key).is_some() {
            pass(result, &format!("{}: set", name));
        } else {
            warn(result, &format!("{}: not set ({})", name, key));
        }
    }

    println!();
}

fn check_config(result: &mut DiagnosticResult) -> Option<(PathBuf, GreatConfig)> {
    output::header("Configuration");

    let loaded_config = match config::discover_config() {
        Ok(path) => {
            pass(result, &format!("great.toml: found at {}", path.display()));
            let path_str = match path.to_str() {
                Some(s) => s,
                None => {
                    fail(
                        result,
                        &format!(
                            "great.toml: path contains non-UTF-8 characters: {}",
                            path.display()
                        ),
                    );
                    println!();
                    return None;
                }
            };
            let loaded = config::load(Some(path_str));
            match loaded {
                Ok(cfg) => {
                    pass(result, "great.toml: valid syntax");
                    // Note: config::load() already validates and bails on errors,
                    // so the Error arm below is defensive only (warnings can appear).
                    let messages = cfg.validate();
                    for msg in &messages {
                        match msg {
                            config::schema::ConfigMessage::Warning(w) => {
                                warn(result, &format!("Config: {}", w));
                            }
                            config::schema::ConfigMessage::Error(e) => {
                                fail(result, &format!("Config: {}", e));
                            }
                        }
                    }
                    check_secrets(result, &cfg);
                    Some((path, cfg))
                }
                Err(e) => {
                    fail(result, &format!("great.toml: parse error — {:#}", e));
                    None
                }
            }
        }
        Err(_) => {
            warn(
                result,
                "great.toml: not found — run `great init` to create one",
            );
            None
        }
    };

    // Check Claude config directories
    let home = dirs::home_dir();
    if let Some(home) = &home {
        let claude_dir = home.join(".claude");
        if claude_dir.exists() {
            pass(result, "~/.claude/ directory: exists");
        } else {
            warn(result, "~/.claude/ directory: not found");
            result.fixable.push(FixableIssue {
                description: "Create ~/.claude/ directory".to_string(),
                action: FixAction::CreateClaudeDir,
            });
        }
    }

    println!();
    loaded_config
}

/// Check that every declared secret can be resolved through the provider.
fn check_secrets(result: &mut DiagnosticResult, cfg: &GreatConfig) {
    let declared = cfg.declared_secrets();
    if declared.is_empty() {
        return;
    }
    let mut resolver = match Resolver::for_config(Some(cfg)) {
        Ok(resolver) => resolver,
        Err(e) => {
            fail(result, &format!("Secrets: {}", e));
            return;
        }
    };
    for name in declared {
        match resolver.get(&name) {
            Ok(Some(_)) => pass(result, &format!("Secret {}: resolved", name)),
            Ok(None) => fail(
                result,
                &format!(
                    "Secret {}: not set (secrets provider: {})",
                    name,
                    resolver.provider_name()
                ),
            ),
            Err(e) => {
                // The provider itself is the problem; once is enough.
                fail(result, &format!("Secrets: {}", e));
                return;
            }
        }
    }
}

/// Check that MCP server commands declared in great.toml are available on PATH.
fn check_mcp_servers(result: &mut DiagnosticResult, cfg: &GreatConfig, config_path: &Path) {
    let mcps = match &cfg.mcp {
        Some(m) if !m.is_empty() => m,
        _ => return,
    };

    output::header("MCP Servers");

    for (name, mcp) in mcps {
        // Skip disabled servers
        if mcp.enabled == Some(false) {
            pass(result, &format!("{}: disabled (skipped)", name));
            continue;
        }

        match mcp.endpoint() {
            Err(e) => fail(result, &format!("{}: {}", name, e)),
            Ok(McpEndpoint::Stdio { command })
                if !command_available(command, &project_dir(config_path)) =>
            {
                fail(
                    result,
                    &format!("{}: command '{}' not found on PATH", name, command),
                );
            }
            Ok(endpoint) => pass(
                result,
                &format!(
                    "{}: {} [{}]",
                    name,
                    endpoint.describe(),
                    endpoint.transport()
                ),
            ),
        }
    }

    println!();
}

/// Check MCP bridge backend availability, access level, and .mcp.json registration.
fn check_mcp_bridge(result: &mut DiagnosticResult, project: Option<(&Path, &GreatConfig)>) {
    use crate::config::schema::AccessLevel;
    use crate::mcp::bridge::backends::all_backend_specs;
    let bridge_config = project.and_then(|(_, cfg)| cfg.mcp_bridge.as_ref());

    output::header("MCP Bridge");

    // Check each backend binary using the canonical spec list
    let mut any_found = false;
    for (binary, display_name, api_key_env) in all_backend_specs() {
        if command_exists(binary) {
            any_found = true;
            match api_key_env {
                None => {
                    pass(result, &format!("{}: installed", display_name));
                }
                Some(env_var) => {
                    if env_value(env_var).is_some() {
                        pass(
                            result,
                            &format!("{}: installed, {} set", display_name, env_var),
                        );
                    } else {
                        warn(
                            result,
                            &format!("{}: installed, {} not set", display_name, env_var),
                        );
                    }
                }
            }
        } else {
            warn(result, &format!("{}: not found (optional)", display_name));
        }
    }

    if !any_found {
        warn(
            result,
            "No MCP bridge backends found. Install at least one: gemini, codex, claude, grok, ollama",
        );
    }

    if any_found {
        let access = bridge_config
            .and_then(|bridge| bridge.access_level())
            .unwrap_or_default();
        let message = format!("Bridge backends run with {} access", access.as_str());
        if access == AccessLevel::Full {
            warn(
                result,
                &format!(
                    "{message}: no sandbox and no approval prompts. \
                     Set access = \"read-only\" in [mcp-bridge] unless you need this."
                ),
            );
        } else {
            pass(result, &message);
        }
    }

    // Check .mcp.json registration -- only if bridge is configured
    if let Some((config_path, _)) = project.filter(|_| bridge_config.is_some()) {
        match McpJson::load(&mcp_json_path(config_path)) {
            Err(e) => fail(result, &format!("{:#}", e)),
            Ok(json) if json.server(BRIDGE_SERVER).is_some() => {
                pass(result, "great-bridge: registered in .mcp.json");
            }
            Ok(_) => warn(
                result,
                "great-bridge: not in .mcp.json — run `great apply` to register",
            ),
        }
    }

    println!();
}

fn check_shell(result: &mut DiagnosticResult) {
    output::header("Shell");

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "unknown".to_string());
    pass(result, &format!("Shell: {}", shell));

    // Check if ~/.local/bin is in PATH
    if let Ok(path) = std::env::var("PATH") {
        if path.contains(".local/bin") {
            pass(result, "~/.local/bin in PATH");
        } else {
            warn(
                result,
                "~/.local/bin not in PATH — some tools may not be found",
            );
            result.fixable.push(FixableIssue {
                description: "Add ~/.local/bin to PATH".to_string(),
                action: FixAction::AddLocalBinToPath,
            });
        }
    }

    println!();
}

fn check_system_prerequisites(result: &mut DiagnosticResult, info: &PlatformInfo) {
    output::header("System Prerequisites");

    // curl
    if command_exists("curl") {
        pass(result, "curl: installed");
    } else {
        fail(result, "curl: not found");
        result.fixable.push(FixableIssue {
            description: "Install curl".to_string(),
            action: FixAction::InstallSystemPrerequisite(Prerequisite::Curl),
        });
    }

    // git
    if command_exists("git") {
        pass(result, "git: installed");
    } else {
        fail(result, "git: not found");
        result.fixable.push(FixableIssue {
            description: "Install git".to_string(),
            action: FixAction::InstallSystemPrerequisite(Prerequisite::Git),
        });
    }

    // build-essential / Xcode CLI tools
    if matches!(info.platform, Platform::MacOS { .. }) {
        let has_xcode = Prerequisite::BuildTools.is_installed(&info.platform);
        if has_xcode {
            pass(result, "Xcode CLI tools: installed");
        } else {
            fail(
                result,
                "Xcode CLI tools: not found — run: xcode-select --install",
            );
            result.fixable.push(FixableIssue {
                description: "Install Xcode CLI tools".to_string(),
                action: FixAction::InstallSystemPrerequisite(Prerequisite::BuildTools),
            });
        }
    } else if info.platform.is_apt_distro() {
        let has_be = Prerequisite::BuildTools.is_installed(&info.platform);
        if has_be {
            pass(result, "build-essential: installed");
        } else {
            fail(
                result,
                "build-essential: not found — run: sudo apt-get install -y build-essential",
            );
            result.fixable.push(FixableIssue {
                description: "Install build-essential".to_string(),
                action: FixAction::InstallSystemPrerequisite(Prerequisite::BuildTools),
            });
        }
    }

    // unzip
    if command_exists("unzip") {
        pass(result, "unzip: installed");
    } else {
        fail(result, "unzip: not found");
        result.fixable.push(FixableIssue {
            description: "Install unzip".to_string(),
            action: FixAction::InstallSystemPrerequisite(Prerequisite::Unzip),
        });
    }

    println!();
}

fn check_docker(result: &mut DiagnosticResult, info: &PlatformInfo) {
    output::header("Docker");

    if command_exists("docker") {
        let daemon_ok = std::process::Command::new("docker")
            .arg("info")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if daemon_ok {
            pass(result, "Docker: installed and daemon running");
        } else {
            warn(result, "Docker: installed but daemon is not running");
        }
    } else {
        let msg = match &info.platform {
            Platform::MacOS { .. } => {
                "Docker: not found — install Docker Desktop (https://www.docker.com/products/docker-desktop/) or OrbStack (https://orbstack.dev/)"
            }
            Platform::Wsl { .. } => {
                "Docker: not found — install Docker Desktop for Windows with WSL2 backend (https://docs.docker.com/desktop/wsl/)"
            }
            _ => {
                "Docker: not found"
            }
        };

        fail(result, msg);

        // Only offer auto-fix on apt-based Linux (not WSL or macOS — those need GUI apps)
        if bootstrap::can_install_docker(&info.platform) {
            result.fixable.push(FixableIssue {
                description: "Install Docker CE".to_string(),
                action: FixAction::InstallDocker,
            });
        }
    }

    println!();
}

fn check_system_tuning(result: &mut DiagnosticResult, info: &PlatformInfo) {
    if !bootstrap::is_linux_like(&info.platform) {
        return;
    }

    output::header("System Tuning");

    let (current, sufficient) = tuning::check_inotify_watches();
    if let Some(current) = current {
        if sufficient {
            pass(
                result,
                &format!("inotify max_user_watches: {} (sufficient)", current),
            );
        } else {
            fail(
                result,
                &format!(
                    "inotify max_user_watches: {} (below 524288 recommended)",
                    current
                ),
            );
            result.fixable.push(FixableIssue {
                description: "Increase inotify max_user_watches".to_string(),
                action: FixAction::FixInotifyWatches,
            });
        }
    }

    println!();
}
