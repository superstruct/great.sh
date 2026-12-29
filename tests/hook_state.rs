//! Replays Claude Code hook payloads (shapes from the hooks reference) through
//! `loop/scripts/update-state.sh` and checks the state it keeps, including
//! that `great statusline` finds that state.
#![cfg(unix)]

use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

const SESSION: &str = "00893aaf-19fa-41d2-8238-13269b9b3ca0";

struct Session {
    home: TempDir,
    /// Overrides PATH for the hook, to hide optional tools.
    path: Option<PathBuf>,
}

impl Session {
    fn new() -> Self {
        let jq = Command::new("jq").arg("--version").output();
        assert!(
            jq.is_ok_and(|o| o.status.success()),
            "jq is required for this test (apt install jq / brew install jq)"
        );
        Session {
            home: TempDir::new().unwrap(),
            path: None,
        }
    }

    fn base(&self) -> PathBuf {
        self.home.path().join(".local/state/great/loop")
    }

    fn dir(&self) -> PathBuf {
        self.base().join(SESSION)
    }

    fn command(&self) -> Command {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("loop/scripts/update-state.sh");
        let mut cmd = Command::new(script);
        cmd.env("HOME", self.home.path())
            .env_remove("XDG_STATE_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        cmd
    }

    fn send_raw(&self, input: &str) {
        let output = feed(self.command(), input);
        assert!(
            output.status.success(),
            "a hook must never fail: {output:?}"
        );
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "a hook must stay silent: {output:?}"
        );
    }

    fn send(&self, event: &str, fields: Value) {
        self.send_raw(&payload(event, fields));
    }

    fn start(&self, id: &str) {
        self.send(
            "SubagentStart",
            json!({"agent_id": id, "agent_type": "great:builder"}),
        );
    }

    fn stop(&self, id: &str) {
        self.send(
            "SubagentStop",
            json!({
                "agent_id": id,
                "agent_type": "great:builder",
                "permission_mode": "default",
                "stop_hook_active": false,
                "agent_transcript_path": "/tmp/agent.jsonl",
                "last_assistant_message": "Line one\nLine two",
                "background_tasks": [],
                "session_crons": []
            }),
        );
    }

    /// `(name, status)` for every recorded agent, in order.
    fn agents(&self) -> Vec<(String, String)> {
        let Ok(contents) = std::fs::read_to_string(self.dir().join("state.json")) else {
            return Vec::new();
        };
        let state: Value = serde_json::from_str(&contents).expect("state must be valid JSON");
        state["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_string(),
                    a["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn statusline(&self) -> String {
        let output = assert_cmd::cargo::cargo_bin_cmd!("great")
            .args(["statusline", "--no-color", "--no-unicode", "--width", "100"])
            .env("HOME", self.home.path())
            .env_remove("XDG_STATE_HOME")
            .write_stdin(json!({"session_id": SESSION}).to_string())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }
}

fn payload(event: &str, fields: Value) -> String {
    let mut input = json!({
        "session_id": SESSION,
        "transcript_path": "/tmp/session.jsonl",
        "cwd": "/tmp",
        "hook_event_name": event
    });
    for (key, value) in fields.as_object().unwrap() {
        input[key] = value.clone();
    }
    input.to_string()
}

fn feed(mut cmd: Command, input: &str) -> Output {
    let mut child = cmd.spawn().expect("hook script must be executable");
    // The script may exit without reading everything, so a write error is fine.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn agents(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect()
}

#[test]
fn two_agents_run_until_their_own_stop_event() {
    let s = Session::new();
    s.start("a1");
    s.start("a2");
    assert_eq!(s.agents(), agents(&[("a1", "running"), ("a2", "running")]));
    assert!(s.statusline().contains("2*"), "{}", s.statusline());

    s.stop("a1");
    assert_eq!(s.agents(), agents(&[("a1", "done"), ("a2", "running")]));
    assert!(s.statusline().contains("1v 1*"), "{}", s.statusline());

    // A resumed agent is the same agent.
    s.start("a1");
    assert_eq!(s.agents(), agents(&[("a1", "running"), ("a2", "running")]));
}

#[test]
fn teammate_is_one_agent_across_events() {
    let s = Session::new();
    s.start("t1");
    let teammate = json!({
        "teammate_name": "researcher",
        "team_name": "session-a1b2c3d4",
        "agent_id": "t1"
    });
    s.send("TeammateIdle", teammate);
    assert_eq!(s.agents(), agents(&[("t1", "idle")]));

    // The next message starts it again.
    s.start("t1");
    assert_eq!(s.agents(), agents(&[("t1", "running")]));

    // Versions before 2.1.290 send only the name, which matches nothing.
    s.send("TeammateIdle", json!({"teammate_name": "researcher"}));
    assert_eq!(s.agents(), agents(&[("t1", "running")]));
}

#[test]
fn completed_tasks_are_not_agents() {
    let s = Session::new();
    s.start("a1");
    for (task, agent) in [("1", json!("a1")), ("2", Value::Null)] {
        s.send(
            "TaskCompleted",
            json!({
                "task_id": task,
                "task_subject": "Implement user authentication",
                "teammate_name": "implementer",
                "agent_id": agent
            }),
        );
    }
    assert_eq!(s.agents(), agents(&[("a1", "running")]));
}

#[test]
fn internal_agents_are_not_counted() {
    let s = Session::new();
    s.start("a1");
    s.send(
        "SubagentStart",
        json!({"agent_id": "internal-1", "agent_type": ""}),
    );
    // With `--agent`, an internal agent reports the session's own agent name,
    // but it has no start event.
    for agent_type in ["", "my-agent"] {
        s.send(
            "SubagentStop",
            json!({"agent_id": "internal-1", "agent_type": agent_type}),
        );
    }
    assert_eq!(s.agents(), agents(&[("a1", "running")]));
}

#[test]
fn stop_reconciles_only_when_nothing_is_in_flight() {
    let s = Session::new();
    s.send("Stop", json!({"background_tasks": []}));
    assert!(!s.base().exists(), "Stop alone must not create state");

    s.start("a1");
    s.send(
        "Stop",
        json!({"background_tasks": [{"id": "w1", "type": "workflow", "status": "running"}]}),
    );
    s.send("Stop", json!({"stop_hook_active": false}));
    assert_eq!(s.agents(), agents(&[("a1", "running")]));

    // An interrupted agent sends no stop event of its own.
    s.send("Stop", json!({"background_tasks": []}));
    assert_eq!(s.agents(), agents(&[("a1", "done")]));
}

#[test]
fn session_end_removes_the_session_only() {
    let s = Session::new();
    s.start("a1");
    let other = s.base().join("other-session");
    std::fs::create_dir(&other).unwrap();

    s.send("SessionEnd", json!({"reason": "other"}));
    assert!(!s.dir().exists());
    assert!(other.exists());

    // An async hook that lands late must not bring the session back.
    s.stop("a1");
    assert!(!s.dir().exists());
    assert!(!s.statusline().contains("loop"));
}

fn assert_parallel_writers_lose_nothing(s: &Session) {
    let spawn = |event: &str, i: usize| {
        let fields = json!({"agent_id": format!("a{i}"), "agent_type": "Explore"});
        let mut child = s.command().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(payload(event, fields).as_bytes()).unwrap();
        child
    };
    for event in ["SubagentStart", "SubagentStop"] {
        let children: Vec<_> = (0..8).map(|i| spawn(event, i)).collect();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        let expected = if event == "SubagentStart" {
            "running"
        } else {
            "done"
        };
        let mut found = s.agents();
        found.sort();
        let want: Vec<_> = (0..8)
            .map(|i| (format!("a{i}"), expected.to_string()))
            .collect();
        assert_eq!(found, want);
    }
}

#[test]
fn parallel_writers_lose_nothing() {
    assert_parallel_writers_lose_nothing(&Session::new());
}

/// A PATH holding only the named tools.
fn path_with(dir: &TempDir, tools: &[&str]) -> PathBuf {
    for tool in tools {
        let real = which(tool);
        symlink(real, dir.path().join(tool)).unwrap();
    }
    dir.path().to_path_buf()
}

fn which(tool: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(tool))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{tool} must be on PATH"))
}

const TOOLS: &[&str] = &[
    "bash", "chmod", "date", "mkdir", "mv", "rm", "rmdir", "sleep",
];

/// macOS ships no flock, so the script falls back to a lock directory.
#[test]
fn parallel_writers_lose_nothing_without_flock() {
    let bin = TempDir::new().unwrap();
    let mut s = Session::new();
    s.path = Some(path_with(&bin, &[TOOLS, &["jq"]].concat()));
    assert_parallel_writers_lose_nothing(&s);
    assert!(!s.dir().join(".lock.d").exists());
}

#[test]
fn missing_jq_is_silent() {
    let bin = TempDir::new().unwrap();
    let mut s = Session::new();
    s.path = Some(path_with(&bin, TOOLS));
    s.start("a1");
    assert!(!s.base().exists());
}

#[test]
fn bad_input_is_silent_and_writes_nothing() {
    let s = Session::new();
    s.send_raw("");
    s.send_raw("not json");
    s.send_raw("[]");
    s.send_raw(r#"{"hook_event_name":"SubagentStart"}"#);
    for id in ["../escape", "..", "a/b", "a\nb", ""] {
        s.send(
            "SubagentStart",
            json!({"session_id": id, "agent_id": "a1", "agent_type": "x"}),
        );
    }
    assert!(!s.base().exists());
}

#[test]
fn state_is_private_and_corruption_heals() {
    let s = Session::new();
    s.start("a1");
    let mode = |p: PathBuf| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(s.base()), 0o700);
    assert_eq!(mode(s.dir()), 0o700);
    assert_eq!(mode(s.dir().join("state.json")), 0o600);

    std::fs::write(s.dir().join("state.json"), "{broken").unwrap();
    s.start("a2");
    assert_eq!(s.agents(), agents(&[("a2", "running")]));
}

#[test]
fn symlinked_state_directories_are_refused() {
    let s = Session::new();
    let target = s.home.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::create_dir_all(s.base()).unwrap();
    symlink(&target, s.dir()).unwrap();

    s.start("a1");
    s.send("SessionEnd", json!({"reason": "other"}));
    assert!(target.exists());
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn xdg_state_home_is_honoured_by_both_sides() {
    let s = Session::new();
    let xdg = TempDir::new().unwrap();
    let mut cmd = s.command();
    cmd.env("XDG_STATE_HOME", xdg.path());
    let start = payload(
        "SubagentStart",
        json!({"agent_id": "a1", "agent_type": "Explore"}),
    );
    assert!(feed(cmd, &start).status.success());
    assert!(xdg.path().join("great/loop").join(SESSION).exists());

    let output = assert_cmd::cargo::cargo_bin_cmd!("great")
        .args(["statusline", "--no-color", "--no-unicode"])
        .env("HOME", s.home.path())
        .env("XDG_STATE_HOME", xdg.path())
        .write_stdin(json!({"session_id": SESSION}).to_string())
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("1*"));
}
