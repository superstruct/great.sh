//! The Claude Code plugin in `loop/` and the installer for it.
//!
//! Installer tests run against a throwaway HOME with a fake `claude` first on
//! PATH, so they never touch a real Claude Code installation.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use tempfile::TempDir;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read_json(path: &Path) -> Value {
    let contents = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&contents).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Frontmatter value of a Markdown component file.
fn frontmatter(path: &Path, key: &str) -> Option<String> {
    let contents = std::fs::read_to_string(path).unwrap();
    let block = contents.strip_prefix("---\n").unwrap();
    let (block, _) = block.split_once("\n---\n").unwrap();
    block
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{key}: ")))
        .map(str::to_string)
}

// --- Plugin contents ---

#[test]
fn hooks_json_loads_and_its_scripts_run() {
    let config = read_json(&repo().join("loop/hooks/hooks.json"));
    let root = config.as_object().unwrap();
    assert_eq!(
        root.keys().collect::<Vec<_>>(),
        ["hooks"],
        "Claude Code only loads events under a top-level \"hooks\" key"
    );

    let events = root["hooks"].as_object().unwrap();
    let mut names: Vec<_> = events.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "SessionEnd",
            "Stop",
            "SubagentStart",
            "SubagentStop",
            "TeammateIdle"
        ]
    );
    for (event, groups) in events {
        for group in groups.as_array().unwrap() {
            let handlers = group["hooks"].as_array().unwrap();
            assert!(!handlers.is_empty(), "{event} has no handlers");
            for handler in handlers {
                assert_eq!(handler["type"], "command");
                assert_eq!(handler["async"], true, "{event} must not block the session");
                let script = handler["command"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("\"${CLAUDE_PLUGIN_ROOT}/")
                    .and_then(|rest| rest.strip_suffix('"'))
                    .expect("the plugin path must be quoted");
                let meta = std::fs::metadata(repo().join("loop").join(script))
                    .unwrap_or_else(|e| panic!("{event} runs {script}: {e}"));
                assert!(
                    meta.is_file() && meta.permissions().mode() & 0o111 != 0,
                    "{script} must be executable"
                );
            }
        }
    }
}

#[test]
fn manifest_and_marketplace_agree() {
    let manifest = read_json(&repo().join("loop/.claude-plugin/plugin.json"));
    let marketplace = read_json(&repo().join(".claude-plugin/marketplace.json"));
    let entry = &marketplace["plugins"][0];

    assert_eq!(marketplace["name"], "great-sh");
    assert_eq!(entry["source"], "./loop");
    assert_eq!(entry["name"], manifest["name"]);
    assert_eq!(entry["description"], manifest["description"]);
    assert!(
        entry.get("version").is_none(),
        "the version belongs in plugin.json, which takes precedence"
    );
    semver::Version::parse(manifest["version"].as_str().unwrap()).unwrap();
    assert!(manifest["author"]["name"].is_string());
}

#[test]
fn read_only_roles_cannot_edit() {
    for role in ["reviewer", "scout"] {
        let path = repo().join(format!("loop/agents/{role}.md"));
        let tools = frontmatter(&path, "tools").unwrap();
        let denied = frontmatter(&path, "disallowedTools").unwrap();
        for tool in ["Write", "Edit", "NotebookEdit", "Bash"] {
            assert!(
                !tools.split(", ").any(|t| t == tool),
                "{role} allows {tool}"
            );
            assert!(
                denied.split(", ").any(|t| t == tool),
                "{role} does not deny {tool}"
            );
        }
        // `memory` would add Write and Edit back.
        assert_eq!(frontmatter(&path, "memory"), None);
    }
}

#[test]
fn roles_inherit_the_session_model() {
    for role in ["builder", "verifier", "reviewer", "scout"] {
        let path = repo().join(format!("loop/agents/{role}.md"));
        assert_eq!(frontmatter(&path, "name").as_deref(), Some(role));
        assert_eq!(frontmatter(&path, "model"), None);
    }
}

#[test]
fn deploy_runs_only_when_the_user_asks() {
    let path = repo().join("loop/skills/deploy/SKILL.md");
    assert_eq!(
        frontmatter(&path, "disable-model-invocation").as_deref(),
        Some("true")
    );
}

/// Skills and workflow only name agents and workflows that the plugin has.
#[test]
fn namespaced_references_resolve() {
    let plugin = repo().join("loop");
    let mut files = vec![plugin.join("workflows/build-cycle.js")];
    for entry in std::fs::read_dir(plugin.join("skills")).unwrap() {
        files.push(entry.unwrap().path().join("SKILL.md"));
    }
    let reference = regex::Regex::new(r"\bgreat:([a-z-]+)").unwrap();
    for file in files {
        let contents = std::fs::read_to_string(&file).unwrap();
        for capture in reference.captures_iter(&contents) {
            let name = &capture[1];
            assert!(
                plugin.join(format!("agents/{name}.md")).exists()
                    || plugin.join(format!("workflows/{name}.js")).exists()
                    || plugin.join(format!("skills/{name}/SKILL.md")).exists(),
                "{} refers to great:{name}, which does not exist",
                file.display()
            );
        }
    }
}

/// Runs the workflow script against scripted agents. Needs Node.js, which CI
/// has; without it the test is skipped on a developer machine.
#[test]
fn build_cycle_workflow_logic() {
    let output = Command::new("node")
        .arg("--test")
        .arg(repo().join("tests/fixtures/build_cycle_test.mjs"))
        .output();
    match output {
        Ok(output) => assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(e) if std::env::var_os("CI").is_none() => eprintln!("skipped, no node: {e}"),
        Err(e) => panic!("node is required in CI: {e}"),
    }
}

// --- Installer ---

/// Stands in for the `claude` CLI: logs each call, and keeps the registry
/// files that `great loop` reads the way Claude Code does.
const FAKE_CLAUDE: &str = r#"#!/usr/bin/env bash
set -eu
echo "$*" >>"$HOME/claude.log"
registry="$HOME/.claude/plugins"
installed() {
  mkdir -p "$registry"
  cat >"$registry/installed_plugins.json" <<JSON
{"version": 2, "plugins": {"great@great-sh": [
  {"scope": "user", "installPath": "$FAKE_PLUGIN_DIR", "version": "$1"}]}}
JSON
}
case "$*" in
  --version) echo "2.1.358 (Claude Code)" ;;
  "plugin marketplace add superstruct/great.sh")
    mkdir -p "$registry"
    echo '{"great-sh": {"source": {"source": "github", "repo": "superstruct/great.sh"}}}' \
      >"$registry/known_marketplaces.json" ;;
  "plugin marketplace update great-sh")
    if [[ -e "$HOME/offline" ]]; then echo "network unreachable" >&2; exit 1; fi ;;
  "plugin install great@great-sh" | "plugin update great@great-sh") installed "$FAKE_LATEST" ;;
  "plugin uninstall great@great-sh") rm "$registry/installed_plugins.json" ;;
  *) echo "unexpected: $*" >&2; exit 64 ;;
esac
"#;

struct Install {
    home: TempDir,
    latest: String,
}

struct Run {
    success: bool,
    output: String,
}

impl Install {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let claude = bin.join("claude");
        std::fs::write(&claude, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let manifest = read_json(&repo().join("loop/.claude-plugin/plugin.json"));
        Install {
            home,
            latest: manifest["version"].as_str().unwrap().to_string(),
        }
    }

    fn claude_dir(&self) -> PathBuf {
        self.home.path().join(".claude")
    }

    fn settings_path(&self) -> PathBuf {
        self.claude_dir().join("settings.json")
    }

    fn settings(&self) -> Value {
        read_json(&self.settings_path())
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.claude_dir().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn register(&self, version: &str) {
        self.write(
            "plugins/known_marketplaces.json",
            r#"{"great-sh": {"source": {"source": "github", "repo": "superstruct/great.sh"}}}"#,
        );
        let registry = json!({"version": 2, "plugins": {"great@great-sh": [
            {"scope": "user", "installPath": repo().join("loop"), "version": version}
        ]}});
        self.write("plugins/installed_plugins.json", &registry.to_string());
    }

    fn great(&self, args: &[&str]) -> Run {
        let mut path = std::ffi::OsString::from(self.home.path().join("bin"));
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let output = assert_cmd::cargo::cargo_bin_cmd!("great")
            .arg("loop")
            .args(args)
            .current_dir(self.home.path())
            .env("HOME", self.home.path())
            .env("PATH", path)
            .env("FAKE_LATEST", &self.latest)
            .env("FAKE_PLUGIN_DIR", repo().join("loop"))
            .output()
            .unwrap();
        Run {
            success: output.status.success(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }

    /// Runs a command that must succeed, and returns its output.
    fn ok(&self, args: &[&str]) -> String {
        let run = self.great(args);
        assert!(run.success, "{}", run.output);
        run.output
    }

    /// `claude` calls that change something, in order.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.home.path().join("claude.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "--version")
            .map(str::to_string)
            .collect()
    }
}

fn shipped_statusline() -> Value {
    json!({"type": "command", "command": "great statusline", "refreshInterval": 5})
}

#[test]
fn fresh_install_writes_only_the_statusline() {
    let i = Install::new();
    i.ok(&["install"]);
    assert_eq!(
        i.calls(),
        [
            "plugin marketplace add superstruct/great.sh",
            "plugin install great@great-sh"
        ]
    );
    // No permissions, no environment variables, no hooks.
    assert_eq!(i.settings(), json!({"statusLine": shipped_statusline()}));
    assert!(!i.claude_dir().join("teams").exists());

    let status = i.ok(&["status"]);
    assert!(status.contains("installed and ready"), "{status}");
    assert!(status.contains("Hooks: valid"), "{status}");
}

#[test]
fn outdated_plugin_is_updated() {
    let i = Install::new();
    i.register("0.4.0");
    let status = i.ok(&["status"]);
    assert!(status.contains("older than this CLI ships"), "{status}");

    let output = i.ok(&["install"]);
    assert_eq!(
        i.calls(),
        [
            "plugin marketplace update great-sh",
            "plugin update great@great-sh"
        ]
    );
    let expected = format!("Plugin updated (0.4.0 -> {})", i.latest);
    assert!(output.contains(&expected), "{output}");
}

#[test]
fn offline_install_fails_only_when_outdated() {
    let i = Install::new();
    std::fs::write(i.home.path().join("offline"), "").unwrap();

    i.register(&i.latest);
    let output = i.ok(&["install"]);
    assert!(output.contains("Could not check for plugin updates"));

    i.register("0.4.0");
    let run = i.great(&["install"]);
    assert!(!run.success);
    assert!(run.output.contains("network unreachable"), "{}", run.output);
}

#[test]
fn update_that_changes_nothing_is_reported_as_such() {
    let mut i = Install::new();
    i.register(&i.latest);
    let output = i.ok(&["install"]);
    assert!(output.contains("Plugin up to date"), "{output}");

    // The marketplace still offers an old version.
    i.latest = "0.4.0".to_string();
    i.register("0.4.0");
    let output = i.ok(&["install"]);
    assert!(output.contains("Plugin is still 0.4.0"), "{output}");
}

#[test]
fn force_reinstalls() {
    let i = Install::new();
    i.register(&i.latest);
    i.ok(&["install", "--force"]);
    assert_eq!(
        i.calls(),
        [
            "plugin marketplace update great-sh",
            "plugin uninstall great@great-sh",
            "plugin install great@great-sh"
        ]
    );
}

#[test]
fn install_keeps_everything_the_user_set() {
    let i = Install::new();
    let settings = json!({
        "env": {"CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS": "1", "OTHER": "x"},
        "permissions": {"allow": ["Read"]},
        "statusLine": {"type": "command", "command": "~/.claude/statusline.sh"}
    })
    .to_string();
    i.write("settings.json", &settings);

    for command in ["install", "uninstall"] {
        let output = i.ok(&[command]);
        assert_eq!(
            output.matches("no longer needs").count(),
            1,
            "one note about the variable: {output}"
        );
        assert_eq!(
            std::fs::read_to_string(i.settings_path()).unwrap(),
            settings,
            "{command} must not rewrite the file"
        );
    }
}

#[test]
fn install_keeps_the_mode_of_settings_json() {
    let i = Install::new();
    i.write("settings.json", r#"{"customKey": 1}"#);
    let set_mode = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(i.settings_path(), permissions).unwrap();
    };

    set_mode(0o400);
    let output = i.ok(&["install"]);
    assert!(output.contains("read-only"), "{output}");
    assert_eq!(i.settings(), json!({"customKey": 1}));

    set_mode(0o600);
    i.ok(&["install"]);
    assert_eq!(
        i.settings(),
        json!({"customKey": 1, "statusLine": shipped_statusline()})
    );
    let mode = i.settings_path().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn install_leaves_invalid_settings_alone() {
    let i = Install::new();
    i.write("settings.json", "{ // comment");
    let output = i.ok(&["install"]);
    assert!(output.contains("not valid JSON"), "{output}");
    assert_eq!(
        std::fs::read_to_string(i.settings_path()).unwrap(),
        "{ // comment"
    );
}

#[test]
fn upgrade_removes_only_our_teams_config() {
    let i = Install::new();
    let config = i.claude_dir().join("teams/loop/config.json");

    let theirs = r#"{"name": "loop", "description": "mine"}"#;
    i.write("teams/loop/config.json", theirs);
    i.ok(&["install"]);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), theirs);

    i.write(
        "teams/loop/config.json",
        r#"{"name": "loop", "description": "great.sh Loop — evidence-gated agent team"}"#,
    );
    i.ok(&["install"]);
    assert!(!i.claude_dir().join("teams/loop").exists());
}

#[test]
fn uninstall_removes_what_install_added() {
    let i = Install::new();
    i.write("settings.json", r#"{"customKey": 1}"#);
    // A command of the user's that shares a name with one of our skills.
    i.write("commands/deploy.md", "mine");
    i.ok(&["install"]);
    i.ok(&["uninstall"]);
    assert_eq!(i.settings(), json!({"customKey": 1}));
    assert_eq!(i.calls().last().unwrap(), "plugin uninstall great@great-sh");
    assert!(i.claude_dir().join("commands/deploy.md").exists());
}

#[test]
fn status_reports_hooks_that_will_not_load() {
    let i = Install::new();
    let plugin = i.home.path().join("plugin");
    for dir in ["hooks", "agents", "skills/loop"] {
        std::fs::create_dir_all(plugin.join(dir)).unwrap();
    }
    for role in ["builder", "verifier", "reviewer", "scout"] {
        std::fs::write(plugin.join(format!("agents/{role}.md")), "").unwrap();
    }
    std::fs::write(plugin.join("skills/loop/SKILL.md"), "").unwrap();
    // The shape shipped up to 0.4.0, with events at the root.
    std::fs::write(
        plugin.join("hooks/hooks.json"),
        r#"{"Stop": [{"matcher": "", "hooks": [{"type": "command", "command": "true"}]}]}"#,
    )
    .unwrap();
    let registry = json!({"version": 2, "plugins": {"great@great-sh": [
        {"scope": "user", "installPath": plugin, "version": i.latest}
    ]}});
    i.write("plugins/installed_plugins.json", &registry.to_string());

    let status = i.ok(&["status"]);
    assert!(status.contains("hooks.json will not load"), "{status}");
    assert!(!status.contains("installed and ready"), "{status}");
}
