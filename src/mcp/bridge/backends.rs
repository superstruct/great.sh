//! The AI CLIs the bridge can call, and the command line for each.

use std::path::PathBuf;

use super::exec::{CommandSpec, PrivateFile};
use super::nesting::DEPTH_ENV;
use crate::config::schema::AccessLevel;

/// Prompts above this size are refused. Gemini silently cuts stdin at 8 MiB,
/// and Claude rejects more than 10 MB.
const MAX_PROMPT_BYTES: usize = 8 * 1024 * 1024;

/// Longest accepted model name, effort level or session ID.
const MAX_TOKEN_CHARS: usize = 256;

/// A supported AI CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Gemini,
    Codex,
    Claude,
    Grok,
    Ollama,
}

/// Per-backend static metadata.
struct BackendSpec {
    backend: Backend,
    /// Identifier used in config and tool calls; also the default binary name.
    name: &'static str,
    display_name: &'static str,
    env_override: &'static str,
    /// Environment variable holding the API key (`None` = login or no key).
    api_key_env: Option<&'static str>,
}

const BACKEND_SPECS: &[BackendSpec] = &[
    BackendSpec {
        backend: Backend::Gemini,
        name: "gemini",
        display_name: "Gemini CLI",
        env_override: "GREAT_GEMINI_CLI",
        api_key_env: Some("GEMINI_API_KEY"),
    },
    BackendSpec {
        backend: Backend::Codex,
        name: "codex",
        display_name: "Codex CLI",
        env_override: "GREAT_CODEX_CLI",
        api_key_env: Some("OPENAI_API_KEY"),
    },
    BackendSpec {
        backend: Backend::Claude,
        name: "claude",
        display_name: "Claude CLI",
        env_override: "GREAT_CLAUDE_CLI",
        api_key_env: None,
    },
    BackendSpec {
        backend: Backend::Grok,
        name: "grok",
        display_name: "Grok CLI",
        env_override: "GREAT_GROK_CLI",
        api_key_env: Some("XAI_API_KEY"),
    },
    BackendSpec {
        backend: Backend::Ollama,
        name: "ollama",
        display_name: "Ollama",
        env_override: "GREAT_OLLAMA_CLI",
        api_key_env: None,
    },
];

const DEFAULT_OLLAMA_MODEL: &str = "gemma4";

/// A backend found on this machine.
#[derive(Debug, Clone)]
pub struct BackendConfig {
    pub backend: Backend,
    pub name: &'static str,
    /// Path to the CLI binary.
    pub binary: String,
    /// Model used when a call names none (`None` = the CLI's own default).
    pub default_model: Option<String>,
}

#[cfg(test)]
impl BackendConfig {
    /// A backend with a made-up path, for tests that start nothing.
    pub fn for_test(name: &str) -> Option<Self> {
        let spec = BACKEND_SPECS.iter().find(|spec| spec.name == name)?;
        Some(Self {
            backend: spec.backend,
            name: spec.name,
            binary: format!("/usr/bin/{name}"),
            default_model: (spec.backend == Backend::Ollama)
                .then(|| DEFAULT_OLLAMA_MODEL.to_string()),
        })
    }
}

/// Discover available backends by checking PATH (via `which` crate) and
/// environment variable overrides.
///
/// If `filter` is non-empty, only backends whose name appears in `filter`
/// are considered. Otherwise all backends with a discoverable binary are
/// returned.
pub fn discover_backends(filter: &[String]) -> Vec<BackendConfig> {
    BACKEND_SPECS
        .iter()
        .filter(|spec| filter.is_empty() || filter.iter().any(|f| f == spec.name))
        .filter_map(|spec| {
            let binary = std::env::var(spec.env_override).ok().or_else(|| {
                which::which(spec.name)
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            })?;
            let default_model = (spec.backend == Backend::Ollama).then(|| {
                std::env::var("GREAT_OLLAMA_MODEL")
                    .unwrap_or_else(|_| DEFAULT_OLLAMA_MODEL.to_string())
            });
            Some(BackendConfig {
                backend: spec.backend,
                name: spec.name,
                binary,
                default_model,
            })
        })
        .collect()
}

/// Return static metadata for all known backends, regardless of whether
/// they are installed. Used by `great doctor` to report availability.
pub fn all_backend_specs() -> Vec<(&'static str, &'static str, Option<&'static str>)> {
    BACKEND_SPECS
        .iter()
        .map(|s| (s.name, s.display_name, s.api_key_env))
        .collect()
}

/// One request to a backend.
#[derive(Debug, Clone, Default)]
pub struct Invocation {
    pub prompt: String,
    pub system_prompt: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub session_id: Option<String>,
    pub work_dir: Option<PathBuf>,
}

/// Rules that keep a Gemini session read-only.
///
/// `--approval-mode plan` is not enough: without a terminal, Gemini approves
/// leaving plan mode on its own and carries on with every tool allowed. A
/// user's own policies can also allow the shell. Admin rules outrank both.
const GEMINI_READ_ONLY_POLICY: &str = r#"[[rule]]
toolName = "*"
decision = "deny"
priority = 100
denyMessage = "This session has read-only access."

[[rule]]
toolName = [
  "glob", "grep_search", "list_directory", "read_file", "read_many_files",
  "google_web_search", "update_topic", "complete_task",
]
decision = "allow"
priority = 200
"#;

/// Built-in tools left available to a read-only Claude session.
const CLAUDE_READ_ONLY_TOOLS: &str = "Read,Grep,Glob,WebSearch,WebFetch";

/// Built-in tools left available to a read-only Grok session.
const GROK_READ_ONLY_TOOLS: &str = "read_file,grep,list_dir,web_search,web_fetch";

/// Build the command that sends `call` to `config`'s CLI.
///
/// Prompts never appear in the argument list: other users can read it, and
/// Linux limits a single argument to 128 KiB. They go through stdin, or a
/// private file where the CLI ignores stdin.
pub fn build_command(
    config: &BackendConfig,
    call: &Invocation,
    access: AccessLevel,
) -> Result<CommandSpec, String> {
    let model = call.model.as_deref().or(config.default_model.as_deref());
    check_token("model", model)?;
    check_token("effort", call.effort.as_deref())?;
    check_token("session_id", call.session_id.as_deref())?;
    if call.prompt.trim().is_empty() {
        return Err("the prompt is empty".to_string());
    }

    let mut spec = CommandSpec {
        binary: config.binary.clone(),
        env: vec![(DEPTH_ENV, "1")],
        cwd: call.work_dir.clone(),
        ..Default::default()
    };
    let resume = call.session_id.as_deref();
    let effort = call.effort.as_deref();
    let mut prompt = call.prompt.clone();

    let mut args = Args::default();
    match config.backend {
        Backend::Claude => {
            args.add(["-p", "--output-format", "stream-json", "--verbose"]);
            match access {
                // The tool list is what enforces this level: dontAsk alone
                // still runs whatever the user's settings pre-approve.
                AccessLevel::ReadOnly => args.add([
                    "--tools",
                    CLAUDE_READ_ONLY_TOOLS,
                    "--permission-mode",
                    "dontAsk",
                    "--strict-mcp-config",
                    // Hooks in the settings of the directory it runs in would
                    // execute commands, and a client can choose the directory.
                    "--setting-sources",
                    "user",
                ]),
                AccessLevel::WorkspaceWrite => args.add(["--permission-mode", "acceptEdits"]),
                AccessLevel::Full => args.add(["--dangerously-skip-permissions"]),
            }
            args.option("--model", model);
            if let Some(level) = effort {
                const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
                if !LEVELS.contains(&level) {
                    return Err(format!(
                        "claude does not support effort '{level}'; use one of: {}",
                        LEVELS.join(", ")
                    ));
                }
                args.add(["--effort", level]);
            }
            args.option("--resume", resume);
            // A resumed session keeps the system prompt it started with, so
            // new instructions have to travel with the message.
            if let (Some(system), None) = (&call.system_prompt, resume) {
                let file = private_file("txt", system)?;
                args.path("--append-system-prompt-file", &file);
                spec.files.push(file);
            } else {
                prompt = with_system_prompt(prompt, call.system_prompt.as_deref());
            }
            spec.stdin = Some(prompt);
        }
        Backend::Codex => {
            let sandbox = match access {
                AccessLevel::ReadOnly => "read-only",
                AccessLevel::WorkspaceWrite => "workspace-write",
                AccessLevel::Full => "danger-full-access",
            };
            args.add(["exec", "--sandbox", sandbox]);
            if resume.is_some() {
                // A resumed session returns to its old directory unless told
                // otherwise. Both flags must come before the subcommand.
                if let Some(dir) = &call.work_dir {
                    args.add(["--cd"]);
                    args.0.push(dir.display().to_string());
                }
                args.add(["resume"]);
            }
            args.add(["--json", "--skip-git-repo-check"]);
            args.option("--model", model);
            args.option("--effort", effort);
            args.add(resume);
            args.add(["-"]);
            spec.stdin = Some(with_system_prompt(prompt, call.system_prompt.as_deref()));
        }
        Backend::Gemini => {
            if effort.is_some() {
                return Err(
                    "gemini has no effort setting; leave out `effort` or choose another backend"
                        .to_string(),
                );
            }
            args.add(["--output-format", "json", "--skip-trust", "--approval-mode"]);
            match access {
                AccessLevel::ReadOnly => {
                    // No server is called "none", so none are started.
                    args.add(["default", "--allowed-mcp-server-names", "none"]);
                    let file = private_file("toml", GEMINI_READ_ONLY_POLICY)?;
                    args.path("--admin-policy", &file);
                    spec.files.push(file);
                }
                AccessLevel::WorkspaceWrite => args.add(["auto_edit"]),
                AccessLevel::Full => args.add(["yolo"]),
            }
            args.option("--model", model);
            args.option("--resume", resume);
            spec.stdin = Some(with_system_prompt(prompt, call.system_prompt.as_deref()));
        }
        Backend::Grok => {
            args.add(["--output-format", "streaming-messages-json"]);
            match access {
                // Not `--sandbox read-only`: on Linux it refuses to start
                // without bubblewrap. Without shell, edit and MCP tools there
                // is nothing left that could write.
                AccessLevel::ReadOnly => args.add([
                    "--permission-mode",
                    "dontAsk",
                    "--tools",
                    GROK_READ_ONLY_TOOLS,
                    "--deny",
                    "mcp__*",
                ]),
                // Here only the sandbox keeps edits inside the directory.
                AccessLevel::WorkspaceWrite => {
                    args.add(["--sandbox", "workspace", "--permission-mode", "acceptEdits"]);
                }
                AccessLevel::Full => args.add(["--always-approve"]),
            }
            args.option("--model", model);
            args.option("--effort", effort);
            args.option("--resume", resume);
            // Grok does not read stdin in headless mode.
            prompt = with_system_prompt(prompt, call.system_prompt.as_deref());
            check_prompt_size(&prompt)?;
            let file = private_file("txt", &prompt)?;
            args.path("--prompt-file", &file);
            spec.files.push(file);
            // Grok also loads Claude's MCP servers, this bridge among them.
            spec.env.push(("GROK_CLAUDE_MCPS_ENABLED", "false"));
        }
        Backend::Ollama => {
            if resume.is_some() {
                return Err("ollama cannot resume sessions; leave out `session_id`".to_string());
            }
            args.add(["run", "--hidethinking"]);
            if let Some(level) = effort {
                args.0.push(format!("--think={level}"));
            }
            args.add(model);
            spec.stdin = Some(with_system_prompt(prompt, call.system_prompt.as_deref()));
        }
    }
    if let Some(prompt) = &spec.stdin {
        check_prompt_size(prompt)?;
    }
    spec.args = args.0;
    Ok(spec)
}

/// Command-line arguments under construction.
#[derive(Default)]
struct Args(Vec<String>);

impl Args {
    fn add<'a>(&mut self, args: impl IntoIterator<Item = &'a str>) {
        self.0.extend(args.into_iter().map(str::to_string));
    }

    fn option(&mut self, flag: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.add([flag, value]);
        }
    }

    fn path(&mut self, flag: &str, file: &PrivateFile) {
        self.add([flag]);
        self.0.push(file.path().display().to_string());
    }
}

fn private_file(extension: &str, contents: &str) -> Result<PrivateFile, String> {
    PrivateFile::create(extension, contents)
        .map_err(|e| format!("could not write a temporary file for the backend: {e}"))
}

/// Prepend a system prompt for CLIs without a way to pass one separately.
fn with_system_prompt(prompt: String, system_prompt: Option<&str>) -> String {
    match system_prompt {
        Some(system) => format!("SYSTEM: {system}\n\nTASK: {prompt}"),
        None => prompt,
    }
}

fn check_prompt_size(prompt: &str) -> Result<(), String> {
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(format!(
            "the prompt is {} bytes; the limit is {MAX_PROMPT_BYTES}",
            prompt.len()
        ));
    }
    Ok(())
}

/// Check a value that becomes a command-line argument. One that starts with a
/// dash would be read as a flag, which could lift the access restrictions.
fn check_token(what: &str, value: Option<&str>) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let valid = !value.is_empty()
        && !value.starts_with('-')
        && value.chars().count() <= MAX_TOKEN_CHARS
        && !value.chars().any(|c| c.is_whitespace() || c.is_control());
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid {what}: it must be 1 to {MAX_TOKEN_CHARS} characters, \
             without spaces, and must not start with '-'"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVELS: [AccessLevel; 3] = [
        AccessLevel::ReadOnly,
        AccessLevel::WorkspaceWrite,
        AccessLevel::Full,
    ];

    fn config(name: &str) -> BackendConfig {
        BackendConfig::for_test(name).unwrap()
    }

    fn hello() -> Invocation {
        Invocation {
            prompt: "hello".to_string(),
            ..Default::default()
        }
    }

    /// The arguments, with temporary file paths replaced by their extension.
    fn args(name: &str, call: &Invocation, access: AccessLevel) -> String {
        let spec = build_command(&config(name), call, access).unwrap();
        let mut line = spec.args.join(" ");
        for file in &spec.files {
            let path = file.path();
            let extension = path.extension().unwrap().to_str().unwrap();
            line = line.replace(path.to_str().unwrap(), &format!("FILE.{extension}"));
        }
        line
    }

    #[test]
    fn claude_command_lines() {
        assert_eq!(
            LEVELS.map(|access| args("claude", &hello(), access)),
            [
                "-p --output-format stream-json --verbose \
                 --tools Read,Grep,Glob,WebSearch,WebFetch \
                 --permission-mode dontAsk --strict-mcp-config --setting-sources user",
                "-p --output-format stream-json --verbose --permission-mode acceptEdits",
                "-p --output-format stream-json --verbose --dangerously-skip-permissions",
            ]
        );
    }

    #[test]
    fn codex_command_lines() {
        assert_eq!(
            LEVELS.map(|access| args("codex", &hello(), access)),
            [
                "exec --sandbox read-only --json --skip-git-repo-check -",
                "exec --sandbox workspace-write --json --skip-git-repo-check -",
                "exec --sandbox danger-full-access --json --skip-git-repo-check -",
            ]
        );
    }

    #[test]
    fn gemini_command_lines() {
        assert_eq!(
            LEVELS.map(|access| args("gemini", &hello(), access)),
            [
                "--output-format json --skip-trust --approval-mode default \
                 --allowed-mcp-server-names none --admin-policy FILE.toml",
                "--output-format json --skip-trust --approval-mode auto_edit",
                "--output-format json --skip-trust --approval-mode yolo",
            ]
        );
    }

    #[test]
    fn grok_command_lines() {
        assert_eq!(
            LEVELS.map(|access| args("grok", &hello(), access)),
            [
                "--output-format streaming-messages-json --permission-mode dontAsk \
                 --tools read_file,grep,list_dir,web_search,web_fetch \
                 --deny mcp__* --prompt-file FILE.txt",
                "--output-format streaming-messages-json --sandbox workspace \
                 --permission-mode acceptEdits --prompt-file FILE.txt",
                "--output-format streaming-messages-json --always-approve \
                 --prompt-file FILE.txt",
            ]
        );
    }

    #[test]
    fn ollama_command_line_is_the_same_at_every_level() {
        for access in LEVELS {
            assert_eq!(
                args("ollama", &hello(), access),
                "run --hidethinking gemma4"
            );
        }
    }

    #[test]
    fn options_reach_each_cli() {
        let call = Invocation {
            model: Some("m1".to_string()),
            effort: Some("high".to_string()),
            session_id: Some("s1".to_string()),
            work_dir: Some(PathBuf::from("/work")),
            ..hello()
        };
        let access = AccessLevel::WorkspaceWrite;
        assert_eq!(
            args("claude", &call, access),
            "-p --output-format stream-json --verbose --permission-mode acceptEdits \
             --model m1 --effort high --resume s1"
        );
        assert_eq!(
            args("codex", &call, access),
            "exec --sandbox workspace-write --cd /work resume --json \
             --skip-git-repo-check --model m1 --effort high s1 -"
        );
        assert_eq!(
            args("grok", &call, access),
            "--output-format streaming-messages-json --sandbox workspace \
             --permission-mode acceptEdits --model m1 --effort high --resume s1 \
             --prompt-file FILE.txt"
        );

        let without_effort = Invocation {
            effort: None,
            ..call.clone()
        };
        assert_eq!(
            args("gemini", &without_effort, access),
            "--output-format json --skip-trust --approval-mode auto_edit \
             --model m1 --resume s1"
        );
        let without_session = Invocation {
            session_id: None,
            ..call
        };
        assert_eq!(
            args("ollama", &without_session, access),
            "run --hidethinking --think=high m1"
        );
    }

    #[test]
    fn unsupported_options_are_refused() {
        let error = |name: &str, call: &Invocation| {
            build_command(&config(name), call, AccessLevel::ReadOnly).unwrap_err()
        };
        let effort = |level: &str| Invocation {
            effort: Some(level.to_string()),
            ..hello()
        };
        assert!(error("gemini", &effort("high")).contains("no effort setting"));
        assert!(error("claude", &effort("turbo")).contains("low, medium, high"));
        let session = Invocation {
            session_id: Some("s1".to_string()),
            ..hello()
        };
        assert!(error("ollama", &session).contains("cannot resume"));
    }

    #[test]
    fn values_cannot_smuggle_flags() {
        for value in ["--dangerously-skip-permissions", "-c", "", "a b", "a\nb"] {
            let value = Some(value.to_string());
            for call in [
                Invocation {
                    model: value.clone(),
                    ..hello()
                },
                Invocation {
                    effort: value.clone(),
                    ..hello()
                },
                Invocation {
                    session_id: value.clone(),
                    ..hello()
                },
            ] {
                let result = build_command(&config("codex"), &call, AccessLevel::ReadOnly);
                assert!(result.unwrap_err().contains("invalid"), "{value:?}");
            }
        }
    }

    #[test]
    fn prompts_stay_out_of_the_argument_list() {
        let call = Invocation {
            prompt: "PROMPT-TEXT".to_string(),
            system_prompt: Some("SYSTEM-TEXT".to_string()),
            ..Default::default()
        };
        for spec in BACKEND_SPECS {
            let command = build_command(&config(spec.name), &call, AccessLevel::ReadOnly).unwrap();
            assert!(
                !command.args.iter().any(|arg| arg.contains("-TEXT")),
                "{}: {:?}",
                spec.name,
                command.args
            );
            let delivered: String = command
                .files
                .iter()
                .map(|file| std::fs::read_to_string(file.path()).unwrap())
                .chain(command.stdin.clone())
                .collect();
            assert!(delivered.contains("PROMPT-TEXT"), "{}", spec.name);
            assert!(delivered.contains("SYSTEM-TEXT"), "{}", spec.name);
        }
    }

    #[test]
    fn resumed_claude_session_gets_system_prompt_in_the_message() {
        let call = Invocation {
            system_prompt: Some("be brief".to_string()),
            session_id: Some("s1".to_string()),
            ..hello()
        };
        let spec = build_command(&config("claude"), &call, AccessLevel::ReadOnly).unwrap();
        assert!(spec.files.is_empty());
        assert_eq!(
            spec.stdin.as_deref(),
            Some("SYSTEM: be brief\n\nTASK: hello")
        );
    }

    #[test]
    fn prompt_size_is_checked() {
        for name in ["codex", "grok"] {
            for (prompt, expected) in [
                ("x".repeat(MAX_PROMPT_BYTES + 1), "limit is"),
                (" \n".to_string(), "empty"),
            ] {
                let call = Invocation {
                    prompt,
                    ..Default::default()
                };
                let error = build_command(&config(name), &call, AccessLevel::ReadOnly).unwrap_err();
                assert!(error.contains(expected), "{name}: {error}");
            }
        }
    }

    #[test]
    fn children_are_marked_as_nested() {
        for spec in BACKEND_SPECS {
            let command = build_command(&config(spec.name), &hello(), AccessLevel::Full).unwrap();
            assert!(command.env.contains(&(DEPTH_ENV, "1")), "{}", spec.name);
        }
        let grok = build_command(&config("grok"), &hello(), AccessLevel::Full).unwrap();
        assert!(grok.env.contains(&("GROK_CLAUDE_MCPS_ENABLED", "false")));
    }

    #[test]
    fn test_all_backend_specs_returns_all() {
        let specs = all_backend_specs();
        assert_eq!(specs.len(), BACKEND_SPECS.len());
        assert_eq!(specs[0], ("gemini", "Gemini CLI", Some("GEMINI_API_KEY")));
    }

    #[test]
    fn test_discover_backends_empty_filter_returns_all_available() {
        let backends = discover_backends(&[]);
        for b in &backends {
            assert!(!b.binary.is_empty());
        }
    }
}
