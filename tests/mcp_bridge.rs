//! Drives the built `great mcp-bridge` over stdio, with a script in place of
//! the real backend CLIs. Nothing here uses the network.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;

const BACKENDS: [&str; 5] = ["gemini", "codex", "claude", "grok", "ollama"];
const PATIENCE: Duration = Duration::from_secs(20);

fn fake_cli() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bridge/fake-cli.sh")
}

/// A bridge to be started in a home directory of its own.
struct Setup {
    home: TempDir,
    command: Command,
}

impl Setup {
    fn new(args: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("great"));
        command
            .arg("mcp-bridge")
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("FAKE_LOG", home.path());
        let setup = Self { home, command };
        setup.backends(&["codex"])
    }

    fn backends(mut self, names: &[&str]) -> Self {
        for name in BACKENDS {
            let variable = format!("GREAT_{}_CLI", name.to_uppercase());
            if names.contains(&name) {
                self.command.env(variable, fake_cli());
            } else {
                self.command.env_remove(variable);
            }
        }
        self
    }

    fn env(mut self, name: &str, value: &str) -> Self {
        self.command.env(name, value);
        self
    }

    fn mode(self, mode: &str) -> Self {
        self.env("FAKE_MODE", mode)
    }

    fn file(self, path: &str, contents: &str) -> Self {
        let path = self.home.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
        self
    }

    /// Start the bridge without a handshake.
    fn spawn(mut self) -> Bridge {
        let mut child = self
            .command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sender, messages) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let message = serde_json::from_str(&line)
                    .unwrap_or_else(|e| panic!("stdout must only hold JSON-RPC: {e}: {line}"));
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Bridge {
            stdin: child.stdin.take(),
            child,
            home: self.home,
            messages,
            next_id: 0,
            meta: None,
        }
    }

    /// Start the bridge and open a session the way older clients do.
    fn start(self) -> Bridge {
        let mut bridge = self.spawn();
        let result = bridge.initialize();
        assert_eq!(result["serverInfo"]["name"], "great-mcp-bridge");
        bridge
    }

    /// Run a bridge that should refuse to start. Returns its stderr.
    fn fails(mut self) -> String {
        let output = self.command.stdin(Stdio::null()).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    }
}

struct Bridge {
    child: Child,
    stdin: Option<ChildStdin>,
    home: TempDir,
    messages: Receiver<Value>,
    next_id: u64,
    /// Sent with every request by clients of the stateless protocol.
    meta: Option<Value>,
}

impl Bridge {
    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, mut params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        if let Some(meta) = &self.meta {
            params["_meta"] = meta.clone();
        }
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn response(&mut self, id: u64) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .messages
                .recv_timeout(left)
                .unwrap_or_else(|e| panic!("no response to request {id}: {e}"));
            if message["id"] == id {
                return message;
            }
        }
    }

    fn initialize(&mut self) -> Value {
        let id = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            }),
        );
        let result = self.response(id)["result"].clone();
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        result
    }

    fn tools(&mut self) -> Vec<Value> {
        let id = self.request("tools/list", json!({}));
        self.response(id)["result"]["tools"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn start_call(&mut self, tool: &str, arguments: Value) -> u64 {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    /// Call a tool that should succeed. Returns its structured content.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let id = self.start_call(tool, arguments);
        let result = self.response(id)["result"].clone();
        assert_eq!(result["isError"], false, "{tool}: {result}");
        let structured = result["structuredContent"].clone();
        assert!(structured.is_object(), "{result}");
        // Clients without structured content read the same data as text.
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), structured);
        structured
    }

    /// Call a tool that should fail. Returns the message and the result.
    fn call_error(&mut self, tool: &str, arguments: Value) -> (String, Value) {
        let id = self.start_call(tool, arguments);
        let result = self.response(id)["result"].clone();
        assert_eq!(result["isError"], true, "{tool}: {result}");
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        (text, result)
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.path().join(name)).unwrap_or_default()
    }

    /// Wait for a hanging fake CLI. Returns the IDs of it and its child.
    fn hanging_processes(&self) -> Vec<u32> {
        eventually("the backend to start", || {
            let pids: Vec<u32> = self
                .log("pids")
                .split_whitespace()
                .map(|pid| pid.parse().unwrap())
                .collect();
            (pids.len() == 2).then_some(pids)
        })
    }

    /// Disconnect, and return the exit status and stderr.
    fn finish(mut self) -> (ExitStatus, String) {
        drop(self.stdin.take());
        let status = self.exit_status();
        let mut stderr = String::new();
        let mut pipe = self.child.stderr.take().unwrap();
        pipe.read_to_string(&mut stderr).unwrap();
        (status, stderr)
    }

    fn exit_status(&mut self) -> ExitStatus {
        eventually("the bridge to exit", || self.child.try_wait().unwrap())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_all_gone(pids: &[u32]) {
    for pid in pids {
        eventually(&format!("process {pid} to end"), || {
            let output = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let state = String::from_utf8(output.stdout).unwrap();
            // A zombie has ended; its parent just has not collected it.
            (state.trim().is_empty() || state.starts_with('Z')).then_some(())
        });
    }
}

fn stateless_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
    })
}

// -- Protocol -------------------------------------------------------------

#[test]
fn stateless_clients_discover_list_and_call() {
    let mut bridge = Setup::new(&[]).spawn();
    bridge.meta = Some(stateless_meta());
    let id = bridge.request("server/discover", json!({}));
    let discovered = bridge.response(id)["result"].clone();
    let versions = discovered["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!("2026-07-28")), "{discovered}");
    assert!(versions.contains(&json!("2025-06-18")), "{discovered}");
    let instructions = discovered["instructions"].as_str().unwrap();
    assert!(instructions.contains("Available backends: codex"));

    assert_eq!(bridge.tools().len(), 7);
    let reply = bridge.call("prompt", json!({"prompt": "hello"}));
    assert_eq!(reply["result"], "got 5 bytes");

    let (status, _) = bridge.finish();
    assert!(status.success());
}

#[test]
fn a_discovery_probe_ends_cleanly() {
    let mut bridge = Setup::new(&[]).spawn();
    bridge.meta = Some(stateless_meta());
    let id = bridge.request("server/discover", json!({}));
    assert!(bridge.response(id)["result"].is_object());
    let (status, stderr) = bridge.finish();
    assert!(status.success(), "{stderr}");
}

#[test]
fn legacy_clients_initialize() {
    let mut bridge = Setup::new(&[]).spawn();
    let result = bridge.initialize();
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(result["capabilities"]["tools"].is_object());
    assert_eq!(bridge.tools().len(), 7);
    assert!(bridge.finish().0.success());
}

// -- Presets --------------------------------------------------------------

#[test]
fn presets_limit_what_is_listed() {
    for (preset, count) in [("minimal", 1), ("agent", 7), ("research", 9), ("full", 10)] {
        let tools = Setup::new(&["--preset", preset]).start().tools();
        assert_eq!(tools.len(), count, "{preset}");
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            assert_eq!(tool["outputSchema"]["type"], "object", "{tool}");
            assert!(tool["annotations"]["readOnlyHint"].is_boolean(), "{tool}");
        }
    }
}

#[test]
fn presets_limit_what_can_be_called() {
    let mut bridge = Setup::new(&["--preset", "minimal"]).start();
    let (message, _) = bridge.call_error(
        "clink",
        json!({"system_prompt": "be brief", "prompt": "hi"}),
    );
    assert!(message.contains("--preset full"), "{message}");
    let (message, _) = bridge.call_error("run", json!({"prompt": "hi"}));
    assert!(message.contains("--preset agent"), "{message}");
    assert_eq!(bridge.log("args"), "", "a backend was started");
}

// -- Backend calls --------------------------------------------------------

#[test]
fn every_backend_answers_in_the_same_shape() {
    let mut bridge = Setup::new(&[]).backends(&BACKENDS).start();
    // Well over the 128 KiB that Linux allows for one argument.
    let prompt = "p".repeat(300 * 1024);
    for backend in BACKENDS {
        let reply = bridge.call("prompt", json!({"backend": backend, "prompt": prompt}));
        assert_eq!(reply["backend"], backend);
        assert_eq!(reply["status"], "completed");
        assert_eq!(reply["result"], "got 307200 bytes", "{backend}");
        assert_eq!(reply["total_chars"], 16);
        if backend != "ollama" {
            assert_eq!(reply["session_id"], "session-1", "{backend}");
            assert_eq!(
                reply["usage"],
                json!({"input_tokens": 10, "cached_input_tokens": 4, "output_tokens": 2}),
                "{backend}"
            );
        }
    }
    assert!(!bridge.log("args").contains("ppp"));
    // Prompt and policy files are gone once the calls are.
    let leftovers: Vec<_> = std::fs::read_dir(bridge.home.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("great-mcp-bridge-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn backend_failures_are_tool_errors_and_failed_tasks() {
    // Codex can report a failure in its events and still exit with 0.
    for exit in ["1", "0"] {
        let mut bridge = Setup::new(&[]).mode("fail").env("FAKE_EXIT", exit).start();
        let (message, result) = bridge.call_error("prompt", json!({"prompt": "hi"}));
        assert!(message.contains("the model is overloaded"), "{message}");
        assert_eq!(result["structuredContent"]["status"], "failed");
        assert_eq!(result["structuredContent"]["session_id"], "session-1");

        let task = bridge.call("run", json!({"prompt": "hi"}));
        let waited = bridge.call("wait", json!({"task_ids": [task["task_id"]]}));
        assert_eq!(waited["tasks"][0]["status"], "failed");
        let error = waited["tasks"][0]["error"].as_str().unwrap();
        assert!(error.contains("the model is overloaded"), "{error}");
        let listed = bridge.call("list_tasks", json!({}));
        assert_eq!(listed["tasks"][0]["status"], "failed");
    }
}

#[test]
fn a_backend_that_ignores_its_input_does_not_stop_the_bridge() {
    let mut bridge = Setup::new(&[]).mode("ignore-input").start();
    let prompt = "p".repeat(1024 * 1024);
    for _ in 0..2 {
        let (message, _) = bridge.call_error("prompt", json!({"prompt": prompt}));
        assert_eq!(message, "codex failed (exit code 3): bad configuration");
    }
}

#[test]
fn output_is_bounded_without_losing_the_answer() {
    let mut bridge = Setup::new(&[]).mode("flood").start();
    let reply = bridge.call("prompt", json!({"prompt": "hi"}));
    assert_eq!(reply["result"], "the end");
    assert_eq!(reply["output_truncated"], true);
}

#[test]
fn a_missing_binary_is_reported() {
    let mut bridge = Setup::new(&[])
        .env("GREAT_CODEX_CLI", "/no/such/codex")
        .start();
    for tool in ["prompt", "run"] {
        let (message, _) = bridge.call_error(tool, json!({"prompt": "hi"}));
        assert!(message.contains("could not start /no/such/codex"));
    }
}

#[test]
fn bad_arguments_are_explained() {
    let mut bridge = Setup::new(&[]).backends(&["codex", "gemini"]).start();
    for (arguments, expected) in [
        (
            json!({"prompt": "hi", "backend": "gpt"}),
            "Available: gemini, codex",
        ),
        (
            json!({"prompt": "hi", "backend": "gemini", "effort": "high"}),
            "no effort",
        ),
        (
            json!({"prompt": "hi", "session_id": "--yolo"}),
            "invalid session_id",
        ),
        (json!({"prompt": ""}), "prompt is empty"),
    ] {
        let (message, _) = bridge.call_error("prompt", arguments);
        assert!(message.contains(expected), "{message}");
    }
    assert_eq!(bridge.log("args"), "", "a backend was started");
}

#[test]
fn model_effort_session_and_directory_reach_the_backend() {
    let mut bridge = Setup::new(&["--preset", "full"]).file("src/x", "").start();
    let options = json!({
        "prompt": "hi", "system_prompt": "be brief", "model": "m1",
        "effort": "low", "session_id": "s1", "work_dir": "~/src",
    });
    let task = bridge.call("clink", options);
    bridge.call("wait", json!({"task_ids": [task["task_id"]]}));
    let dir = bridge.home.path().canonicalize().unwrap().join("src");
    let dir = dir.display();
    assert_eq!(
        bridge.log("args").trim(),
        format!(
            "exec --sandbox read-only --cd {dir} resume --json --skip-git-repo-check \
             --model m1 --effort low s1 -"
        )
    );
    assert_eq!(bridge.log("env").trim(), format!("1 {dir}"));
}

// -- Stopping -------------------------------------------------------------

#[test]
fn a_timeout_kills_the_whole_process_group() {
    let mut bridge = Setup::new(&["--timeout", "1"])
        .mode("hang-stubborn")
        .start();
    let id = bridge.start_call("prompt", json!({"prompt": "hi"}));
    let pids = bridge.hanging_processes();
    let result = bridge.response(id)["result"].clone();
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["status"], "timed_out");
    assert_all_gone(&pids);
}

#[test]
fn cancelling_a_request_kills_the_backend() {
    let mut bridge = Setup::new(&[]).mode("hang").start();
    let id = bridge.start_call("prompt", json!({"prompt": "hi"}));
    let pids = bridge.hanging_processes();
    bridge.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": "user pressed escape"},
    }));
    assert_all_gone(&pids);
    // The bridge itself carries on.
    assert_eq!(bridge.tools().len(), 7);
}

#[test]
fn killing_a_task_stops_its_processes() {
    let mut bridge = Setup::new(&[]).mode("hang").start();
    let task = bridge.call("run", json!({"prompt": "hi"}));
    let id = &task["task_id"];
    let pids = bridge.hanging_processes();
    let waited = bridge.call("wait", json!({"task_ids": [id], "timeout_secs": 0}));
    assert_eq!(waited["all_finished"], false);
    assert_eq!(waited["tasks"][0]["status"], "running");

    let killed = bridge.call("kill_task", json!({"task_id": id}));
    assert_eq!(killed["status"], "killed");
    assert_all_gone(&pids);
    let (message, _) = bridge.call_error("kill_task", json!({"task_id": id}));
    assert!(message.contains("not running"), "{message}");
    assert_eq!(
        bridge.call("cleanup_tasks", json!({"force": true}))["removed"],
        1
    );
}

#[test]
fn disconnecting_stops_background_tasks() {
    let mut bridge = Setup::new(&[]).mode("hang").start();
    bridge.call("run", json!({"prompt": "hi"}));
    let pids = bridge.hanging_processes();
    assert!(bridge.finish().0.success());
    assert_all_gone(&pids);
}

#[test]
fn a_termination_signal_stops_running_calls() {
    let mut bridge = Setup::new(&[]).mode("hang").start();
    bridge.start_call("prompt", json!({"prompt": "hi"}));
    let pids = bridge.hanging_processes();
    let terminated = Command::new("kill")
        .arg(bridge.child.id().to_string())
        .status()
        .unwrap();
    assert!(terminated.success());
    assert!(bridge.exit_status().success());
    assert_all_gone(&pids);
}

// -- Tasks ----------------------------------------------------------------

#[test]
fn unknown_tasks_are_reported() {
    let mut bridge = Setup::new(&[]).start();
    for (tool, arguments) in [
        ("get_result", json!({"task_id": "nope"})),
        ("kill_task", json!({"task_id": "nope"})),
        ("wait", json!({"task_ids": ["nope"]})),
    ] {
        let (message, _) = bridge.call_error(tool, arguments);
        assert!(message.contains("nope"), "{tool}: {message}");
    }
    let task = bridge.call("run", json!({"prompt": "hi"}));
    let waited = bridge.call("wait", json!({"task_ids": ["nope", task["task_id"]]}));
    assert_eq!(waited["not_found"], json!(["nope"]));
    assert_eq!(waited["tasks"][0]["result"], "got 2 bytes");
}

#[test]
fn long_results_can_be_read_in_parts() {
    let expected: String = (0..10_000).map(|n| format!("{n:09};")).collect();
    let mut bridge = Setup::new(&[]).mode("long").start();

    // A synchronous answer that does not fit is kept as a task.
    let mut page = bridge.call("prompt", json!({"prompt": "hi"}));
    let id = page["task_id"].clone();
    let mut text = page["result"].as_str().unwrap().to_string();
    assert_eq!(text.len(), 40_000);
    while let Some(offset) = page["next_offset"].as_u64() {
        page = bridge.call("get_result", json!({"task_id": id, "offset": offset}));
        text.push_str(page["result"].as_str().unwrap());
    }
    assert_eq!(text, expected);

    // Waiting for several tasks shares the space between them.
    let ids = [0, 1].map(|_| bridge.call("run", json!({"prompt": "hi"}))["task_id"].clone());
    let waited = bridge.call("wait", json!({"task_ids": ids}));
    for task in waited["tasks"].as_array().unwrap() {
        assert_eq!(task["result"].as_str().unwrap().len(), 20_000);
        assert_eq!(task["next_offset"], 20_000);
    }
    let listed = bridge.call("list_tasks", json!({}));
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 3);
    assert!(listed.to_string().len() < 2_000, "{listed}");
}

#[test]
fn long_results_are_cut_when_nothing_can_read_the_rest() {
    let mut bridge = Setup::new(&["--preset", "minimal"]).mode("long").start();
    let reply = bridge.call("prompt", json!({"prompt": "hi"}));
    assert_eq!(reply["result"].as_str().unwrap().len(), 40_000);
    assert!(reply["next_offset"].is_null() && reply["task_id"].is_null());
    assert!(reply["note"].as_str().unwrap().contains("--preset agent"));
}

// -- Nesting --------------------------------------------------------------

#[test]
fn a_bridge_below_another_offers_nothing() {
    let mut bridge = Setup::new(&["--preset", "full"])
        .env("GREAT_BRIDGE_DEPTH", "1")
        .spawn();
    let result = bridge.initialize();
    let instructions = result["instructions"].as_str().unwrap();
    assert!(instructions.contains("another great mcp-bridge"));
    assert!(bridge.tools().is_empty());
    let (message, _) = bridge.call_error("prompt", json!({"prompt": "hi"}));
    assert!(message.contains("another great mcp-bridge"), "{message}");
    assert_eq!(bridge.log("args"), "", "a backend was started");
}

#[test]
fn nesting_is_noticed_without_the_environment_variable() {
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    ]
    .map(|request| request.to_string())
    .join("\n");
    let binary = assert_cmd::cargo::cargo_bin!("great");
    let mut bridge = Setup::new(&[])
        .mode("nested")
        .env("FAKE_BRIDGE", binary.to_str().unwrap())
        .env("FAKE_REQUESTS", &requests)
        .start();
    let reply = bridge.call("prompt", json!({"prompt": "hi"}));
    assert_eq!(reply["result"], "nested bridge offers 0 prompt tools");
}

// -- Files ----------------------------------------------------------------

#[test]
fn allowed_dirs_expand_the_home_directory() {
    let mut bridge = Setup::new(&["--preset", "research"])
        .file("great.toml", "[mcp-bridge]\nallowed-dirs = [\"~/src\"]\n")
        .file("src/inside.txt", "inside")
        .file("outside.txt", "outside")
        .start();
    let home = bridge.home.path().display().to_string();
    for path in [
        "~/src/inside.txt".to_string(),
        format!("{home}/src/inside.txt"),
    ] {
        bridge.call("research", json!({"query": "q", "files": [path]}));
        bridge.call(
            "analyze_code",
            json!({"code_or_path": path, "analysis_type": "review"}),
        );
    }
    let calls = bridge.log("args");
    for (tool, arguments) in [
        (
            "research",
            json!({"query": "q", "files": ["~/outside.txt"]}),
        ),
        (
            "analyze_code",
            json!({"code_or_path": format!("{home}/outside.txt"), "analysis_type": "review"}),
        ),
        ("run", json!({"prompt": "hi", "work_dir": home})),
    ] {
        let (message, _) = bridge.call_error(tool, arguments);
        assert!(message.contains("outside the allowed"), "{message}");
    }
    assert_eq!(bridge.log("args"), calls, "a backend was started");
}

#[test]
fn analyzed_files_are_cut_to_a_limit() {
    let mut bridge = Setup::new(&["--preset", "research"])
        .file("big.rs", &"x".repeat(500 * 1024))
        .start();
    let reply = bridge.call(
        "analyze_code",
        json!({"code_or_path": "~/big.rs", "analysis_type": "explain"}),
    );
    let bytes: usize = reply["result"]
        .as_str()
        .and_then(|text| text.split(' ').nth(1))
        .and_then(|bytes| bytes.parse().ok())
        .unwrap();
    assert!((102_400..103_000).contains(&bytes), "{bytes}");
}

#[test]
fn unusable_configuration_stops_the_bridge() {
    let stderr = Setup::new(&["--allowed-dirs", "~/missing"]).fails();
    assert!(stderr.contains("no usable directory"), "{stderr}");
    assert!(stderr.contains("~/missing"), "{stderr}");

    // Ignoring a broken file would drop the restrictions in it.
    let restricted = "[mcp-bridge]\nallowed-dirs = [\"~\"]\n";
    for (extra, reason) in [
        ("access = \"everything\"", "unknown variant `everything`"),
        ("timeout-secs = 0", "must be at least 1"),
        ("[mcp.broken", "TOML parse error"),
    ] {
        let stderr = Setup::new(&[])
            .file("great.toml", &format!("{restricted}{extra}\n"))
            .fails();
        assert!(stderr.contains("great.toml"), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
    }
    // A great.toml that cannot be read at all.
    let stderr = Setup::new(&[]).file("great.toml/x", "").fails();
    assert!(stderr.contains("great.toml"), "{stderr}");
}

// -- Access levels --------------------------------------------------------

#[test]
fn access_comes_from_flag_then_config_then_auto_approve() {
    let cases = [
        ("", &[][..], "read-only", false),
        (
            "access = \"workspace-write\"",
            &[],
            "workspace-write",
            false,
        ),
        (
            "access = \"full\"",
            &["--access", "read-only"],
            "read-only",
            false,
        ),
        ("auto-approve = true", &[], "danger-full-access", true),
        ("auto-approve = false", &[], "read-only", true),
        (
            "auto-approve = true\naccess = \"read-only\"",
            &[],
            "read-only",
            true,
        ),
    ];
    for (config, args, sandbox, deprecated) in cases {
        let mut bridge = Setup::new(args)
            .file("great.toml", &format!("[mcp-bridge]\n{config}\n"))
            .start();
        let prompt = bridge.tools().remove(4);
        assert_eq!(prompt["name"], "prompt");
        let read_only = sandbox == "read-only";
        assert_eq!(prompt["annotations"]["readOnlyHint"], read_only, "{config}");

        bridge.call("prompt", json!({"prompt": "hi"}));
        let expected = format!("--sandbox {sandbox} ");
        assert!(bridge.log("args").contains(&expected), "{config}");
        let (_, stderr) = bridge.finish();
        assert_eq!(
            stderr.contains("'auto-approve' is deprecated"),
            deprecated,
            "{config}: {stderr}"
        );
    }
}
