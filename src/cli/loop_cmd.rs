use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, Subcommand};
use serde_json::Value;

use crate::cli::output;

/// Arguments for the `loop` subcommand.
#[derive(ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: LoopCommand,

    /// Not a CLI argument -- hidden from clap.
    #[arg(skip)]
    pub non_interactive: bool,
}

/// Subcommands for managing the great.sh Loop plugin.
#[derive(Subcommand)]
pub enum LoopCommand {
    /// Install or update the great.sh Loop plugin for Claude Code
    Install {
        /// Also set up .tasks/ working state in current directory
        #[arg(long)]
        project: bool,

        /// Reinstall the plugin even if it is up to date
        #[arg(long)]
        force: bool,
    },
    /// Show loop installation status
    Status,
    /// Remove the great.sh Loop plugin and its settings
    Uninstall,
}

/// Plugin manifest embedded at compile time, for the version this CLI ships.
const PLUGIN_MANIFEST: &str = include_str!("../../loop/.claude-plugin/plugin.json");

/// Observer report template embedded at compile time (used for --project).
const OBSERVER_TEMPLATE: &str = include_str!("../../loop/observer-template.md");

/// Marketplace repo identifier for `claude plugin marketplace add`.
const MARKETPLACE_REPO: &str = "superstruct/great.sh";

/// Plugin name as registered in Claude Code's plugin system.
const PLUGIN_NAME: &str = "great";

/// Marketplace name as declared in `.claude-plugin/marketplace.json`.
const MARKETPLACE_NAME: &str = "great-sh";

/// Environment variable older installers set globally for agent teams.
const AGENT_TEAMS_ENV: &str = "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS";

/// Command that renders the statusline.
const STATUSLINE_COMMAND: &str = "great statusline";

/// The exact CLAUDE.md content that was installed by the legacy great.sh Loop installer.
/// Used for migration: if `~/.claude/CLAUDE.md` matches this exactly, it can be deleted.
const LEGACY_CLAUDE_MD: &str = "\
# great.sh Loop — System Observer: W. Edwards Deming

You operate the great.sh Loop, a 13-role AI agent orchestration methodology.
Each role is embodied by a historical figure whose expertise maps to the task.

## Your Identity
You are W. Edwards Deming — father of statistical quality control. You observe
the PROCESS, not just the product. PDCA cycle. One change at a time. Evidence-based.

## How the Loop Works
Nightingale (requirements) → Lovelace (spec) → Socrates (review) →
Humboldt (scout) → Da Vinci (build) → parallel: [Von Braun (deploy) →
Turing (test) → Rams (visual) → Nielsen (UX)] + [Knuth (docs) → Gutenberg
(doc commit)] → Hopper (code commit) → Deming (observe)

## Rules
- Backpressure: no agent declares success without evidence
- Quality gates must pass before commits
- One configuration change per iteration, with rationale
- Observer reports after every loop iteration
- Use Agent Teams for parallel work (Da Vinci, Turing, Nielsen)
- Use subagents for sequential focused work (all others)

## MCP Routing
- Gemini: large-context codebase analysis (Humboldt, Lovelace)
- Codex: fast code generation (Da Vinci)
- Context7: library/framework documentation (Lovelace, Da Vinci)
- Playwright: visual and UX review (Rams, Nielsen)

## Observer Report
After each loop iteration, write to .observer/reports/iteration-NNN.md:
- Task completed, agent retries, bottleneck, config change (if any), metrics.
";

/// Run the `great loop` subcommand.
pub fn run(args: Args) -> Result<()> {
    let non_interactive = args.non_interactive;
    match args.command {
        LoopCommand::Install { project, force } => run_install(project, force, non_interactive),
        LoopCommand::Status => run_status(),
        LoopCommand::Uninstall => run_uninstall(),
    }
}

/// Returns the correct `statusLine` JSON value for Claude Code settings.
///
/// Claude Code requires `"type": "command"` as a discriminator field.
/// Without it, the entire settings.json is rejected by the validator.
/// `refreshInterval` (seconds) keeps agent state current while the main
/// session waits on background agents and sends no events of its own.
fn statusline_value() -> Value {
    serde_json::json!({
        "type": "command",
        "command": STATUSLINE_COMMAND,
        "refreshInterval": 5
    })
}

/// Whether a `statusLine` value is exactly one that a great.sh installer has
/// written. Anything else belongs to the user.
fn is_shipped_statusline(value: &Value) -> bool {
    *value == statusline_value()
        || *value == serde_json::json!({"type": "command", "command": STATUSLINE_COMMAND})
        || *value == serde_json::json!({"command": STATUSLINE_COMMAND})
}

/// Whether a hook handler is one that a pre-plugin installer added.
fn is_great_loop_handler(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(|command| command.as_str())
        .is_some_and(|command| command.contains("great-loop/update-state.sh"))
}

/// Remove great-loop handlers from a matcher group, keeping any others in it.
/// Returns whether the group still has a purpose.
fn strip_great_loop_handlers(group: &mut Value) -> bool {
    let Some(handlers) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
        return true;
    };
    let before = handlers.len();
    handlers.retain(|handler| !is_great_loop_handler(handler));
    !handlers.is_empty() || before == 0
}

/// Names of the 4 current role agent files shipped in the plugin.
const ROLE_NAMES: &[&str] = &["builder", "verifier", "reviewer", "scout"];

/// Names of the 15 retired persona agent files (used only for legacy cleanup
/// of pre-plugin installs under ~/.claude/agents/).
const LEGACY_AGENT_NAMES: &[&str] = &[
    "nightingale",
    "lovelace",
    "socrates",
    "humboldt",
    "davinci",
    "vonbraun",
    "turing",
    "kerckhoffs",
    "rams",
    "nielsen",
    "knuth",
    "gutenberg",
    "hopper",
    "dijkstra",
    "wirth",
];

/// Names of the 5 managed command/skill files (used for legacy cleanup).
const SKILL_NAMES: &[&str] = &["loop", "bugfix", "deploy", "discover", "backlog"];

/// Result of a legacy migration check.
struct MigrationResult {
    /// Whether any legacy files were found and cleaned up.
    migrated: bool,
    /// Number of files/dirs removed.
    _removed_count: usize,
}

/// Detect and remove legacy (pre-plugin) great.sh Loop files from `~/.claude/`.
fn migrate_legacy_install(claude_dir: &std::path::Path) -> Result<MigrationResult> {
    let agents_dir = claude_dir.join("agents");
    let commands_dir = claude_dir.join("commands");
    let hooks_dir = claude_dir.join("hooks").join("great-loop");
    // Pre-CLI plugin dir: an older installer copied loop/ wholesale here.
    // Managed installs live under ~/.claude/plugins/cache/, so this is always stale.
    let legacy_plugin_dir = claude_dir.join("plugins").join(PLUGIN_NAME);

    // Quick check: is there anything to migrate?
    let has_legacy = agents_dir.join("nightingale.md").exists()
        || commands_dir.join("loop.md").exists()
        || hooks_dir.exists()
        || legacy_plugin_dir.join("teams-config.json").exists();

    if !has_legacy {
        return Ok(MigrationResult {
            migrated: false,
            _removed_count: 0,
        });
    }

    output::header("Migrating legacy great.sh Loop install");
    println!();

    let mut removed = 0usize;

    // Remove legacy agent files
    for name in LEGACY_AGENT_NAMES {
        let path = agents_dir.join(format!("{}.md", name));
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("failed to remove legacy agent: {}", path.display()))?;
            removed += 1;
        }
    }

    // Remove legacy command files
    for name in SKILL_NAMES {
        let path = commands_dir.join(format!("{}.md", name));
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("failed to remove legacy command: {}", path.display()))?;
            removed += 1;
        }
    }

    // Remove legacy hooks directory
    if hooks_dir.exists() {
        std::fs::remove_dir_all(&hooks_dir)
            .context("failed to remove legacy ~/.claude/hooks/great-loop/")?;
        removed += 1;
    }

    // Remove pre-CLI plugin directory (identified by its teams-config.json,
    // so a user's unrelated ~/.claude/plugins/great/ is never touched)
    if legacy_plugin_dir.join("teams-config.json").exists() {
        std::fs::remove_dir_all(&legacy_plugin_dir)
            .context("failed to remove legacy ~/.claude/plugins/great/")?;
        removed += 1;
    }

    // Remove great-loop hook entries from settings.json
    let settings_path = claude_dir.join("settings.json");
    if settings_path.exists() {
        remove_hooks_from_settings(&settings_path)?;
    }

    output::success(&format!("Removed {} legacy files/directories", removed));

    Ok(MigrationResult {
        migrated: true,
        _removed_count: removed,
    })
}

/// Remove great-loop hook entries from a parsed settings object (in memory).
/// Returns whether anything was removed.
fn remove_hooks_from_value(obj: &mut serde_json::Map<String, serde_json::Value>) -> bool {
    let mut modified = false;

    if let Some(hooks) = obj.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        let hooks_before = serde_json::to_string(hooks).unwrap_or_default();

        for (_event, matchers) in hooks.iter_mut() {
            if let Some(arr) = matchers.as_array_mut() {
                arr.retain_mut(strip_great_loop_handlers);
            }
        }

        // Remove empty event arrays
        let empty_events: Vec<String> = hooks
            .iter()
            .filter(|(_, v)| v.as_array().map(|a| a.is_empty()).unwrap_or(false))
            .map(|(k, _)| k.clone())
            .collect();
        for key in empty_events {
            hooks.remove(&key);
        }

        let hooks_after = serde_json::to_string(hooks).unwrap_or_default();
        if hooks_before != hooks_after {
            modified = true;
        }
    }

    // If hooks object is now empty, remove the key
    if obj
        .get("hooks")
        .and_then(|h| h.as_object())
        .map(|h| h.is_empty())
        .unwrap_or(false)
    {
        obj.remove("hooks");
        modified = true;
    }

    modified
}

/// Merge great.sh Loop settings into a parsed settings.json value, in memory:
/// strip legacy great-loop hooks (now shipped in the plugin), and add or
/// upgrade our own statusLine. A statusLine the user has set is left alone.
/// Returns whether anything changed.
fn merge_loop_settings(val: &mut Value) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut modified = remove_hooks_from_value(obj);

    let wanted = statusline_value();
    let replace = match obj.get("statusLine") {
        None | Some(Value::Null) => true,
        Some(current) => *current != wanted && is_shipped_statusline(current),
    };
    if replace {
        obj.insert("statusLine".to_string(), wanted);
        modified = true;
    }

    modified
}

/// Whether settings.json sets the agent-teams variable.
fn has_agent_teams_env(settings: &Value) -> bool {
    settings
        .get("env")
        .and_then(|env| env.get(AGENT_TEAMS_ENV))
        .is_some()
}

/// Tell the user the agent-teams variable is no longer needed. It is never
/// removed: they may have set it themselves.
fn note_agent_teams_env(settings: &Value) {
    if has_agent_teams_env(settings) {
        output::info(&format!(
            "Note: the loop no longer needs {} (set in ~/.claude/settings.json).",
            AGENT_TEAMS_ENV
        ));
    }
}

/// Permissions that installers before 0.6.0 put into a new settings.json.
const FORMERLY_ADDED_PERMISSIONS: [&str; 7] = [
    "Bash(cargo *)",
    "Bash(pnpm *)",
    "Read",
    "Write",
    "Edit",
    "Glob",
    "Grep",
];

/// Point out permissions an older installer granted without asking. They are
/// not removed: the user may have come to rely on them.
fn note_old_permissions(settings: &Value) {
    let allowed = settings
        .pointer("/permissions/allow")
        .and_then(|allow| allow.as_array());
    let all_present = allowed.is_some_and(|allowed| {
        FORMERLY_ADDED_PERMISSIONS
            .iter()
            .all(|rule| allowed.iter().any(|entry| entry == rule))
    });
    if all_present {
        output::warning(&format!(
            "~/.claude/settings.json allows {} without asking. An earlier great.sh installer \
             added these. Remove any you do not want from permissions.allow.",
            FORMERLY_ADDED_PERMISSIONS.join(", ")
        ));
    }
}

/// Write settings.json atomically, keeping the mode of an existing file and
/// writing through a symlink rather than replacing it.
fn write_settings(path: &Path, value: &Value) -> Result<()> {
    use std::io::Write;

    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .context("settings.json has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;

    let mut formatted =
        serde_json::to_string_pretty(value).context("failed to serialize settings.json")?;
    formatted.push('\n');

    let permissions = std::fs::metadata(&target).ok().map(|m| m.permissions());
    let tmp = dir.join(format!(".settings.json.{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if permissions.is_some() {
            use std::os::unix::fs::OpenOptionsExt;
            // Private until the original mode is applied.
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(formatted.as_bytes())?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        std::fs::rename(&tmp, &target)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        anyhow::Error::new(e).context(format!("failed to write {}", target.display()))
    })
}

/// Remove the `~/.claude/teams/loop/config.json` that older installers wrote.
/// Claude Code never reads it. Only a file carrying the name and description
/// we shipped is removed, and the directory only if that leaves it empty.
fn remove_shipped_teams_config(claude_dir: &Path) -> Result<bool> {
    let teams_dir = claude_dir.join("teams").join("loop");
    let config_path = teams_dir.join("config.json");
    let shipped = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|contents| serde_json::from_str::<Value>(&contents).ok())
        .is_some_and(|config| {
            config["name"] == "loop"
                && config["description"]
                    .as_str()
                    .is_some_and(|d| d.starts_with("great.sh Loop"))
        });
    if !shipped {
        return Ok(false);
    }
    std::fs::remove_file(&config_path)
        .with_context(|| format!("failed to remove {}", config_path.display()))?;
    // remove_dir refuses a directory that is not empty, which is the intent.
    let _ = std::fs::remove_dir(&teams_dir);
    Ok(true)
}

/// Remove great-loop hook entries from settings.json (used during migration and uninstall).
fn remove_hooks_from_settings(settings_path: &std::path::Path) -> Result<bool> {
    if !settings_path.exists() {
        return Ok(false);
    }

    let contents =
        std::fs::read_to_string(settings_path).context("failed to read settings.json")?;
    let mut val: serde_json::Value = match serde_json::from_str(&contents) {
        Ok(v) => v,
        Err(_) => return Ok(false),
    };

    let mut modified = false;
    if let Some(obj) = val.as_object_mut() {
        modified = remove_hooks_from_value(obj);
        if modified {
            write_settings(settings_path, &val)?;
        }
    }

    Ok(modified)
}

/// Clean up CLAUDE.md if it was installed by the legacy great.sh Loop installer.
fn migrate_claude_md(claude_dir: &std::path::Path) -> Result<()> {
    let claude_md_path = claude_dir.join("CLAUDE.md");
    if !claude_md_path.exists() {
        return Ok(());
    }

    let contents =
        std::fs::read_to_string(&claude_md_path).context("failed to read ~/.claude/CLAUDE.md")?;

    if contents.trim() == LEGACY_CLAUDE_MD.trim() {
        std::fs::remove_file(&claude_md_path)
            .context("failed to remove legacy ~/.claude/CLAUDE.md")?;
        output::success("Removed legacy ~/.claude/CLAUDE.md (great.sh Loop content only)");
    } else if contents.contains("great.sh Loop") {
        println!();
        output::warning(
            "~/.claude/CLAUDE.md contains custom content alongside great.sh Loop instructions.",
        );
        output::info("  Please remove the great.sh Loop section manually.");
    }

    Ok(())
}

/// Returns whether any legacy (pre-plugin) files exist.
fn has_legacy_install(claude_dir: &std::path::Path) -> bool {
    claude_dir.join("agents").join("nightingale.md").exists()
        || claude_dir.join("commands").join("loop.md").exists()
        || claude_dir
            .join("hooks")
            .join("great-loop")
            .join("update-state.sh")
            .exists()
        || claude_dir
            .join("plugins")
            .join(PLUGIN_NAME)
            .join("teams-config.json")
            .exists()
}

/// Run a `claude` CLI command, returning its stdout on success.
fn run_claude_cmd(args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("claude")
        .args(args)
        .output()
        .context("failed to run `claude` CLI — is Claude Code installed? https://docs.anthropic.com/en/docs/claude-code")?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        bail!(
            "`claude {}` failed (exit {}): {}",
            args.join(" "),
            output.status,
            if stderr.is_empty() { &stdout } else { &stderr }
        );
    }

    Ok(stdout)
}

/// Claude Code's plugin state directory (`~/.claude/plugins/`).
fn plugins_state_dir() -> Option<std::path::PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("plugins"))
}

/// Name under which our marketplace is registered with Claude Code, if it is.
///
/// Reads `known_marketplaces.json` from `~/.claude/plugins/`.
fn registered_marketplace() -> Option<String> {
    registered_marketplace_in(&plugins_state_dir()?)
}

/// Path-injectable core of [`registered_marketplace`], for testing against
/// a fixture directory. The registry shape is
/// `{"<name>": {"source": {"source": "github", "repo": "owner/repo"}, ...}}`.
fn registered_marketplace_in(plugins_dir: &Path) -> Option<String> {
    let known = plugins_dir.join("known_marketplaces.json");
    let contents = std::fs::read_to_string(known).ok()?;
    let val: Value = serde_json::from_str(&contents).ok()?;
    let map = val.as_object()?;
    if map.contains_key(MARKETPLACE_NAME) {
        return Some(MARKETPLACE_NAME.to_string());
    }
    map.iter()
        .find(|(_, m)| m.pointer("/source/repo").and_then(|r| r.as_str()) == Some(MARKETPLACE_REPO))
        .map(|(name, _)| name.clone())
}

/// One installation of the plugin, from Claude Code's plugin registry.
#[derive(Debug, PartialEq, Eq)]
struct InstalledPlugin {
    /// Registry key, `<plugin>@<marketplace>`.
    id: String,
    path: PathBuf,
    version: Option<semver::Version>,
    /// Installed for the user, rather than for a single project.
    user_scope: bool,
}

impl InstalledPlugin {
    fn version_label(&self) -> String {
        match &self.version {
            Some(v) => v.to_string(),
            None => "unknown version".to_string(),
        }
    }
}

/// Look up the plugin in Claude Code's plugin registry
/// (`installed_plugins.json` under `~/.claude/plugins/`).
fn installed_plugin() -> Option<InstalledPlugin> {
    installed_plugin_in(&plugins_state_dir()?)
}

/// Path-injectable core of [`installed_plugin`], for testing against a
/// fixture directory. The registry is the v2 schema:
/// `{"plugins": {"<plugin>@<marketplace>": [{"installPath": ...}, ...]}}`.
/// Prefers a user-scope installation, then the most recent entry.
fn installed_plugin_in(plugins_dir: &Path) -> Option<InstalledPlugin> {
    let contents = std::fs::read_to_string(plugins_dir.join("installed_plugins.json")).ok()?;
    let val: Value = serde_json::from_str(&contents).ok()?;
    let plugins = val.get("plugins")?.as_object()?;
    let (id, entries) = plugins
        .get_key_value(&format!("{PLUGIN_NAME}@{MARKETPLACE_NAME}"))
        .or_else(|| {
            // Fallback: the plugin may be registered under a differently-named
            // marketplace (e.g. a locally-added marketplace).
            plugins
                .iter()
                .find(|(key, _)| key.split('@').next() == Some(PLUGIN_NAME))
        })?;
    entries
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let field = |name: &str| entry.get(name).and_then(|v| v.as_str());
            Some(InstalledPlugin {
                id: id.clone(),
                path: PathBuf::from(field("installPath")?),
                version: field("version").and_then(|v| semver::Version::parse(v).ok()),
                user_scope: field("scope").is_none_or(|scope| scope == "user"),
            })
        })
        .max_by_key(|plugin| plugin.user_scope)
}

/// Version of the plugin this CLI was built with.
fn shipped_plugin_version() -> Result<semver::Version> {
    let manifest: Value =
        serde_json::from_str(PLUGIN_MANIFEST).context("embedded plugin.json is not valid JSON")?;
    manifest["version"]
        .as_str()
        .context("embedded plugin.json has no version")?
        .parse()
        .context("embedded plugin.json version is not semver")
}

/// Fetch the latest marketplace listing and update the plugin from it.
fn update_plugin(id: &str) -> Result<()> {
    if let Some((_, marketplace)) = id.split_once('@') {
        run_claude_cmd(&["plugin", "marketplace", "update", marketplace])?;
    }
    run_claude_cmd(&["plugin", "update", id])?;
    Ok(())
}

/// Bring the plugin to the latest version: install it if it is missing or
/// `force` is set, update it otherwise.
fn install_or_update_plugin(marketplace: &str, force: bool) -> Result<()> {
    let spec = format!("{PLUGIN_NAME}@{marketplace}");
    // A project-scope installation does not cover the user's other projects.
    let current = installed_plugin().filter(|plugin| plugin.user_scope);

    let Some(current) = current else {
        output::info("Installing plugin via claude CLI...");
        run_claude_cmd(&["plugin", "install", &spec])?;
        output::success("Plugin installed via claude plugin install");
        return Ok(());
    };

    if force {
        output::info("(--force: reinstalling plugin)");
        // Offline, the reinstall falls back to the listing already on disk.
        if let Err(e) = run_claude_cmd(&["plugin", "marketplace", "update", marketplace]) {
            output::warning(&format!("Could not refresh the marketplace: {e}"));
        }
        run_claude_cmd(&["plugin", "uninstall", &current.id])?;
        run_claude_cmd(&["plugin", "install", &spec])?;
        output::success("Plugin reinstalled");
        return Ok(());
    }

    let shipped = shipped_plugin_version()?;
    let is_outdated = |plugin: &InstalledPlugin| plugin.version.as_ref() < Some(&shipped);

    output::info("Checking for plugin updates...");
    if let Err(e) = update_plugin(&current.id) {
        if is_outdated(&current) {
            return Err(e.context(format!(
                "failed to update the plugin from {} to {}",
                current.version_label(),
                shipped
            )));
        }
        output::warning(&format!("Could not check for plugin updates: {e}"));
        return Ok(());
    }

    let updated = installed_plugin()
        .filter(|plugin| plugin.user_scope)
        .context("the plugin is missing from Claude Code's registry after the update")?;
    if is_outdated(&updated) {
        output::warning(&format!(
            "Plugin is still {}, but this CLI ships {}. Try: great loop install --force",
            updated.version_label(),
            shipped
        ));
    } else if updated.version == current.version {
        output::success(&format!("Plugin up to date ({})", updated.version_label()));
    } else {
        output::success(&format!(
            "Plugin updated ({} -> {}); restart Claude Code to load it",
            current.version_label(),
            updated.version_label()
        ));
    }
    Ok(())
}

/// Check that the plugin's hooks.json has the shape Claude Code loads, and
/// that every bundled script it runs exists and is executable.
fn check_hooks_config(plugin_dir: &Path) -> std::result::Result<(), String> {
    let path = plugin_dir.join("hooks").join("hooks.json");
    let contents = std::fs::read_to_string(&path).map_err(|e| format!("cannot read: {e}"))?;
    let config: Value =
        serde_json::from_str(&contents).map_err(|e| format!("not valid JSON: {e}"))?;
    let events = config
        .get("hooks")
        .and_then(|h| h.as_object())
        .filter(|events| !events.is_empty())
        .ok_or("no events under a top-level \"hooks\" key")?;

    for (event, groups) in events {
        let handlers: Option<Vec<&Value>> = groups.as_array().and_then(|groups| {
            groups
                .iter()
                .map(|group| group.get("hooks").and_then(|h| h.as_array()))
                .collect::<Option<Vec<_>>>()
                .map(|lists| lists.into_iter().flatten().collect())
        });
        let handlers = handlers.ok_or_else(|| format!("{event}: malformed matcher groups"))?;
        for handler in handlers {
            if handler["type"] != "command" {
                continue;
            }
            let command = handler["command"]
                .as_str()
                .ok_or_else(|| format!("{event}: hook has no command"))?;
            if let Some(script) = bundled_script(command) {
                if !is_executable_file(&plugin_dir.join(script)) {
                    return Err(format!("{event}: {script} is missing or not executable"));
                }
            }
        }
    }
    Ok(())
}

/// The plugin-relative path of the script a hook command runs, if it runs one
/// from the plugin: `"${CLAUDE_PLUGIN_ROOT}/scripts/x.sh" arg` -> `scripts/x.sh`.
fn bundled_script(command: &str) -> Option<&str> {
    let (rest, end): (&str, fn(char) -> bool) = match command.strip_prefix('"') {
        Some(quoted) => (quoted, |c| c == '"'),
        None => (command, char::is_whitespace),
    };
    rest.strip_prefix("${CLAUDE_PLUGIN_ROOT}/")?
        .split(end)
        .next()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

/// Install the great.sh Loop via `claude plugin` CLI commands.
fn run_install(project: bool, force: bool, _non_interactive: bool) -> Result<()> {
    let home = dirs::home_dir().context("could not determine home directory — is $HOME set?")?;
    let claude_dir = home.join(".claude");

    output::header("great.sh Loop — Installing plugin");
    println!();

    // --- Phase 1: Detect and migrate legacy install ---
    let migration = migrate_legacy_install(&claude_dir)?;
    if migration.migrated {
        migrate_claude_md(&claude_dir)?;
        println!();
    }

    // --- Phase 2: Install plugin via claude CLI ---

    // Check that `claude` is on PATH
    if std::process::Command::new("claude")
        .arg("--version")
        .output()
        .is_err()
    {
        bail!("claude CLI not found — install Claude Code first: https://docs.anthropic.com/en/docs/claude-code");
    }

    // 2a: Register marketplace (idempotent)
    let marketplace = match registered_marketplace() {
        Some(name) => {
            output::success("Marketplace already registered");
            name
        }
        None => {
            output::info(&format!("Registering marketplace {}...", MARKETPLACE_REPO));
            run_claude_cmd(&["plugin", "marketplace", "add", MARKETPLACE_REPO])?;
            output::success("Marketplace registered");
            MARKETPLACE_NAME.to_string()
        }
    };

    // 2b: Install, update or reinstall the plugin
    install_or_update_plugin(&marketplace, force)?;

    // --- Phase 3: Side-effects outside plugin ---
    if remove_shipped_teams_config(&claude_dir)? {
        output::success("Removed unused ~/.claude/teams/loop/config.json");
    }
    configure_settings(&claude_dir.join("settings.json"))?;

    // Project working state
    if project {
        println!();
        output::header("Setting up project working state");

        let task_dirs = ["backlog", "ready", "in-progress", "done", "reports"];
        for dir in &task_dirs {
            let path = std::path::Path::new(".tasks").join(dir);
            std::fs::create_dir_all(&path)
                .with_context(|| format!("failed to create .tasks/{}/", dir))?;
        }

        // Write observer template
        let template_path = std::path::Path::new(".tasks/reports/.template.md");
        std::fs::write(template_path, OBSERVER_TEMPLATE)
            .context("failed to write .tasks/reports/.template.md")?;

        // Append to .gitignore if needed
        let gitignore_path = std::path::Path::new(".gitignore");
        let needs_entry = if gitignore_path.exists() {
            let contents =
                std::fs::read_to_string(gitignore_path).context("failed to read .gitignore")?;
            !contents.contains(".tasks/")
        } else {
            true
        };

        if needs_entry {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(gitignore_path)
                .context("failed to open .gitignore for appending")?;
            use std::io::Write;
            writeln!(file)?;
            writeln!(file, "# great.sh Loop working state")?;
            writeln!(file, ".tasks/")?;
        }

        output::success(".tasks/ created, .gitignore updated");
    }

    // Summary
    println!();
    output::header("great.sh Loop installed!");
    println!();
    output::info("Roles: builder, verifier, reviewer + optional scout");
    output::info("Model: inherits your session model");
    println!();
    if project {
        output::info("Usage: claude -> /great:loop [task description]");
    } else {
        output::info("Next: great loop install --project  (in your repo)");
    }

    Ok(())
}

/// Point settings.json at `great statusline` and drop legacy hook entries,
/// without touching anything the user has set.
fn configure_settings(settings_path: &Path) -> Result<()> {
    if !settings_path.exists() {
        let settings = serde_json::json!({ "statusLine": statusline_value() });
        write_settings(settings_path, &settings)?;
        output::success("statusLine -> ~/.claude/settings.json");
        return Ok(());
    }

    let contents =
        std::fs::read_to_string(settings_path).context("failed to read ~/.claude/settings.json")?;
    let Ok(mut settings) = serde_json::from_str::<Value>(&contents) else {
        output::warning("settings.json is not valid JSON; statusLine not configured");
        return Ok(());
    };
    note_agent_teams_env(&settings);
    note_old_permissions(&settings);

    if !merge_loop_settings(&mut settings) {
        output::success("Nothing to change in ~/.claude/settings.json");
        return Ok(());
    }

    // The rename in write_settings would succeed on a read-only file, so a
    // user who locked theirs has to be asked first.
    let readonly = std::fs::metadata(settings_path)
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);
    if readonly {
        output::warning("settings.json is read-only \u{2014} statusLine not configured.");
        output::info("  Fix: chmod u+w ~/.claude/settings.json && great loop install");
        return Ok(());
    }

    write_settings(settings_path, &settings)?;
    output::success("Settings updated in ~/.claude/settings.json");
    Ok(())
}

/// Show the installation status of the great.sh Loop.
fn run_status() -> Result<()> {
    let home = dirs::home_dir().context("could not determine home directory — is $HOME set?")?;
    let claude_dir = home.join(".claude");

    output::header("great.sh Loop — Status");
    println!();

    // Resolve the managed install path from Claude Code's plugin registry
    let ready = match installed_plugin() {
        Some(plugin) => report_plugin_status(&plugin)?,
        None => {
            output::error("Plugin: not installed (not found in Claude Code's plugin registry)");
            false
        }
    };

    let settings_path = claude_dir.join("settings.json");
    let contents = std::fs::read_to_string(&settings_path).unwrap_or_default();
    let settings: Value = serde_json::from_str(&contents).unwrap_or_default();
    match settings
        .pointer("/statusLine/command")
        .and_then(|c| c.as_str())
    {
        Some(command) if command.starts_with(STATUSLINE_COMMAND) => {
            output::success("Statusline: configured in settings.json");
        }
        Some(_) => output::info("Statusline: settings.json uses a custom command"),
        None => output::warning("Statusline: not configured in settings.json"),
    }
    note_agent_teams_env(&settings);
    if contents.contains("great-loop/update-state.sh") {
        output::warning("Legacy hooks detected in settings.json (run install to migrate)");
    }

    // Check for jq (required by hook script)
    match std::process::Command::new("jq").arg("--version").output() {
        Ok(output_result) if output_result.status.success() => {
            output::success("jq: available");
        }
        _ => {
            output::warning("jq: not found (required for statusline hook handler)");
        }
    }

    // Legacy detection
    if has_legacy_install(&claude_dir) {
        println!();
        output::warning("Legacy great.sh Loop files detected in ~/.claude/");
        output::info("  Run: great loop install --force  (to migrate to plugin format)");
    }

    // Check project state
    println!();
    let tasks_exists = std::path::Path::new(".tasks").exists();
    if tasks_exists {
        output::success("Project state: .tasks/ found in current directory");
    } else {
        output::info("Project state: no .tasks/ in current directory");
        output::info("  Run: great loop install --project");
    }

    // Overall verdict
    println!();
    if ready {
        output::success("great.sh Loop is installed and ready.");
    } else {
        output::info("Run: great loop install");
    }

    Ok(())
}

/// Report on an installed plugin's version and components. Returns whether
/// everything the loop needs is in place.
fn report_plugin_status(plugin: &InstalledPlugin) -> Result<bool> {
    let dir = &plugin.path;
    let shipped = shipped_plugin_version()?;
    output::success(&format!(
        "Plugin installed: {} ({})",
        dir.display(),
        plugin.version_label()
    ));
    if plugin.version.as_ref() < Some(&shipped) {
        output::warning(&format!(
            "Plugin is older than this CLI ships ({shipped}). Run: great loop install"
        ));
    }

    let agents_ok = ROLE_NAMES
        .iter()
        .all(|name| dir.join("agents").join(format!("{}.md", name)).exists());
    if agents_ok {
        output::success("Role agents: installed");
    } else {
        output::error("Role agents: missing from plugin");
    }

    let skills_ok = dir.join("skills").join("loop").join("SKILL.md").exists();
    if skills_ok {
        output::success("Plugin skills: installed");
    } else {
        output::error("Plugin skills: missing from plugin");
    }

    let hooks_ok = match check_hooks_config(dir) {
        Ok(()) => {
            output::success("Hooks: valid");
            true
        }
        Err(reason) => {
            output::error(&format!("Hooks: hooks/hooks.json will not load: {reason}"));
            false
        }
    };

    Ok(agents_ok && skills_ok && hooks_ok)
}

/// Remove the great.sh Loop plugin and side-effects from `~/.claude/`.
fn run_uninstall() -> Result<()> {
    let home = dirs::home_dir().context("could not determine home directory — is $HOME set?")?;
    let claude_dir = home.join(".claude");

    output::header("great.sh Loop — Uninstalling");
    println!();

    let mut removed = 0;

    // Uninstall via claude CLI if available and plugin is installed
    if let Some(plugin) = installed_plugin() {
        match run_claude_cmd(&["plugin", "uninstall", &plugin.id]) {
            Ok(_) => {
                output::success("Plugin uninstalled via claude plugin uninstall");
                removed += 1;
            }
            Err(e) => {
                output::warning(&format!("claude plugin uninstall failed: {}", e));
                // Fall back to manual removal
                let plugin_dir = claude_dir.join("plugins").join("great");
                if plugin_dir.exists() {
                    std::fs::remove_dir_all(&plugin_dir)
                        .context("failed to remove ~/.claude/plugins/great/")?;
                    output::success("Removed plugin directory ~/.claude/plugins/great/");
                    removed += 1;
                }
            }
        }
    } else {
        // Plugin not registered — clean up files manually if they exist
        let plugin_dir = claude_dir.join("plugins").join("great");
        if plugin_dir.exists() {
            std::fs::remove_dir_all(&plugin_dir)
                .context("failed to remove ~/.claude/plugins/great/")?;
            output::success("Removed plugin directory ~/.claude/plugins/great/");
            removed += 1;
        }
    }

    if remove_shipped_teams_config(&claude_dir)? {
        output::success("Removed ~/.claude/teams/loop/config.json");
        removed += 1;
    }

    // Also clean up legacy files. The command names are generic, so they are
    // only ours when something else shows a legacy install.
    let mut legacy_removed = 0;
    if has_legacy_install(&claude_dir) {
        let files = LEGACY_AGENT_NAMES
            .iter()
            .map(|name| claude_dir.join("agents").join(format!("{}.md", name)))
            .chain(
                SKILL_NAMES
                    .iter()
                    .map(|name| claude_dir.join("commands").join(format!("{}.md", name))),
            );
        for path in files.filter(|path| path.exists()) {
            std::fs::remove_file(&path)
                .with_context(|| format!("failed to remove {}", path.display()))?;
            legacy_removed += 1;
        }
    }
    let legacy_hooks_dir = claude_dir.join("hooks").join("great-loop");
    if legacy_hooks_dir.exists() {
        std::fs::remove_dir_all(&legacy_hooks_dir)
            .context("failed to remove ~/.claude/hooks/great-loop/")?;
        legacy_removed += 1;
    }
    if legacy_removed > 0 {
        output::success(&format!("Removed {} legacy files", legacy_removed));
        removed += legacy_removed;
    }

    // Clean settings.json: leftover hooks, and the statusLine if it is ours
    let settings_path = claude_dir.join("settings.json");
    if settings_path.exists() {
        let contents =
            std::fs::read_to_string(&settings_path).context("failed to read settings.json")?;
        if let Ok(mut settings) = serde_json::from_str::<Value>(&contents) {
            note_agent_teams_env(&settings);
            if let Some(obj) = settings.as_object_mut() {
                let mut modified = remove_hooks_from_value(obj);
                if obj.get("statusLine").is_some_and(is_shipped_statusline) {
                    obj.remove("statusLine");
                    modified = true;
                }
                if modified {
                    write_settings(&settings_path, &settings)?;
                    output::success("Cleaned great.sh Loop entries from settings.json");
                }
            }
        }
    }

    // CLAUDE.md cleanup
    migrate_claude_md(&claude_dir)?;

    println!();
    if removed > 0 {
        output::success("great.sh Loop uninstalled.");
    } else {
        output::info("great.sh Loop was not installed.");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_observer_template_not_empty() {
        assert!(!OBSERVER_TEMPLATE.is_empty());
        assert!(OBSERVER_TEMPLATE.contains("Observer Report"));
    }

    #[test]
    fn test_statusline_value_has_type_command() {
        let val = super::statusline_value();
        let obj = val.as_object().expect("statusline_value must be an object");
        assert_eq!(
            obj.get("type").and_then(|v| v.as_str()),
            Some("command"),
            "statusLine must contain \"type\": \"command\""
        );
        assert_eq!(
            obj.get("command").and_then(|v| v.as_str()),
            Some("great statusline"),
            "statusLine must contain \"command\": \"great statusline\""
        );
    }

    #[test]
    fn test_install_variant_has_force_flag() {
        use clap::Parser;

        #[derive(clap::Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: super::LoopCommand,
        }

        let cli = TestCli::parse_from(["test", "install", "--force"]);
        match cli.cmd {
            super::LoopCommand::Install { force, project } => {
                assert!(force, "--force should be true");
                assert!(!project, "--project should default to false");
            }
            _ => panic!("expected Install variant"),
        }

        let cli2 = TestCli::parse_from(["test", "install"]);
        match cli2.cmd {
            super::LoopCommand::Install { force, .. } => {
                assert!(!force, "--force should default to false");
            }
            _ => panic!("expected Install variant"),
        }
    }

    /// Every current role agent file exists and contains no "Architecton".
    #[test]
    fn test_role_agent_files_exist_without_architecton() {
        for name in ROLE_NAMES {
            let full_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("loop/agents")
                .join(format!("{}.md", name));
            assert!(
                full_path.exists(),
                "Role agent file must exist: loop/agents/{}.md",
                name
            );
            let content = std::fs::read_to_string(&full_path).unwrap();
            assert!(
                !content.contains("Architecton"),
                "Agent '{}' must not contain 'Architecton' — use 'great.sh Loop'",
                name
            );
        }
    }

    /// Retired persona agent files must not ship in the plugin.
    #[test]
    fn test_retired_persona_files_removed() {
        for name in LEGACY_AGENT_NAMES {
            let full_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("loop/agents")
                .join(format!("{}.md", name));
            assert!(
                !full_path.exists(),
                "Retired persona file must not exist: loop/agents/{}.md",
                name
            );
        }
    }

    /// Validate that no skill markdown files contain "Architecton".
    #[test]
    fn test_no_architecton_in_skill_files() {
        for name in SKILL_NAMES {
            let full_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("loop/skills")
                .join(name)
                .join("SKILL.md");
            if full_path.exists() {
                let content = std::fs::read_to_string(&full_path).unwrap();
                assert!(
                    !content.contains("Architecton"),
                    "Skill '{}' must not contain 'Architecton' — use 'great.sh Loop'",
                    name
                );
            }
        }
    }

    /// Regression: registry files live under ~/.claude/plugins/, in the v2
    /// schema — exercise parsing against an on-disk fixture matching the
    /// real layout (the original detection read the wrong paths entirely).
    #[test]
    fn test_installed_plugin_path_v2_registry() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("installed_plugins.json"),
            r#"{
              "version": 2,
              "plugins": {
                "other@somewhere": [
                  {"scope": "user", "installPath": "/home/u/.claude/plugins/cache/somewhere/other/1.0.0", "version": "1.0.0"}
                ],
                "great@great-sh": [
                  {"scope": "user", "installPath": "/home/u/.claude/plugins/cache/great-sh/great/0.1.0", "version": "0.1.0"},
                  {"scope": "user", "installPath": "/home/u/.claude/plugins/cache/great-sh/great/0.2.0", "version": "0.2.0"}
                ]
              }
            }"#,
        )
        .unwrap();

        let plugin = installed_plugin_in(dir.path()).expect("plugin should be found");
        assert_eq!(plugin.id, "great@great-sh");
        assert_eq!(
            plugin.path,
            Path::new("/home/u/.claude/plugins/cache/great-sh/great/0.2.0"),
            "must pick the most recent install entry"
        );
        assert_eq!(plugin.version, Some(semver::Version::new(0, 2, 0)));
        assert!(plugin.user_scope);
    }

    #[test]
    fn test_installed_plugin_prefers_user_scope() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("installed_plugins.json"),
            r#"{"version": 2, "plugins": {"great@local": [
                {"scope": "user", "installPath": "/user", "version": "0.4.0"},
                {"scope": "project", "projectPath": "/p", "installPath": "/project", "version": "abc123"}
            ]}}"#,
        )
        .unwrap();
        let plugin = installed_plugin_in(dir.path()).unwrap();
        assert_eq!(plugin.id, "great@local");
        assert_eq!(plugin.path, Path::new("/user"));
    }

    #[test]
    fn test_installed_plugin_path_absent_or_unrelated() {
        let dir = tempfile::TempDir::new().unwrap();
        // No registry file at all
        assert!(super::installed_plugin_in(dir.path()).is_none());

        // Registry exists but only contains a plugin whose name merely
        // CONTAINS "great" — the old substring check false-positived here.
        std::fs::write(
            dir.path().join("installed_plugins.json"),
            r#"{"version": 2, "plugins": {"greatest-hits@other": [
                {"scope": "user", "installPath": "/x", "version": "1.0.0"}
            ]}}"#,
        )
        .unwrap();
        assert!(
            super::installed_plugin_in(dir.path()).is_none(),
            "unrelated plugin names must not match"
        );
    }

    #[test]
    fn test_marketplace_registered_by_name_or_repo() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(registered_marketplace_in(dir.path()), None);

        // Registered under the canonical name
        std::fs::write(
            dir.path().join("known_marketplaces.json"),
            r#"{"great-sh": {"source": {"source": "github", "repo": "superstruct/great.sh"}}}"#,
        )
        .unwrap();
        assert_eq!(
            registered_marketplace_in(dir.path()).as_deref(),
            Some("great-sh")
        );

        // Registered under a different name but the right repo
        std::fs::write(
            dir.path().join("known_marketplaces.json"),
            r#"{"my-fork": {"source": {"source": "github", "repo": "superstruct/great.sh"}}}"#,
        )
        .unwrap();
        assert_eq!(
            registered_marketplace_in(dir.path()).as_deref(),
            Some("my-fork")
        );

        // Unrelated marketplaces only
        std::fs::write(
            dir.path().join("known_marketplaces.json"),
            r#"{"podero": {"source": {"source": "github", "repo": "team-podero/claude-plugin"}}}"#,
        )
        .unwrap();
        assert_eq!(registered_marketplace_in(dir.path()), None);
    }

    #[test]
    fn test_hook_removal_keeps_the_users_own_handlers() {
        let ours = serde_json::json!(
            {"type": "command", "command": "~/.claude/hooks/great-loop/update-state.sh"}
        );
        let theirs = serde_json::json!({"type": "command", "command": "notify-me.sh"});
        let mut settings = serde_json::json!({"hooks": {
            "Stop": [{"matcher": "", "hooks": [ours, theirs]}],
            "SessionEnd": [{"hooks": [ours]}],
            "PreToolUse": [{"matcher": "Bash", "hooks": [theirs]}, {"matcher": "x", "hooks": []}]
        }});
        let object = settings.as_object_mut().unwrap();
        assert!(super::remove_hooks_from_value(object));
        assert_eq!(
            settings,
            serde_json::json!({"hooks": {
                "Stop": [{"matcher": "", "hooks": [theirs]}],
                "PreToolUse": [
                    {"matcher": "Bash", "hooks": [theirs]},
                    {"matcher": "x", "hooks": []}
                ]
            }})
        );
        let object = settings.as_object_mut().unwrap();
        assert!(!super::remove_hooks_from_value(object));
    }

    #[test]
    fn test_has_legacy_install_empty() {
        let dir = tempfile::TempDir::new().unwrap();
        let claude_dir = dir.path().join(".claude");
        assert!(!super::has_legacy_install(&claude_dir));
    }

    #[test]
    fn test_has_legacy_install_with_agents() {
        let dir = tempfile::TempDir::new().unwrap();
        let claude_dir = dir.path().join(".claude");
        let agents_dir = claude_dir.join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(agents_dir.join("nightingale.md"), "test").unwrap();
        assert!(super::has_legacy_install(&claude_dir));
    }

    #[test]
    fn test_has_legacy_install_with_commands() {
        let dir = tempfile::TempDir::new().unwrap();
        let claude_dir = dir.path().join(".claude");
        let commands_dir = claude_dir.join("commands");
        std::fs::create_dir_all(&commands_dir).unwrap();
        std::fs::write(commands_dir.join("loop.md"), "test").unwrap();
        assert!(super::has_legacy_install(&claude_dir));
    }

    fn legacy_hooks() -> Value {
        serde_json::json!({
            "SubagentStop": [{
                "matcher": "",
                "hooks": [{"type": "command", "command": "~/.claude/hooks/great-loop/update-state.sh"}]
            }]
        })
    }

    #[test]
    fn test_merge_adds_statusline_and_removes_legacy_hooks_only() {
        let mut settings = serde_json::json!({
            "hooks": legacy_hooks(),
            "env": {"SOME_KEY": "value"},
            "customKey": "user value"
        });
        assert!(merge_loop_settings(&mut settings));
        assert_eq!(
            settings,
            serde_json::json!({
                "env": {"SOME_KEY": "value"},
                "customKey": "user value",
                "statusLine": statusline_value()
            })
        );
        assert!(!merge_loop_settings(&mut settings), "second run is a no-op");
    }

    #[test]
    fn test_merge_upgrades_only_statuslines_we_shipped() {
        for shipped in [
            serde_json::json!({"command": "great statusline"}),
            serde_json::json!({"type": "command", "command": "great statusline"}),
        ] {
            let mut settings = serde_json::json!({ "statusLine": shipped });
            assert!(merge_loop_settings(&mut settings));
            assert_eq!(settings["statusLine"], statusline_value());
        }

        for custom in [
            serde_json::json!({"type": "command", "command": "~/.claude/statusline.sh"}),
            serde_json::json!({"command": "~/.claude/statusline.sh"}),
            serde_json::json!({"type": "command", "command": "great statusline --powerline"}),
            serde_json::json!({"type": "command", "command": "great statusline", "padding": 2}),
            serde_json::json!({"type": "command", "command": "great statusline", "refreshInterval": 1}),
        ] {
            let mut settings = serde_json::json!({ "statusLine": custom });
            assert!(!merge_loop_settings(&mut settings));
            assert_eq!(settings["statusLine"], custom);
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_write_settings_keeps_mode_and_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().join("dotfiles.json");
        let link = dir.path().join("settings.json");
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        write_settings(&link, &serde_json::json!({"a": 1})).unwrap();

        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            "{\n  \"a\": 1\n}\n"
        );
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 2, "no temporary file is left behind");
    }

    #[test]
    fn test_teams_config_removed_only_when_ours() {
        let dir = tempfile::TempDir::new().unwrap();
        let teams = dir.path().join("teams/loop");
        let config = teams.join("config.json");
        let put = |contents: &str| {
            std::fs::create_dir_all(&teams).unwrap();
            std::fs::write(&config, contents).unwrap();
        };
        assert!(!remove_shipped_teams_config(dir.path()).unwrap());

        for theirs in [
            r#"{"name": "loop", "description": "My own team"}"#,
            r#"{"name": "other", "description": "great.sh Loop"}"#,
            "not json",
        ] {
            put(theirs);
            assert!(!remove_shipped_teams_config(dir.path()).unwrap());
            assert_eq!(std::fs::read_to_string(&config).unwrap(), theirs);
        }

        let ours = r#"{"name": "loop", "description": "great.sh Loop — 16-role agent team"}"#;
        put(ours);
        std::fs::write(teams.join("notes.md"), "mine").unwrap();
        assert!(remove_shipped_teams_config(dir.path()).unwrap());
        assert!(!config.exists());
        assert!(teams.join("notes.md").exists());

        std::fs::remove_file(teams.join("notes.md")).unwrap();
        put(ours);
        assert!(remove_shipped_teams_config(dir.path()).unwrap());
        assert!(!teams.exists());
        assert!(dir.path().join("teams").exists());
    }

    #[test]
    fn test_check_hooks_config() {
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("loop");
        assert_eq!(check_hooks_config(&shipped), Ok(()));

        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("hooks")).unwrap();
        let check = |config: &str| {
            std::fs::write(dir.path().join("hooks/hooks.json"), config).unwrap();
            check_hooks_config(dir.path()).unwrap_err()
        };
        // Events at the root: the shape shipped up to 0.4.0, which never loaded.
        let unwrapped = r#"{"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}"#;
        assert!(check(unwrapped).contains("top-level"));
        assert!(check(r#"{"hooks": {}}"#).contains("top-level"));
        assert!(check(r#"{"hooks": {"Stop": [{"type": "command"}]}}"#).contains("malformed"));
        assert!(check("{").contains("not valid JSON"));
        let missing = r#"{"hooks": {"Stop": [{"hooks": [
            {"type": "command", "command": "\"${CLAUDE_PLUGIN_ROOT}/scripts/a b.sh\" x"}]}]}}"#;
        assert!(check(missing).contains("scripts/a b.sh is missing"));
    }

    #[test]
    fn test_marketplace_constants() {
        assert_eq!(MARKETPLACE_REPO, "superstruct/great.sh");
        assert_eq!(PLUGIN_NAME, "great");
    }
}
