//! End-to-end tests of `apply`, `vault`, `mcp` and `doctor`.
//!
//! Each test runs `great` with an empty environment, a throwaway home and a
//! `PATH` that contains only fake installers, so nothing here can install
//! software, reach the network or read real credentials.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Sandbox {
    root: TempDir,
}

/// What a finished `great` run printed.
struct Run {
    code: Option<i32>,
    stdout: String,
    /// Both streams, for asserting on messages.
    text: String,
}

impl Run {
    fn new(output: Output) -> Self {
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        Self {
            code: output.status.code(),
            text: format!("{stdout}{stderr}"),
            stdout,
        }
    }

    #[track_caller]
    fn ok(self) -> Self {
        assert_eq!(self.code, Some(0), "{}", self.text);
        self
    }

    #[track_caller]
    fn fails(self) -> Self {
        assert_eq!(self.code, Some(1), "{}", self.text);
        self
    }

    #[track_caller]
    fn says(self, needle: &str) -> Self {
        assert!(
            self.text.contains(needle),
            "no {needle:?} in:\n{}",
            self.text
        );
        self
    }

    #[track_caller]
    fn never_says(self, needle: &str) -> Self {
        assert!(!self.text.contains(needle), "{needle:?} in:\n{}", self.text);
        self
    }
}

impl Sandbox {
    fn new(config: &str) -> Self {
        let sandbox = Self {
            root: tempfile::tempdir().unwrap(),
        };
        for dir in ["home", "bin", "project", "homebrew"] {
            fs::create_dir(sandbox.path(dir)).unwrap();
        }
        for tool in ["cat", "chmod", "cp", "mkdir", "sleep"] {
            let real = ["/bin", "/usr/bin"]
                .map(|dir| Path::new(dir).join(tool))
                .into_iter()
                .find(|p| p.exists())
                .unwrap();
            std::os::unix::fs::symlink(real, sandbox.path("bin").join(tool)).unwrap();
        }
        std::os::unix::fs::symlink("/bin/bash", sandbox.path("bin/bash")).unwrap();
        fs::write(sandbox.path("project/great.toml"), config).unwrap();
        fs::write(sandbox.path("log"), "").unwrap();
        sandbox
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    /// Put a command on `PATH` that logs its arguments, then runs `body`.
    fn fake(&self, name: &str, body: &str) -> &Self {
        write_script(
            &self.path("bin").join(name),
            &format!(
                "echo \"{name} $*\" >> '{}'\n{body}",
                self.path("log").display()
            ),
        );
        self
    }

    /// A manager whose installs succeed by creating the given command.
    fn fake_installer(&self, name: &str, provides: &str) -> &Self {
        let provided = self.path("bin").join(provides);
        self.fake(
            name,
            &format!(
                "case \"$1\" in list) exit 1;; install) \
                 echo '#!/bin/sh' > '{0}'; chmod +x '{0}';; esac",
                provided.display()
            ),
        )
    }

    /// The commands run so far.
    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap()
    }

    fn command_in(&self, dir: &str) -> Command {
        let mut command = assert_cmd::cargo::cargo_bin_cmd!("great");
        command
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", self.path("bin"))
            // Keeps a Homebrew installed on this machine out of the tests.
            .env("HOMEBREW_PREFIX", self.path("homebrew"))
            .current_dir(self.path(dir))
            .timeout(Duration::from_secs(60));
        command
    }

    fn command(&self) -> Command {
        self.command_in("project")
    }

    fn great(&self, args: &[&str]) -> Run {
        Run::new(self.command().args(args).output().unwrap())
    }

    fn mcp_json(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(self.path("project/.mcp.json")).unwrap()).unwrap()
    }

    fn write_mcp_json(&self, text: &str) {
        fs::write(self.path("project/.mcp.json"), text).unwrap();
    }

    fn is_root(&self) -> bool {
        fs::metadata(self.root.path()).unwrap().uid() == 0
    }
}

/// Create an executable script.
///
/// A separate process writes the file. If this one did, a test starting a
/// command in parallel could briefly inherit the open descriptor, and running
/// the script would then fail with "text file busy".
fn write_script(path: &Path, body: &str) {
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}

/// Whether `great` will see Ubuntu or Debian, and not WSL.
fn on_debian_like() -> bool {
    fs::read_to_string("/etc/os-release").is_ok_and(|text| {
        text.lines()
            .any(|l| matches!(l.trim(), "ID=ubuntu" | "ID=debian"))
    })
}

// ── .mcp.json ───────────────────────────────────────────────────────────

#[test]
fn apply_keeps_everything_else_in_mcp_json() {
    let sandbox =
        Sandbox::new("[mcp.new]\ncommand = \"srv\"\n\n[mcp-bridge]\npreset = \"agent\"\n");
    sandbox.write_mcp_json(
        r#"{"zeta": {"x": 1}, "mcpServers": {"web": {"type": "http", "url": "https://x", "oauth": {"clientId": "c"}}, "a": {"command": "a", "timeout": 5}}, "beta": 2}"#,
    );
    let file = sandbox.path("project/.mcp.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

    sandbox.great(&["apply", "--yes"]).ok();

    let text = fs::read_to_string(&file).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["zeta"], json!({"x": 1}));
    assert_eq!(json["beta"], 2);
    assert_eq!(json["mcpServers"]["web"]["oauth"]["clientId"], "c");
    assert_eq!(json["mcpServers"]["a"]["timeout"], 5);
    assert_eq!(json["mcpServers"]["new"], json!({"command": "srv"}));
    assert_eq!(
        json["mcpServers"]["great-bridge"]["args"],
        json!(["mcp-bridge", "--preset", "agent"])
    );
    let position = |needle: &str| text.find(needle).unwrap();
    assert!(position("zeta") < position("mcpServers") && position("mcpServers") < position("beta"));
    assert!(position("\"web\"") < position("\"a\""));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);

    // A second run has nothing to do, so it needs no confirmation either.
    sandbox.great(&["apply"]).ok().says("already in place");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn apply_refuses_to_replace_an_invalid_mcp_json() {
    for config in ["[mcp.new]\ncommand = \"srv\"\n", "[mcp-bridge]\n"] {
        let sandbox = Sandbox::new(config);
        let original = "{\"mcpServers\": {\"mine\": {\"command\": \"x\"},}}";
        sandbox.write_mcp_json(original);
        sandbox
            .great(&["apply", "--yes"])
            .fails()
            .says("not valid JSON")
            .says("left unchanged");
        let file = sandbox.path("project/.mcp.json");
        assert_eq!(fs::read_to_string(file).unwrap(), original);
    }
}

#[test]
fn apply_writes_beside_great_toml_with_the_declared_transport() {
    let sandbox = Sandbox::new(
        "[mcp.remote]\nurl = \"https://x/mcp\"\nheaders = { Authorization = \"Bearer ${TOKEN}\" }\n\
         [mcp.legacy]\ntransport = \"sse\"\nurl = \"https://x/sse\"\n",
    );
    fs::create_dir_all(sandbox.path("project/src/deep")).unwrap();
    let output = sandbox
        .command_in("project/src/deep")
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    Run::new(output).ok();

    assert!(!sandbox.path("project/src/deep/.mcp.json").exists());
    let servers = &sandbox.mcp_json()["mcpServers"];
    assert_eq!(
        servers["remote"],
        json!({"type": "http", "url": "https://x/mcp",
               "headers": {"Authorization": "Bearer ${TOKEN}"}})
    );
    assert_eq!(
        servers["legacy"],
        json!({"type": "sse", "url": "https://x/sse"})
    );
}

#[test]
fn disabled_servers_are_removed_only_if_great_wrote_them() {
    let enabled = "[mcp.ours]\ncommand = \"srv\"\n[mcp.edited]\ncommand = \"srv\"\n";
    let sandbox = Sandbox::new(enabled);
    sandbox.write_mcp_json(r#"{"mcpServers": {"theirs": {"command": "srv"}}}"#);
    sandbox.great(&["apply", "--yes"]).ok();

    let mut json = sandbox.mcp_json();
    json["mcpServers"]["edited"]["args"] = json!(["--mine"]);
    sandbox.write_mcp_json(&json.to_string());
    fs::write(
        sandbox.path("project/great.toml"),
        "[mcp.ours]\ncommand = \"srv\"\nenabled = false\n\
         [mcp.edited]\ncommand = \"srv\"\nenabled = false\n\
         [mcp.theirs]\ncommand = \"srv\"\nenabled = false\n\
         [mcp.never]\ncommand = \"srv\"\nenabled = false\n",
    )
    .unwrap();

    sandbox
        .great(&["apply", "--yes"])
        .ok()
        .says("edited is disabled in great.toml but present")
        .says("theirs is disabled in great.toml but present");
    let json = sandbox.mcp_json();
    let names: Vec<&String> = json["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["theirs", "edited"]);
}

#[test]
fn a_changed_declaration_updates_the_entry_great_wrote() {
    let sandbox = Sandbox::new("[mcp.a]\ncommand = \"old\"\n");
    sandbox.great(&["apply", "--yes"]).ok();
    fs::write(
        sandbox.path("project/great.toml"),
        "[mcp.a]\ncommand = \"new\"\n",
    )
    .unwrap();
    sandbox.great(&["apply", "--yes"]).ok();
    assert_eq!(sandbox.mcp_json()["mcpServers"]["a"]["command"], "new");
}

// ── Planning and installing ─────────────────────────────────────────────

#[test]
fn nothing_declared_means_nothing_done() {
    for config in ["", "[project]\nname = \"p\"\n"] {
        let sandbox = Sandbox::new(config);
        for tool in ["brew", "npm", "apt-get", "sudo", "curl", "cargo"] {
            sandbox.fake(tool, "exit 1");
        }
        sandbox
            .great(&["--non-interactive", "apply"])
            .ok()
            .says("already in place");
        assert_eq!(sandbox.log(), "");
    }
}

#[test]
fn apply_needs_confirmation() {
    let sandbox = Sandbox::new("[tools.cli]\nrg = \"latest\"\n");
    sandbox.fake_installer("brew", "rg");
    for args in [&["apply"][..], &["--non-interactive", "apply"]] {
        sandbox
            .great(args)
            .fails()
            .says("install 'ripgrep' with Homebrew")
            .says("--yes");
    }
    assert_eq!(sandbox.log(), "");

    sandbox
        .great(&["--non-interactive", "apply", "--yes"])
        .ok()
        .says("Apply complete");
}

#[test]
fn tools_come_from_the_package_that_provides_them() {
    let sandbox = Sandbox::new("[tools.cli]\nrg = \"latest\"\n");
    sandbox.fake_installer("brew", "rg");
    sandbox.fake("npm", "").fake("cargo", "");
    sandbox.great(&["apply", "--yes"]).ok();
    assert!(
        sandbox.log().contains("brew install --formula ripgrep\n"),
        "{}",
        sandbox.log()
    );
    assert!(!sandbox.log().contains("npm"), "{}", sandbox.log());
    assert!(!sandbox.log().contains("cargo"), "{}", sandbox.log());
}

#[test]
fn unknown_tools_stop_the_run_before_any_change() {
    let sandbox = Sandbox::new("[tools.cli]\nmystery = \"latest\"\nrg = \"latest\"\n");
    sandbox.fake_installer("brew", "rg").fake("npm", "");
    sandbox
        .great(&["apply", "--yes"])
        .fails()
        .says("'mystery' is not a tool great knows")
        .says("mystery = { manager = \"brew\", package =")
        .says("nothing was changed");
    assert_eq!(sandbox.log(), "");
}

#[test]
fn explicit_package_is_installed_as_written() {
    let sandbox = Sandbox::new(
        "[tools.cli]\nmystery = { manager = \"npm\", package = \"@scope/pkg\", version = \"1.2.3\", binary = \"myst\" }\n",
    );
    sandbox.fake_installer("npm", "myst");
    sandbox.great(&["apply", "--yes"]).ok();
    assert_eq!(sandbox.log(), "npm install -g @scope/pkg@1.2.3\n");
}

#[test]
fn failed_steps_are_summarised_and_fail_the_run() {
    let sandbox = Sandbox::new("[tools.cli]\nrg = \"latest\"\njq = \"latest\"\n");
    // brew "succeeds" for jq without providing it, and fails for ripgrep.
    sandbox.fake(
        "brew",
        "case \"$1 $3\" in 'list '*) exit 1;; 'install ripgrep') exit 7;; esac",
    );
    sandbox
        .great(&["apply", "--yes"])
        .fails()
        .says("2 steps failed")
        .says("no 'jq' command on PATH")
        .never_says("Apply complete");
}

#[test]
fn a_new_homebrew_is_used_in_the_same_run() {
    if !on_debian_like() {
        return;
    }
    // uv is not packaged by apt, so Homebrew is needed for it.
    let sandbox = Sandbox::new("[tools.cli]\nuv = \"latest\"\n");
    let prefix = sandbox.path("homebrew").display().to_string();
    let brew = format!(
        "#!/bin/sh\ncase \"$1\" in list) exit 1;; install) \
         echo '#!/bin/sh' > {prefix}/bin/uv; chmod +x {prefix}/bin/uv;; esac"
    );
    sandbox.fake("git", "").fake("dpkg", "").fake("sudo", "");
    fs::write(sandbox.path("brew.sh"), brew).unwrap();
    // What "curl" downloads is the installer script.
    sandbox.fake(
        "curl",
        &format!(
            "echo 'mkdir -p {prefix}/bin; cp {0}/brew.sh {prefix}/bin/brew; chmod +x {prefix}/bin/brew'",
            sandbox.root.path().display()
        ),
    );
    sandbox
        .great(&["--non-interactive", "apply", "--yes"])
        .ok()
        .says("Homebrew — install")
        .says("Apply complete");
    assert!(sandbox.path("homebrew/bin/uv").exists());
}

#[test]
fn a_failed_homebrew_download_is_a_failure() {
    if !on_debian_like() {
        return;
    }
    let sandbox = Sandbox::new("[tools.cli]\nuv = \"latest\"\n");
    sandbox.fake("git", "").fake("dpkg", "").fake("sudo", "");
    sandbox.fake("curl", "exit 22");
    sandbox
        .great(&["--non-interactive", "apply", "--yes"])
        .fails()
        .says("2 steps failed");
}

#[test]
fn unattended_sudo_never_prompts() {
    let sandbox = Sandbox::new("[tools.cli]\nrg = \"latest\"\n");
    if !on_debian_like() || sandbox.is_root() {
        return;
    }
    sandbox.fake("apt-get", "").fake("dpkg", "exit 1");
    // Like real sudo without cached credentials: -n fails instead of asking.
    sandbox.fake("sudo", "[ \"$1\" = -n ] && exit 1; sleep 600");
    sandbox
        .great(&["--non-interactive", "apply", "--yes"])
        .fails()
        .says("sudo may need a password");
    for line in sandbox.log().lines().filter(|l| l.starts_with("sudo")) {
        assert!(line.starts_with("sudo -n "), "{line}");
    }
}

#[test]
fn docker_is_installed_without_touching_the_docker_group() {
    let sandbox = Sandbox::new("[tools.cli]\ndocker = \"latest\"\n");
    if !on_debian_like() || sandbox.is_root() {
        return;
    }
    sandbox.fake_installer("curl", "unused");
    sandbox.fake(
        "dpkg",
        "[ \"$1\" = --print-architecture ] && echo amd64 && exit 0; exit 1",
    );
    // Swallows what is piped to tee, and runs nothing.
    sandbox.fake("sudo", "[ \"$2\" = tee ] && cat > /dev/null; exit 0");
    sandbox.fake("apt-get", "");
    let output = sandbox
        .command()
        .args(["--non-interactive", "apply", "--yes"])
        .env("USER", "someone")
        // Makes great treat this machine as plain Linux, not WSL.
        .env("DOCKER_CONTAINER", "1")
        .output()
        .unwrap();
    Run::new(output)
        .ok()
        .says("install from Docker's apt repository")
        .says("sudo usermod -aG docker someone");
    let log = sandbox.log();
    assert!(log.contains("docker-ce"), "{log}");
    assert!(!log.contains("usermod"), "{log}");
}

#[cfg(target_os = "linux")]
#[test]
fn vault_run_supplies_secrets_named_in_server_arguments() {
    let sandbox = Sandbox::new(
        "[mcp.a]\ncommand = \"srv\"\nargs = [\"--token\", \"${ARG_TOKEN}\"]\n\
         [secrets]\nprovider = \"keychain\"\n",
    );
    fake_keyring(&sandbox);
    sandbox
        .great(&["vault", "run", "--", "bash", "-c", "true"])
        .fails()
        .says("ARG_TOKEN");
    fs::write(sandbox.path("keyring/ARG_TOKEN"), SECRET).unwrap();
    sandbox
        .great(&["vault", "run", "--", "bash", "-c", "[ -n \"$ARG_TOKEN\" ]"])
        .ok()
        .never_says(SECRET);
}

#[test]
fn claude_code_is_installed_only_when_an_agent_needs_it() {
    let sandbox = Sandbox::new("[agents.codex]\nprovider = \"openai\"\n");
    sandbox.fake("curl", "exit 1");
    sandbox
        .great(&["apply", "--dry-run"])
        .ok()
        .never_says("Claude Code");
    fs::write(
        sandbox.path("project/great.toml"),
        "[agents.claude]\nprovider = \"anthropic\"\n",
    )
    .unwrap();
    sandbox
        .great(&["apply", "--dry-run"])
        .ok()
        .says("Claude Code — install");
    assert_eq!(sandbox.log(), "");
}

#[test]
fn installed_tools_missing_from_path_are_not_installed_again() {
    let sandbox = Sandbox::new("[agents.claude]\nprovider = \"anthropic\"\n");
    sandbox.fake("curl", "exit 1");
    let local_bin = sandbox.path("home/.local/bin");
    fs::create_dir_all(&local_bin).unwrap();
    write_script(&local_bin.join("claude"), "exit 0");
    sandbox
        .great(&["apply"])
        .ok()
        .says("already in place")
        .says("~/.local/bin holds installed tools but is not on your PATH");
    assert_eq!(sandbox.log(), "");
}

#[test]
fn entries_great_leaves_alone_are_not_reported_as_in_place() {
    let sandbox = Sandbox::new("[mcp.a]\ncommand = \"new\"\n");
    let existing = r#"{"mcpServers": {"a": {"command": "old"}}}"#;
    fs::write(sandbox.path("project/.mcp.json"), existing).unwrap();
    sandbox
        .great(&["apply"])
        .ok()
        .says("delete it from .mcp.json")
        .says("Nothing to change, apart from the warnings above")
        .never_says("already in place");
    let after = fs::read_to_string(sandbox.path("project/.mcp.json")).unwrap();
    assert_eq!(after, existing);
}

#[test]
fn misspelled_bridge_settings_stop_every_command() {
    for config in [
        "[mcp-bridge]\nallowed_dirs = [\".\"]\n",
        "[mcp-brigde]\nallowed-dirs = [\".\"]\n",
    ] {
        let sandbox = Sandbox::new(config);
        sandbox.great(&["apply", "--dry-run"]).fails();
        sandbox.great(&["mcp-bridge"]).fails().says("great.toml");
    }
}

// ── Secrets ─────────────────────────────────────────────────────────────

const SECRET: &str = "s3cret-value-123";

/// A `secret-tool` that keeps secrets in files.
#[cfg(target_os = "linux")]
fn fake_keyring(sandbox: &Sandbox) {
    let store = sandbox.path("keyring");
    fs::create_dir(&store).unwrap();
    sandbox.fake(
        "secret-tool",
        &format!(
            "for key in \"$@\"; do :; done\n\
             case \"$1\" in store) cat > \"{0}/$key\";; \
             lookup) [ -f \"{0}/$key\" ] || exit 1; cat \"{0}/$key\";; esac",
            store.display()
        ),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn stored_secrets_reach_apply_and_vault_run_but_no_file_or_argv() {
    let sandbox = Sandbox::new(
        "[secrets]\nprovider = \"keychain\"\nrequired = [\"API_KEY\"]\n\
         [mcp.srv]\ncommand = \"srv\"\nenv = { KEY = \"${API_KEY}\" }\n",
    );
    fake_keyring(&sandbox);

    sandbox
        .great(&["apply", "--yes"])
        .ok()
        .says("API_KEY — not set")
        .says("great vault set API_KEY");
    let set = sandbox
        .command()
        .args(["vault", "set", "API_KEY"])
        .write_stdin(format!("{SECRET}\n"))
        .output()
        .unwrap();
    Run::new(set).ok().never_says(SECRET);
    sandbox
        .great(&["apply", "--yes"])
        .ok()
        .says("API_KEY — found in keychain")
        .says("great vault run --")
        .never_says(SECRET);

    assert_eq!(
        sandbox.mcp_json()["mcpServers"]["srv"]["env"]["KEY"],
        "${API_KEY}"
    );

    write_script(
        &sandbox.path("bin/show"),
        "echo \"got:$API_KEY args:$*\"; exit 42",
    );
    let run = sandbox.great(&["vault", "run", "--", "show", "--flag", "x"]);
    assert_eq!(run.code, Some(42), "{}", run.text);
    assert_eq!(run.stdout, format!("got:{SECRET} args:--flag x\n"));
    assert!(!sandbox.log().contains(SECRET), "{}", sandbox.log());

    // status, diff and doctor agree that it is set.
    sandbox.great(&["status"]).ok().says("API_KEY -- set");
    sandbox.great(&["diff"]).ok().never_says("API_KEY");
    sandbox
        .great(&["doctor"])
        .says("Secret API_KEY: resolved")
        .never_says(SECRET);
}

#[test]
fn vault_run_does_not_start_without_every_secret() {
    let sandbox =
        Sandbox::new("[secrets]\nprovider = \"env\"\nrequired = [\"A_KEY\", \"B_KEY\"]\n");
    sandbox.fake("show", "");
    let output = sandbox
        .command()
        .args(["vault", "run", "--", "show"])
        .env("A_KEY", SECRET)
        // An empty variable is not a secret.
        .env("B_KEY", "")
        .output()
        .unwrap();
    Run::new(output)
        .fails()
        .says("B_KEY")
        .never_says("A_KEY")
        .never_says(SECRET);
    assert_eq!(sandbox.log(), "");

    let output = sandbox
        .command()
        .args(["vault", "run", "--", "no-such-command"])
        .envs([("A_KEY", "a"), ("B_KEY", "b")])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127));
}

#[test]
fn provider_errors_are_not_reported_as_unset() {
    let config = |provider: &str| {
        format!("[secrets]\nprovider = \"{provider}\"\nrequired = [\"API_KEY\"]\n")
    };
    let cases = [
        (
            "bitwarden",
            "bw",
            "echo 'Vault is locked.' >&2; exit 1",
            "the vault is locked",
        ),
        (
            "bitwarden",
            "bw",
            "echo 'You are not logged in.' >&2; exit 1",
            "bw login",
        ),
        (
            "1password",
            "op",
            "echo 'No accounts configured for use with 1Password CLI.' >&2; exit 1",
            "op signin",
        ),
        (
            "1password",
            "unrelated",
            "",
            "'op' command is not installed",
        ),
    ];
    for (provider, tool, body, expected) in cases {
        let sandbox = Sandbox::new(&config(provider));
        sandbox.fake(tool, body);
        sandbox
            .great(&["apply", "--yes"])
            .fails()
            .says(expected)
            .never_says("not set");
        sandbox
            .great(&["vault", "run", "--", "show"])
            .fails()
            .says(expected);
        sandbox.great(&["vault", "login"]).fails().says(expected);
    }
}

#[test]
fn password_manager_items_are_matched_by_exact_name() {
    let sandbox = Sandbox::new("[secrets]\nprovider = \"bitwarden\"\nrequired = [\"API_KEY\"]\n");
    let item = |name: &str| format!(r#"{{"name": "{name}", "login": {{"password": "{SECRET}"}}}}"#);
    sandbox.fake("show", "echo \"got:$API_KEY\"");

    sandbox.fake("bw", &format!("echo '[{}]'", item("API_KEY_OLD")));
    sandbox
        .great(&["vault", "run", "--", "show"])
        .fails()
        .says("API_KEY")
        .never_says(SECRET);

    sandbox.fake(
        "bw",
        &format!("echo '[{},{}]'", item("API_KEY_OLD"), item("API_KEY")),
    );
    let run = sandbox.great(&["vault", "run", "--", "show"]).ok();
    assert_eq!(run.stdout, format!("got:{SECRET}\n"));

    fs::write(
        sandbox.path("project/great.toml"),
        "[secrets]\nprovider = \"1password\"\nrequired = [\"API_KEY\"]\n",
    )
    .unwrap();
    sandbox.fake(
        "op",
        &format!(
            r#"echo '{{"fields": [{{"id": "password", "purpose": "PASSWORD", "value": "{SECRET}"}}]}}'"#
        ),
    );
    let run = sandbox.great(&["vault", "run", "--", "show"]).ok();
    assert_eq!(run.stdout, format!("got:{SECRET}\n"));
    sandbox.fake(
        "op",
        "echo '[ERROR] \"API_KEY\" isn'\"'\"'t an item.' >&2; exit 1",
    );
    sandbox
        .great(&["vault", "run", "--", "show"])
        .fails()
        .says("not set");
}

#[test]
fn vault_set_and_login_fail_when_nothing_was_stored() {
    let env = Sandbox::new("[secrets]\nprovider = \"env\"\n");
    env.great(&["vault", "set", "K", SECRET])
        .fails()
        .says("read-only")
        .never_says(SECRET);
    env.great(&["vault", "login"]).fails();

    let empty = Sandbox::new("[secrets]\nprovider = \"keychain\"\n");
    let output = empty
        .command()
        .args(["vault", "set", "K"])
        .write_stdin("\n")
        .output()
        .unwrap();
    Run::new(output).fails().says("cannot be empty");

    // A keyring that accepts secrets but does not keep them.
    let keychain = if cfg!(target_os = "macos") {
        ("security", "case \"$1\" in -i) exit 0;; *) exit 44;; esac")
    } else {
        ("secret-tool", "[ \"$1\" = store ]")
    };
    let lossy = Sandbox::new("[secrets]\nprovider = \"keychain\"\n");
    lossy.fake(keychain.0, keychain.1);
    lossy
        .great(&["vault", "set", "K", SECRET])
        .fails()
        .says("could not be read back")
        .never_says(SECRET)
        .never_says("stored via");
    lossy.great(&["vault", "login"]).fails();
    lossy.great(&["vault", "import", "bitwarden"]).fails();
}

/// Run `great vault set` on a terminal of its own, type `input`, and return
/// what the terminal showed, whether echo is on afterwards, and the status.
#[cfg(target_os = "linux")]
fn type_secret(sandbox: &Sandbox, input: &[u8]) -> (String, bool, std::process::ExitStatus) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    let (mut master, mut slave) = (0, 0);
    let null = std::ptr::null_mut();
    // SAFETY: openpty fills both descriptors, which are then owned here.
    let (master, slave) = unsafe {
        assert_eq!(
            libc::openpty(&mut master, &mut slave, null, null as _, null as _),
            0
        );
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };

    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin!("great"));
    command
        .args(["vault", "set", "K"])
        .env_clear()
        .env("HOME", sandbox.path("home"))
        .env("PATH", sandbox.path("bin"))
        .current_dir(sandbox.path("project"))
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap());
    // SAFETY: both calls are async-signal-safe. They make the terminal the
    // child's own, so that Ctrl-C typed on it reaches the child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();

    let mut terminal = fs::File::from(master);
    let mut shown = Vec::new();
    let mut buffer = [0; 1024];
    while !String::from_utf8_lossy(&shown).contains("(hidden)") {
        let n = terminal.read(&mut buffer).unwrap();
        shown.extend_from_slice(&buffer[..n]);
    }
    terminal.write_all(input).unwrap();
    let status = child.wait().unwrap();

    // Read what is left without waiting for more.
    // SAFETY: plain fcntl and tcgetattr calls on descriptors owned here.
    let echo = unsafe {
        libc::fcntl(terminal.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
        let mut settings: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(slave.as_raw_fd(), &mut settings), 0);
        settings.c_lflag & libc::ECHO != 0
    };
    while let Ok(n @ 1..) = terminal.read(&mut buffer) {
        shown.extend_from_slice(&buffer[..n]);
    }
    (String::from_utf8_lossy(&shown).into_owned(), echo, status)
}

#[cfg(target_os = "linux")]
#[test]
fn typed_secrets_are_not_echoed_and_the_terminal_is_restored() {
    use std::os::unix::process::ExitStatusExt;
    let sandbox = Sandbox::new("[secrets]\nprovider = \"keychain\"\n");
    fake_keyring(&sandbox);

    let (shown, echo, status) = type_secret(&sandbox, format!("{SECRET}\n").as_bytes());
    assert!(status.success(), "{shown}");
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(echo, "echo must be back on after the prompt");
    assert_eq!(
        fs::read_to_string(sandbox.path("keyring/K")).unwrap(),
        SECRET
    );

    // Ctrl-C half way through
    let (shown, echo, status) = type_secret(&sandbox, b"half\x03");
    assert_eq!(status.signal(), Some(libc::SIGINT), "{shown}");
    assert!(echo, "echo must be back on after an interrupt");
}

// ── great mcp add ───────────────────────────────────────────────────────

#[test]
fn mcp_add_never_invents_a_package() {
    let sandbox = Sandbox::new("# keep\n[project]\nname = \"p\"\n");
    let before = fs::read_to_string(sandbox.path("project/great.toml")).unwrap();
    sandbox
        .great(&["mcp", "add", "mystery"])
        .fails()
        .says("--command")
        .says("--url");
    let config = || fs::read_to_string(sandbox.path("project/great.toml")).unwrap();
    assert_eq!(config(), before);

    sandbox.great(&["mcp", "add", "playwright"]).ok();
    assert!(config().contains("@playwright/mcp@latest"), "{}", config());
    sandbox
        .great(&[
            "mcp",
            "add",
            "mine",
            "--command",
            "srv",
            "--arg",
            "--port",
            "--arg",
            "1",
        ])
        .ok();
    sandbox
        .great(&["mcp", "add", "remote", "--url", "https://x/mcp"])
        .ok();
    sandbox
        .great(&["mcp", "add", "github"])
        .ok()
        .says("It needs GITHUB_PAT");

    let text = config();
    assert!(text.starts_with(&before), "{text}");
    let parsed: toml::Value = toml::from_str(&text).unwrap();
    assert_eq!(
        parsed["mcp"]["mine"]["args"].as_array().unwrap().len(),
        2,
        "{text}"
    );
    assert_eq!(parsed["mcp"]["remote"]["transport"].as_str(), Some("http"));
    sandbox.great(&["mcp", "list"]).ok().says("https://x/mcp");
}

// ── great mcp test ──────────────────────────────────────────────────────

/// A server that only knows revision 2026-07-28, and rejects anything else.
const MODERN_SERVER: &str = r#"
while read -r line; do
  case "$line" in
    *'"id":1,'*) id=1;; *'"id":2,'*) id=2;; *) id=3;;
  esac
  case "$line" in
    *protocolVersion*2026-07-28*server/discover*|*server/discover*2026-07-28*)
      echo '{"jsonrpc":"2.0","id":'$id',"result":{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"modern","version":"9"}}}}';;
    *cursor*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"c"}]}}';;
    *tools/list*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"a"},{"name":"b"}],"nextCursor":"n"}}';;
    *) echo '{"jsonrpc":"2.0","id":'$id',"error":{"code":-32601,"message":"no initialize; supported: 2026-07-28"}}';;
  esac
done"#;

#[test]
fn mcp_test_completes_a_handshake_in_both_protocol_eras() {
    let sandbox = Sandbox::new(&format!(
        "[mcp.bridge]\ncommand = \"{}\"\nargs = [\"mcp-bridge\", \"--preset\", \"minimal\"]\n\
         [mcp.modern]\ncommand = \"./modern\"\n",
        assert_cmd::cargo::cargo_bin!("great").display()
    ));
    write_script(&sandbox.path("project/modern"), MODERN_SERVER);
    // The bridge offers no tools without a backend.
    sandbox.fake("ollama", "");
    sandbox
        .great(&["mcp", "test"])
        .ok()
        .says("1 tool (MCP 2025-")
        .says("modern — modern 9, 3 tools (MCP 2026-07-28)");
}

#[test]
fn mcp_test_fails_for_programs_that_are_not_servers() {
    let sandbox = Sandbox::new("[mcp.a]\ncommand = \"broken\"\n");
    sandbox.fake("broken", "echo 'bad config' >&2; exit 3");
    sandbox
        .great(&["mcp", "test"])
        .fails()
        .says("exit status: 3")
        .says("bad config")
        .never_says("tools");
}

#[test]
fn mcp_test_times_out_and_leaves_no_process_behind() {
    let sandbox = Sandbox::new("[mcp.slow]\ncommand = \"slow\"\n");
    let pids = sandbox.path("pids");
    // Like npx, a launcher with a child; both ignore the polite signals.
    sandbox.fake(
        "slow",
        &format!(
            "trap '' TERM HUP\nsleep 300 &\necho \"$$ $!\" >> '{}'\nwait\nsleep 300",
            pids.display()
        ),
    );
    let started = Instant::now();
    sandbox
        .great(&["mcp", "test", "--timeout", "1"])
        .fails()
        .says("within 1 seconds");
    assert!(started.elapsed() < Duration::from_secs(20));

    assert_all_gone(&pids);
}

#[test]
fn interrupting_mcp_test_stops_the_server() {
    let sandbox = Sandbox::new("[mcp.slow]\ncommand = \"slow\"\n");
    let pids = sandbox.path("pids");
    sandbox.fake(
        "slow",
        &format!("sleep 300 &\necho \"$$ $!\" > '{}'\nwait", pids.display()),
    );
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin!("great"))
        .args(["mcp", "test"])
        .env_clear()
        .env("HOME", sandbox.path("home"))
        .env("PATH", sandbox.path("bin"))
        .current_dir(sandbox.path("project"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read_to_string(&pids).is_ok_and(|t| t.ends_with('\n')) {
        assert!(Instant::now() < deadline, "the server was not started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: signals the process started above, which has not been waited for.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_all_gone(&pids);
}

/// Assert that every process listed in a file has ended.
#[track_caller]
fn assert_all_gone(pids: &Path) {
    let pids = fs::read_to_string(pids).unwrap();
    assert!(!pids.trim().is_empty());
    for pid in pids.split_whitespace() {
        let pid: libc::pid_t = pid.parse().unwrap();
        // A killed orphan may be a zombie until its new parent notices.
        let deadline = Instant::now() + Duration::from_secs(10);
        // SAFETY: signal 0 only checks for existence.
        while unsafe { libc::kill(pid, 0) } == 0 && !is_zombie(pid) {
            assert!(Instant::now() < deadline, "process {pid} is still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn is_zombie(pid: libc::pid_t) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit(')').next().is_some_and(|s| s.starts_with(" Z")))
}

#[test]
fn mcp_test_keeps_secrets_out_of_argv_and_output() {
    let sandbox = Sandbox::new(
        "[secrets]\nprovider = \"env\"\nrequired = [\"API_KEY\"]\n\
         [mcp.args]\ncommand = \"leaky\"\nargs = [\"--key=${API_KEY}\"]\n\
         [mcp.env]\ncommand = \"leaky\"\nenv = { KEY = \"${API_KEY}\" }\n",
    );
    sandbox.fake("leaky", "echo \"bad key: $KEY\" >&2; exit 1");
    let output = sandbox
        .command()
        .args(["mcp", "test"])
        .env("API_KEY", SECRET)
        .output()
        .unwrap();
    Run::new(output)
        .fails()
        .says("pass it through 'env'")
        .says("bad key: ***")
        .never_says(SECRET);
    assert!(!sandbox.log().contains(SECRET), "{}", sandbox.log());
}

/// An HTTP server answering each request with `answer(headers, body)`.
fn http_server(answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                if reader.read_line(&mut headers).unwrap() == 0 {
                    break;
                }
            }
            let headers = headers.to_lowercase();
            let length = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .map_or(0, |n| n.trim().parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let (status, answer) = answer(&headers, &String::from_utf8_lossy(&body));
            let kind = if answer.starts_with("event:") {
                "text/event-stream"
            } else {
                "application/json"
            };
            write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\nmcp-session-id: s1\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
        }
    });
    url
}

#[test]
fn mcp_test_speaks_streamable_http() {
    let legacy = http_server(|headers, body| {
        if !headers.contains("authorization: bearer s3cret-value-123") {
            return (401, String::new());
        }
        if body.contains("\"initialize\"") {
            let result = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"web","version":"1"}}}"#;
            (200, format!("event: message\ndata: {result}\n\n"))
        } else if body.contains("tools/list") && headers.contains("mcp-session-id: s1") {
            let result = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"}]}}"#;
            (200, result.to_string())
        } else {
            (202, String::new())
        }
    });
    let modern = http_server(|headers, body| {
        let id = if body.contains("\"id\":1,") { 1 } else { 2 };
        if !headers.contains("mcp-protocol-version: 2026-07-28") {
            let error =
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32020,"message":"missing header"}}"#;
            (400, error.to_string())
        } else if headers.contains("mcp-method: server/discover") {
            (
                200,
                format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"supportedVersions":["2026-07-28"],"capabilities":{{"tools":{{}}}},"_meta":{{"io.modelcontextprotocol/serverInfo":{{"name":"next"}}}}}}}}"#
                ),
            )
        } else {
            (
                200,
                format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[]}}}}"#),
            )
        }
    });
    let private = http_server(|_, _| (401, String::new()));
    let missing = http_server(|_, _| (404, "nothing here".to_string()));

    let sandbox = Sandbox::new(&format!(
        "[secrets]\nprovider = \"env\"\n\
         [mcp.legacy]\nurl = \"{legacy}\"\nheaders = {{ Authorization = \"Bearer ${{API_KEY}}\" }}\n\
         [mcp.modern]\nurl = \"{modern}\"\n\
         [mcp.private]\nurl = \"{private}\"\n"
    ));
    let test = |sandbox: &Sandbox| {
        let output = sandbox
            .command()
            .args(["mcp", "test"])
            .env("API_KEY", SECRET)
            .output()
            .unwrap();
        Run::new(output)
    };
    test(&sandbox)
        .ok()
        .says("legacy — web 1, 1 tool (MCP 2025-06-18)")
        .says("modern — next, 0 tools (MCP 2026-07-28)")
        .says("private — reachable, but needs you to sign in");

    let sandbox = Sandbox::new(&format!(
        "[secrets]\nprovider = \"env\"\n[mcp.missing]\nurl = \"{missing}\"\n\
         [mcp.rejected]\nurl = \"{private}\"\nheaders = {{ X-Key = \"${{API_KEY}}\" }}\n"
    ));
    test(&sandbox)
        .fails()
        .says("HTTP 404")
        .says("rejected the configured credentials")
        .says("2 of 2 MCP servers failed")
        .never_says(SECRET);
}

// ── Templates, doctor and help ──────────────────────────────────────────

#[test]
fn template_apply_keeps_the_file_and_a_backup() {
    let original = "# mine\n[custom]\nx = 1 # note\n\n[project]\nname = \"p\"\n";
    let sandbox = Sandbox::new(original);
    sandbox
        .great(&["template", "apply", "ai-minimal"])
        .ok()
        .says("great.toml.bak");
    let read = |name: &str| fs::read_to_string(sandbox.path("project").join(name)).unwrap();
    assert!(read("great.toml").starts_with(original));
    assert!(read("great.toml").contains("[mcp-bridge]"));
    assert_eq!(read("great.toml.bak"), original);

    sandbox
        .great(&["template", "apply", "ai-minimal"])
        .ok()
        .says("nothing was changed");
    assert!(!sandbox.path("project/great.toml.bak.1").exists());
}

#[test]
fn every_template_plans_cleanly() {
    for name in [
        "ai-minimal",
        "ai-fullstack-ts",
        "ai-fullstack-py",
        "saas-multi-tenant",
    ] {
        let sandbox = Sandbox::new("");
        sandbox.fake("brew", "").fake("curl", "");
        sandbox.great(&["init", "--force", "--template", name]).ok();
        sandbox
            .great(&["apply", "--dry-run"])
            .ok()
            .never_says("config warning");
        assert_eq!(sandbox.log(), "");
    }
}

#[test]
fn doctor_does_not_count_an_empty_key_as_set() {
    let sandbox = Sandbox::new("");
    let output = sandbox
        .command()
        .arg("doctor")
        .env("ANTHROPIC_API_KEY", "")
        .env("OPENAI_API_KEY", "x")
        .output()
        .unwrap();
    Run::new(output)
        .says("Anthropic API key: not set")
        .says("OpenAI API key: set");
}

#[test]
fn doctor_fix_never_installs_unrelated_npm_packages() {
    let sandbox = Sandbox::new("");
    sandbox
        .fake("npm", "")
        .fake("curl", "exit 1")
        .fake("sudo", "exit 1");
    let output = sandbox
        .command()
        .args(["--non-interactive", "doctor", "--fix"])
        .output()
        .unwrap();
    Run::new(output).fails();
    for package in ["gh", "node", "bat", "uv", "starship"] {
        let line = format!("npm install -g {package}\n");
        assert!(!sandbox.log().contains(&line), "{}", sandbox.log());
    }
}

#[test]
fn help_does_not_promise_cloud_sync() {
    let sandbox = Sandbox::new("");
    sandbox
        .great(&["--help"])
        .ok()
        .says("snapshots on this machine")
        .never_says("cloud");
}
