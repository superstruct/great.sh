use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, ValueEnum};

use crate::cli::bootstrap::{self, Prerequisite};
use crate::cli::sudo::{ensure_sudo_cached, SudoCacheResult};
use crate::cli::{output, util};
use crate::config::file::write_atomic;
use crate::config::schema::{CliTool, McpConfig};
use crate::config::{self, GreatConfig};
use crate::mcp::{self, mcp_json_path, Change, McpJson};
use crate::platform::package_manager::{self, Installer, Manager};
use crate::platform::runtime::MiseManager;
use crate::platform::tools::{self, Available, Package};
use crate::platform::{self, command_exists, search_path, Platform, PlatformInfo, Privileges};
use crate::vault::{Resolver, Source};

// ── Nerd Font support ────────────────────────────────────────────────

const NERD_FONT_VERSION: &str = "v3.4.0";
const NERD_FONT_BASE_URL: &str = "https://github.com/ryanoasis/nerd-fonts/releases/download";

struct NerdFontSpec {
    display_name: &'static str,
    zip_name: &'static str,
    brew_cask: &'static str,
    file_prefix: &'static str,
}

fn nerd_font_for_platform(platform: &Platform) -> NerdFontSpec {
    match platform {
        Platform::MacOS { .. } => NerdFontSpec {
            display_name: "MesloLG Nerd Font",
            zip_name: "Meslo",
            brew_cask: "font-meslo-lg-nerd-font",
            file_prefix: "MesloLGS",
        },
        _ => NerdFontSpec {
            display_name: "UbuntuSans Nerd Font",
            zip_name: "UbuntuSans",
            brew_cask: "font-ubuntu-sans-nerd-font",
            file_prefix: "UbuntuSansNerdFont",
        },
    }
}

/// Check whether any file in `dir` starts with `file_prefix`.
fn has_nerd_font(dir: &Path, file_prefix: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with(file_prefix))
}

/// Return true if the platform-appropriate Nerd Font is already installed.
fn nerd_font_installed(platform: &Platform, spec: &NerdFontSpec) -> bool {
    match platform {
        Platform::MacOS { .. } => {
            let home = match dirs::home_dir() {
                Some(h) => h,
                None => return false,
            };
            has_nerd_font(&home.join("Library/Fonts"), spec.file_prefix)
                || has_nerd_font(Path::new("/Library/Fonts"), spec.file_prefix)
        }
        _ => {
            let home = match dirs::home_dir() {
                Some(h) => h,
                None => return false,
            };
            has_nerd_font(&home.join(".local/share/fonts"), spec.file_prefix)
        }
    }
}

/// Download a Nerd Font zip and extract `.ttf` files to `~/.local/share/fonts`.
fn download_and_install_nerd_font(home: &Path, spec: &NerdFontSpec) -> Result<()> {
    let url = format!(
        "{}/{}/{}.zip",
        NERD_FONT_BASE_URL, NERD_FONT_VERSION, spec.zip_name
    );

    let sp = output::spinner(&format!("Downloading {} ...", spec.display_name));

    let response =
        reqwest::blocking::get(&url).with_context(|| format!("failed to download {}", url))?;
    let bytes = response.bytes().context("failed to read font zip bytes")?;

    sp.set_message(format!("Extracting {} ...", spec.display_name));

    let font_dir = home.join(".local/share/fonts");
    std::fs::create_dir_all(&font_dir).context("failed to create ~/.local/share/fonts")?;

    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader).context("failed to open font zip")?;

    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let name = file.name()?.to_string();
        if name.ends_with(".ttf") {
            // Use only the filename, not any directory prefix inside the zip
            let file_name = Path::new(&name)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or(name.clone());

            let out_path = font_dir.join(&file_name);
            let mut out_file = std::fs::File::create(&out_path)
                .with_context(|| format!("failed to create {}", out_path.display()))?;
            std::io::copy(&mut file, &mut out_file)?;
            count += 1;
        }
    }

    sp.finish_and_clear();

    if count == 0 {
        anyhow::bail!("no .ttf files found in {}.zip", spec.zip_name);
    }

    // Rebuild font cache
    let _ = std::process::Command::new("fc-cache")
        .args(["-fv"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    Ok(())
}

/// Copy Nerd Font files from the Linux font dir to the Windows per-user font dir (WSL2).
fn copy_fonts_to_windows(home: &Path, file_prefix: &str) -> Result<()> {
    // Get Windows username
    let output = std::process::Command::new("cmd.exe")
        .args(["/c", "echo", "%USERNAME%"])
        .output()
        .context("failed to run cmd.exe to get Windows username")?;
    let win_user = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if win_user.is_empty() || win_user.contains('%') {
        anyhow::bail!("could not determine Windows username");
    }

    let win_font_dir = Path::new("/mnt/c/Users")
        .join(&win_user)
        .join("AppData/Local/Microsoft/Windows/Fonts");

    if !win_font_dir.exists() {
        std::fs::create_dir_all(&win_font_dir)
            .context("failed to create Windows per-user font directory")?;
    }

    let linux_font_dir = home.join(".local/share/fonts");
    let entries =
        std::fs::read_dir(&linux_font_dir).context("failed to read Linux font directory")?;

    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(file_prefix) && name.ends_with(".ttf") {
            let dest = win_font_dir.join(&name);
            if let Err(e) = std::fs::copy(entry.path(), &dest) {
                output::warning(&format!(
                    "  Could not copy {} to Windows fonts: {}",
                    name, e
                ));
            }
        }
    }

    Ok(())
}

/// Install the Nerd Font for the current platform.
fn install_nerd_font(platform_info: &PlatformInfo) -> Result<()> {
    let spec = nerd_font_for_platform(&platform_info.platform);
    if matches!(platform_info.platform, Platform::MacOS { .. }) {
        let mut brew = std::process::Command::new("brew");
        brew.args(["install", "--cask", spec.brew_cask]);
        return package_manager::run(brew, "brew install --cask");
    }

    let home = dirs::home_dir().context("could not determine the home directory")?;
    download_and_install_nerd_font(&home, &spec)?;
    if matches!(platform_info.platform, Platform::Wsl { .. }) {
        // The terminal runs on the Windows side and needs the font there too.
        copy_fonts_to_windows(&home, spec.file_prefix)
            .context("the font was installed, but could not be copied to Windows")?;
        output::info("  You may need to select the font in your terminal settings");
    }
    Ok(())
}

/// Provisioning categories that can be selected with `--only` or `--skip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ApplyCategory {
    /// Tool installation and system bootstrapping
    Tools,
    /// MCP server configuration and bridge registration
    Mcp,
    /// Loop-agent file provisioning (reserved for future use)
    Agents,
    /// Required secrets validation
    Secrets,
}

impl From<&ApplyCategory> for &'static str {
    fn from(cat: &ApplyCategory) -> Self {
        match cat {
            ApplyCategory::Tools => "tools",
            ApplyCategory::Mcp => "mcp",
            ApplyCategory::Agents => "agents",
            ApplyCategory::Secrets => "secrets",
        }
    }
}

/// Apply the configuration from great.toml — install tools, configure MCP servers,
/// and resolve secrets.
#[derive(ClapArgs)]
pub struct Args {
    /// Path to configuration file
    #[arg(long)]
    pub config: Option<String>,

    /// Preview changes without applying
    #[arg(long)]
    pub dry_run: bool,

    /// Skip confirmation prompts
    #[arg(long, short)]
    pub yes: bool,

    /// Only apply these categories (tools, mcp, agents, secrets). Repeatable.
    /// Mutually exclusive with --skip.
    #[arg(long, value_delimiter = ',', conflicts_with = "skip")]
    pub only: Vec<ApplyCategory>,

    /// Skip these categories (tools, mcp, agents, secrets). Repeatable.
    /// Mutually exclusive with --only.
    #[arg(long, value_delimiter = ',', conflicts_with = "only")]
    pub skip: Vec<ApplyCategory>,

    /// Set by main.rs from the global --non-interactive flag.
    /// Not a CLI argument -- hidden from clap.
    #[arg(skip)]
    pub non_interactive: bool,
}

/// Check whether a provisioning category should run given the `--only` / `--skip` filters.
fn should_apply(category: ApplyCategory, only: &[ApplyCategory], skip: &[ApplyCategory]) -> bool {
    if !only.is_empty() {
        return only.contains(&category);
    }
    if !skip.is_empty() {
        return !skip.contains(&category);
    }
    true
}

// ── Planning ────────────────────────────────────────────────────────────

/// One thing `great apply` will do.
enum Step {
    Prerequisite(Prerequisite),
    Homebrew,
    Mise,
    Runtime {
        name: String,
        version: String,
        current: Option<String>,
    },
    Tool(Package),
    Docker,
    StarshipConfig(PathBuf),
    ShellInit {
        profile: PathBuf,
        line: &'static str,
    },
    NerdFont(&'static str),
    ClaudeCode,
    /// All changes to `.mcp.json`, written together.
    McpServers(Vec<(String, Change)>),
}

impl Step {
    /// The heading this step is shown under.
    fn section(&self) -> &'static str {
        match self {
            Step::Prerequisite(_) | Step::Homebrew => "System Prerequisites",
            Step::Mise | Step::Runtime { .. } => "Runtimes (via mise)",
            Step::Tool(_) => "CLI Tools",
            Step::Docker => "Docker",
            Step::StarshipConfig(_) | Step::ShellInit { .. } | Step::NerdFont(_) => "Starship",
            Step::ClaudeCode => "Claude Code",
            Step::McpServers(_) => "MCP Servers",
        }
    }

    /// What the step will do, one line per change.
    fn describe(&self) -> Vec<String> {
        let line = match self {
            Step::Prerequisite(p) => format!("{} — install (needed by the steps below)", p.name()),
            Step::Homebrew => "Homebrew — install from brew.sh (needed by the tools below)".into(),
            Step::Mise => "mise — install (manages the runtimes below)".into(),
            Step::Runtime {
                name,
                version,
                current: Some(current),
            } => format!("{name} {version} — install (currently {current})"),
            Step::Runtime { name, version, .. } => format!("{name} {version} — install"),
            Step::Tool(p) => {
                let version = match &p.version {
                    Some(v) => format!(" {v}"),
                    None => String::new(),
                };
                format!(
                    "{}{version} — install '{}' with {}",
                    p.tool, p.package, p.manager
                )
            }
            Step::Docker => "Docker Engine — install from Docker's apt repository".into(),
            Step::StarshipConfig(path) => format!("create {}", path.display()),
            Step::ShellInit { profile, line } => format!("add `{line}` to {}", profile.display()),
            Step::NerdFont(name) => format!("{name} — install (Starship's symbols need it)"),
            Step::ClaudeCode => "Claude Code — install from claude.ai/install.sh".into(),
            Step::McpServers(changes) => {
                return changes
                    .iter()
                    .filter_map(|(name, change)| {
                        let action = match change {
                            Change::Add(_) => "add to",
                            Change::Update(_) => "update in",
                            Change::Remove => "disabled, remove from",
                            Change::None | Change::Foreign => return None,
                        };
                        Some(format!("{name} — {action} .mcp.json"))
                    })
                    .collect();
            }
        };
        vec![line]
    }

    /// Whether the step may ask for administrator rights.
    fn needs_root(&self, platform: &Platform) -> bool {
        match self {
            Step::Prerequisite(_) => platform.is_apt_distro(),
            Step::Homebrew | Step::Docker => true,
            Step::Tool(p) => p.manager == Manager::Apt,
            _ => false,
        }
    }
}

/// Everything found out before changing anything.
#[derive(Default)]
struct Plan {
    steps: Vec<Step>,
    /// Declared things that are already in place, as `(section, text)`.
    satisfied: Vec<(&'static str, String)>,
    /// Declared things `great` leaves alone, with the reason.
    warnings: Vec<String>,
    /// Declared things `great` cannot do. Any of these stops the run.
    problems: Vec<String>,
}

fn plan_mcp(plan: &mut Plan, cfg: &GreatConfig, config_path: &Path) -> Result<()> {
    let path = mcp_json_path(config_path);
    let json = McpJson::load(&path)?;
    let mut changes = mcp::changes(cfg, &json)?;
    let no_servers = BTreeMap::new();
    let declared: &BTreeMap<String, McpConfig> = cfg.mcp.as_ref().unwrap_or(&no_servers);

    for (name, change) in &changes {
        let disabled = declared.get(name).is_some_and(|s| !s.is_enabled());
        match change {
            Change::None if disabled => {}
            Change::None => plan
                .satisfied
                .push(("MCP Servers", format!("{name} — already configured"))),
            Change::Foreign => {
                let wanted = if disabled {
                    "is disabled in great.toml but present in .mcp.json"
                } else {
                    "differs between great.toml and .mcp.json"
                };
                plan.warnings.push(format!(
                    "{name} {wanted}. It stays as it is, because great changes only entries it \
                     recognizes as its own: not ones that were edited, or written by a version \
                     before 0.6.0. To replace it, delete it from .mcp.json and run \
                     `great apply` again"
                ));
            }
            Change::Add(_) | Change::Update(_) | Change::Remove => {}
        }
        // Whoever wrote the entry, a secret in a commonly committed file is
        // worth pointing out.
        if let (Some(server), Some(entry)) = (declared.get(name), json.server(name)) {
            for key in mcp::literal_secrets(entry, server) {
                plan.warnings.push(format!(
                    "{name}: {key} is stored as plain text in .mcp.json. Replace it with the \
                     ${{NAME}} reference from great.toml, and change the secret if the file \
                     was ever shared"
                ));
            }
        }
    }

    changes.retain(|(_, c)| !matches!(c, Change::None | Change::Foreign));
    if !changes.is_empty() {
        plan.steps.push(Step::McpServers(changes));
    }
    Ok(())
}

/// Whether the config declares an agent that runs in Claude Code.
fn declares_claude(cfg: &GreatConfig) -> bool {
    cfg.agents.iter().flatten().any(|(name, agent)| {
        agent.enabled != Some(false)
            && (name == "claude" || agent.provider.as_deref() == Some("anthropic"))
    })
}

fn plan_tools(plan: &mut Plan, cfg: &GreatConfig, info: &PlatformInfo) {
    let available = Available::detect(info, cfg.tools.as_ref());
    let mut runtimes = Vec::new();
    let mut packages: Vec<Package> = Vec::new();
    let mut docker = false;

    // Runtimes via mise
    for (name, version) in cfg.tools.iter().flat_map(|t| &t.runtimes) {
        let current = MiseManager::installed_version(name);
        match current {
            Some(current) if MiseManager::version_matches(version, &current) => {
                plan.satisfied.push((
                    "Runtimes (via mise)",
                    format!("{name} {version} — already at {current}"),
                ));
            }
            current => runtimes.push(Step::Runtime {
                name: name.clone(),
                version: version.clone(),
                current,
            }),
        }
    }

    // CLI tools
    let mut add = |plan: &mut Plan, name: &str, binary: &str, resolved: Result<Package, String>| {
        if command_exists(binary) {
            plan.satisfied
                .push(("CLI Tools", format!("{name} — already installed")));
            return;
        }
        match resolved {
            Ok(package) if packages.iter().any(|p| p.binary == package.binary) => {}
            Ok(package) => packages.push(package),
            Err(problem) => plan.problems.push(problem),
        }
    };
    let declared = cfg.tools.iter().filter_map(|t| t.cli.as_ref()).flatten();
    for (name, tool) in declared {
        let binary = tools::binary_name(name, tool);
        let is_docker = name == "docker" && matches!(tool, CliTool::Version(_));
        if is_docker && !command_exists("docker") && bootstrap::is_linux_like(&info.platform) {
            if !bootstrap::can_install_docker(&info.platform) {
                plan.problems.push(
                    "great cannot install Docker here -- see https://docs.docker.com/get-docker/ \
                     (under WSL, use Docker Desktop for Windows)"
                        .into(),
                );
            } else if tool.version() != "latest" {
                plan.problems.push(
                    "great only installs the latest Docker -- set docker = \"latest\"".into(),
                );
            } else {
                docker = true;
            }
            continue;
        }
        add(plan, name, binary, tools::resolve(name, tool, available));
    }

    // Tools for this platform only
    let overrides = cfg.platform.as_ref().and_then(|p| match info.platform {
        Platform::MacOS { .. } => p.macos.as_ref(),
        Platform::Wsl { .. } => p.wsl2.as_ref(),
        Platform::Linux { .. } => p.linux.as_ref(),
        Platform::Windows { .. } | Platform::Unknown => None,
    });
    for tool in overrides
        .iter()
        .filter_map(|o| o.extra_tools.as_ref())
        .flatten()
    {
        let binary = tools::extra_binary_name(tool);
        add(plan, binary, binary, tools::resolve_extra(tool, available));
    }

    // The Bitwarden provider cannot be used without its CLI
    if cfg.secrets.as_ref().and_then(|s| s.provider.as_deref()) == Some("bitwarden") {
        let bw = CliTool::Version("latest".into());
        add(plan, "bw", "bw", tools::resolve("bw", &bw, available));
    }

    // Starship's configuration, if it is declared
    let mut starship = Vec::new();
    let has_starship = cfg
        .tools
        .iter()
        .filter_map(|t| t.cli.as_ref())
        .any(|cli| cli.contains_key("starship"));
    if has_starship {
        plan_starship(plan, &mut starship, info);
    }

    let claude = declares_claude(cfg) && {
        let installed = command_exists("claude");
        if installed {
            plan.satisfied
                .push(("Claude Code", "Claude Code — already installed".into()));
        }
        !installed
    };

    // What those need in turn
    let is_macos = matches!(info.platform, Platform::MacOS { .. });
    let mut needs = Vec::new();
    let uses_brew = packages
        .iter()
        .any(|p| matches!(p.manager, Manager::Brew | Manager::BrewCask))
        || (is_macos && starship.iter().any(|s| matches!(s, Step::NerdFont(_))));
    let homebrew = uses_brew && !available.brew;
    if homebrew && !is_macos {
        // On macOS, Homebrew's installer takes care of these itself.
        needs.extend([
            Prerequisite::Curl,
            Prerequisite::Git,
            Prerequisite::BuildTools,
        ]);
    }
    let mise = !runtimes.is_empty() && !MiseManager::is_available();
    let mise_by_curl = mise && !available.brew && !homebrew;
    if (mise_by_curl || claude || docker) && !needs.contains(&Prerequisite::Curl) {
        needs.push(Prerequisite::Curl);
    }
    for need in needs {
        if need.is_installed(&info.platform) {
            continue;
        }
        if info.platform.is_apt_distro() {
            plan.steps.push(Step::Prerequisite(need));
        } else {
            plan.problems.push(format!(
                "{} is needed but missing -- install it with your system's package manager",
                need.name()
            ));
        }
    }

    if homebrew {
        plan.steps.push(Step::Homebrew);
    }
    if mise {
        plan.steps.push(Step::Mise);
    }
    plan.steps.extend(runtimes);
    plan.steps.extend(packages.into_iter().map(Step::Tool));
    if docker {
        plan.steps.push(Step::Docker);
    }
    plan.steps.extend(starship);
    if claude {
        plan.steps.push(Step::ClaudeCode);
    }
}

fn plan_starship(plan: &mut Plan, steps: &mut Vec<Step>, info: &PlatformInfo) {
    let Some(home) = dirs::home_dir() else {
        plan.problems
            .push("could not determine the home directory to configure Starship in".into());
        return;
    };

    let config = home.join(".config").join("starship.toml");
    if !config.exists() {
        steps.push(Step::StarshipConfig(config));
    }

    let shell = std::env::var("SHELL").unwrap_or_default();
    let (profile, line) = if shell.contains("zsh") {
        (home.join(".zshrc"), "eval \"$(starship init zsh)\"")
    } else if shell.contains("fish") {
        (
            home.join(".config").join("fish").join("config.fish"),
            "starship init fish | source",
        )
    } else {
        // Default to bash
        (home.join(".bashrc"), "eval \"$(starship init bash)\"")
    };
    let configured = std::fs::read(&profile)
        .is_ok_and(|contents| String::from_utf8_lossy(&contents).contains("starship init"));
    if configured {
        plan.satisfied
            .push(("Starship", "shell init already configured".into()));
    } else {
        steps.push(Step::ShellInit { profile, line });
    }

    let font = nerd_font_for_platform(&info.platform);
    if nerd_font_installed(&info.platform, &font) {
        plan.satisfied.push((
            "Starship",
            format!("{} — already installed", font.display_name),
        ));
    } else {
        steps.push(Step::NerdFont(font.display_name));
    }
}

impl Plan {
    fn print(&self) {
        let mut sections: Vec<&str> = Vec::new();
        let used = self
            .steps
            .iter()
            .map(Step::section)
            .chain(self.satisfied.iter().map(|(section, _)| *section));
        for section in used {
            if !sections.contains(&section) {
                sections.push(section);
            }
        }
        for section in sections {
            output::header(section);
            for (_, text) in self.satisfied.iter().filter(|(s, _)| *s == section) {
                output::success(&format!("  {text}"));
            }
            for step in self.steps.iter().filter(|s| s.section() == section) {
                for line in step.describe() {
                    output::info(&format!("  {line}"));
                }
            }
            println!();
        }
        for warning in &self.warnings {
            output::warning(warning);
        }
        for problem in &self.problems {
            output::error(problem);
        }
    }
}

// ── Execution ───────────────────────────────────────────────────────────

/// What the steps need to know while running.
struct ApplyContext<'a> {
    cfg: &'a GreatConfig,
    config_path: &'a Path,
    info: &'a PlatformInfo,
    privileges: Privileges,
    installer: Installer,
    /// Whether questions beyond the main confirmation may be asked.
    can_ask: bool,
}

fn execute(step: &Step, ctx: &ApplyContext<'_>) -> Result<()> {
    match step {
        Step::Prerequisite(p) => p.install(&ctx.info.platform, &ctx.installer),
        Step::Homebrew => bootstrap::install_homebrew(),
        Step::Mise => MiseManager::ensure_installed(),
        Step::Runtime { name, version, .. } => MiseManager::install_runtime(name, version),
        Step::Tool(p) => {
            ctx.installer
                .install(p.manager, &p.package, p.version.as_deref())?;
            if !command_exists(&p.binary) {
                bail!(
                    "{} reported success, but there is no '{}' command on PATH",
                    p.manager,
                    p.binary
                );
            }
            Ok(())
        }
        Step::Docker => {
            bootstrap::install_docker(&ctx.installer, ctx.privileges)?;
            bootstrap::offer_docker_group(ctx.privileges, ctx.can_ask)
        }
        Step::StarshipConfig(path) => {
            require_starship()?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_atomic(path, STARSHIP_PRESET.as_bytes())
        }
        Step::ShellInit { profile, line } => {
            // Without starship this line would break every new shell.
            require_starship()?;
            append_line(profile, line)
        }
        Step::NerdFont(_) => install_nerd_font(ctx.info),
        Step::ClaudeCode => bootstrap::install_claude_code(),
        Step::McpServers(_) => {
            // Compare again: the file may have been edited since it was read.
            let mut json = McpJson::load(&mcp_json_path(ctx.config_path))?;
            for (name, change) in mcp::changes(ctx.cfg, &json)? {
                json.apply(&name, change);
            }
            json.save()
        }
    }
}

fn require_starship() -> Result<()> {
    if !command_exists("starship") {
        bail!("skipped, because starship is not installed");
    }
    Ok(())
}

const STARSHIP_PRESET: &str = r#"# great.sh starship preset
format = "$all"

[character]
success_symbol = "[➜](bold green)"
error_symbol = "[✗](bold red)"

[directory]
truncation_length = 3

[git_branch]
symbol = " "

[nodejs]
symbol = " "

[python]
symbol = " "

[rust]
symbol = " "
"#;

fn append_line(profile: &Path, line: &str) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = profile.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile)
        .and_then(|mut f| f.write_all(format!("\n# Added by great.sh\n{line}\n").as_bytes()))
        .with_context(|| format!("failed to update {}", profile.display()))
}

/// Report which declared secrets can be resolved.
///
/// An unset secret is for the user to fill in and only a warning; a provider
/// that cannot answer is an error.
fn check_secrets(cfg: &GreatConfig, dry_run: bool) -> Result<()> {
    let declared = cfg.declared_secrets();
    if declared.is_empty() {
        return Ok(());
    }
    output::header("Secrets");
    let provider = crate::vault::provider_for(Some(cfg))?;
    if dry_run && !provider.is_available() {
        output::info(&format!(
            "  not checked: the {} command line tool is not installed",
            provider.name()
        ));
        println!();
        return Ok(());
    }

    let mut resolver = Resolver::new(provider);
    let mut only_in_provider = false;
    for name in declared {
        match resolver.get(&name) {
            Ok(Some((_, Source::Environment | Source::Provider("env")))) => {
                output::success(&format!("  {name} — set in the environment"));
            }
            Ok(Some((_, Source::Provider(provider)))) => {
                only_in_provider = true;
                output::success(&format!("  {name} — found in {provider}"));
            }
            Ok(None) if resolver.provider_name() == "env" => output::warning(&format!(
                "  {name} — not set (export it in your shell, or choose another \
                 secrets.provider in great.toml)"
            )),
            Ok(None) => output::warning(&format!(
                "  {name} — not set (store it with `great vault set {name}`, or in {})",
                resolver.provider_name()
            )),
            Err(e) => {
                output::error(&format!("  {e}"));
                println!();
                return Err(e.into());
            }
        }
    }
    if only_in_provider {
        output::info(
            "  Programs read these from their environment. Start them with: \
             great vault run -- <command>",
        );
    }
    println!();
    Ok(())
}

/// Execute the `great apply` command.
///
/// Reads `great.toml`, works out what is missing, shows that plan, and after
/// confirmation carries it out. Only what the config declares, and what those
/// things need, is installed.
pub fn run(args: Args) -> Result<()> {
    output::header("great apply");
    println!();

    let config_path = match &args.config {
        Some(p) => PathBuf::from(p),
        None => config::discover_config()
            .context("no great.toml found — run `great init` to create one")?,
    };
    output::info(&format!("Config: {}", config_path.display()));
    let cfg = config::load(config_path.to_str())?;

    let info = platform::detect_platform_info();
    output::info(&format!("Platform: {}", info.platform.display_detailed()));
    println!();

    if args.dry_run {
        output::warning("Dry run mode — no changes will be made");
        println!();
    }

    // Show active filter so the user knows which categories will run
    if !args.only.is_empty() {
        let names: Vec<&str> = args.only.iter().map(|c| c.into()).collect();
        output::info(&format!("Filter: only {}", names.join(", ")));
        println!();
    } else if !args.skip.is_empty() {
        let names: Vec<&str> = args.skip.iter().map(|c| c.into()).collect();
        output::info(&format!("Filter: skipping {}", names.join(", ")));
        println!();
    }
    let selected = |category| should_apply(category, &args.only, &args.skip);

    // Tools may be installed without being on this shell's PATH, and must not
    // be installed again.
    let local_bin_missing = search_path::local_bin_missing();
    search_path::add_homebrew();
    search_path::add_local_bin();
    search_path::add_mise_shims();

    let mut plan = Plan::default();
    if selected(ApplyCategory::Tools) {
        plan_tools(&mut plan, &cfg, &info);
    }
    if selected(ApplyCategory::Mcp) {
        plan_mcp(&mut plan, &cfg, &config_path)?;
    }
    // Only mention the empty category when the user asked about categories.
    if selected(ApplyCategory::Agents) && !(args.only.is_empty() && args.skip.is_empty()) {
        output::info("  agents: no provisioning configured (reserved for future use)");
    }

    plan.print();
    if !plan.problems.is_empty() {
        bail!(
            "{} of the declared items cannot be provisioned; nothing was changed",
            plan.problems.len()
        );
    }

    if args.dry_run {
        if selected(ApplyCategory::Secrets) {
            // Already reported; a preview succeeds regardless.
            let _ = check_secrets(&cfg, true);
        }
        output::info("Dry run complete. Run `great apply` without --dry-run to apply changes.");
        return Ok(());
    }

    if plan.steps.is_empty() {
        if plan.warnings.is_empty() {
            output::success("Everything declared is already in place.");
        } else {
            output::info("Nothing to change, apart from the warnings above.");
        }
        println!();
    } else if !args.yes {
        if !util::can_prompt(args.non_interactive) {
            bail!(
                "these changes need confirmation, and there is no terminal to ask on -- \
                 review them with --dry-run, then run again with --yes"
            );
        }
        if !util::confirm("Apply these changes?")? {
            bail!("cancelled; nothing was changed");
        }
    }

    let privileges = Privileges {
        is_root: info.is_root,
        non_interactive: args.non_interactive,
    };
    let ctx = ApplyContext {
        cfg: &cfg,
        config_path: &config_path,
        info: &info,
        privileges,
        installer: Installer::new(privileges),
        can_ask: !args.yes && util::can_prompt(args.non_interactive),
    };

    let needs_root = plan.steps.iter().any(|s| s.needs_root(&info.platform));
    let _sudo_keepalive =
        match needs_root.then(|| ensure_sudo_cached(info.is_root, args.non_interactive)) {
            Some(SudoCacheResult::Cached(keepalive)) => Some(keepalive),
            _ => None,
        };

    let mut failures: Vec<String> = Vec::new();
    for step in &plan.steps {
        let label = step.describe().join(", ");
        output::info(&label);
        match execute(step, &ctx) {
            Ok(()) => output::success(&format!("{label}: done")),
            Err(e) => {
                output::error(&format!("{label}: {e:#}"));
                failures.push(format!("{label}: {e:#}"));
            }
        }
    }
    let total = plan.steps.len();
    if total > 0 {
        println!();
    }

    if selected(ApplyCategory::Secrets) {
        if let Err(e) = check_secrets(&cfg, false) {
            failures.push(format!("secrets: {e:#}"));
        }
    }

    if !failures.is_empty() {
        output::header("Failed");
        for failure in &failures {
            output::error(&format!("  {failure}"));
        }
        bail!(
            "apply did not complete: {} failed. Fix the cause and run `great apply` again; \
             finished steps are skipped",
            if failures.len() == 1 {
                "1 step".to_string()
            } else {
                format!("{} steps", failures.len())
            }
        );
    }
    if local_bin_missing && search_path::has_local_bin() {
        output::warning(
            "~/.local/bin holds installed tools but is not on your PATH. \
             Add it with `great doctor --fix`, then open a new terminal.",
        );
    }
    output::success("Apply complete.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_apply_no_filters() {
        assert!(should_apply(ApplyCategory::Tools, &[], &[]));
        assert!(should_apply(ApplyCategory::Mcp, &[], &[]));
        assert!(should_apply(ApplyCategory::Agents, &[], &[]));
        assert!(should_apply(ApplyCategory::Secrets, &[], &[]));
    }

    #[test]
    fn test_should_apply_only_match() {
        assert!(should_apply(
            ApplyCategory::Tools,
            &[ApplyCategory::Tools],
            &[]
        ));
        assert!(!should_apply(
            ApplyCategory::Mcp,
            &[ApplyCategory::Tools],
            &[]
        ));
    }

    #[test]
    fn test_should_apply_skip_match() {
        assert!(!should_apply(
            ApplyCategory::Tools,
            &[],
            &[ApplyCategory::Tools]
        ));
        assert!(should_apply(
            ApplyCategory::Mcp,
            &[],
            &[ApplyCategory::Tools]
        ));
    }

    #[test]
    fn test_should_apply_only_multiple() {
        let only = &[ApplyCategory::Tools, ApplyCategory::Mcp];
        assert!(should_apply(ApplyCategory::Tools, only, &[]));
        assert!(should_apply(ApplyCategory::Mcp, only, &[]));
        assert!(!should_apply(ApplyCategory::Secrets, only, &[]));
    }
}
