//! The result of a backend call, and the shape in which clients receive it.

use std::future::Future;
use std::time::Duration;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::backends::{build_command, BackendConfig, Invocation};
use super::exec::{End, ExecOutput, Executor, Running};
use super::parsers::{parse_output, ParsedOutput, TokenUsage, ToolUsageEntry};
use crate::config::schema::AccessLevel;

/// Longest error message or stderr excerpt returned to a client.
const MAX_ERROR_CHARS: usize = 4_000;

/// Longest tool input, as JSON, returned in verbose results.
const MAX_TOOL_INPUT_CHARS: usize = 500;

/// Most tool uses returned in verbose results.
const MAX_TOOL_ENTRIES: usize = 200;

/// Where a backend call stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Completed,
    Failed,
    TimedOut,
    Killed,
}

/// A backend call in progress.
pub struct Call {
    config: BackendConfig,
    /// Model named by the call or the bridge, for CLIs that do not report one.
    model: Option<String>,
    resumed: bool,
    process: Running,
}

impl Call {
    pub fn start(
        executor: &Executor,
        config: &BackendConfig,
        call: &Invocation,
        access: AccessLevel,
    ) -> Result<Self, String> {
        let spec = build_command(config, call, access)?;
        // Arguments hold no prompt text, so they are safe to log.
        tracing::debug!("starting {} {:?}", spec.binary, spec.args);
        Ok(Self {
            process: executor.start(spec)?,
            config: config.clone(),
            model: call.model.clone().or_else(|| config.default_model.clone()),
            resumed: call.session_id.is_some(),
        })
    }

    pub fn backend(&self) -> &'static str {
        self.config.name
    }

    /// Wait for the backend, stopping it on timeout or when `cancel` resolves.
    pub async fn finish(self, timeout: Duration, cancel: impl Future<Output = ()>) -> Outcome {
        let output = self.process.finish(timeout, cancel).await;
        let parsed = parse_output(
            self.config.backend,
            &output.stdout,
            &output.stderr,
            self.resumed,
        );
        let mut outcome = Outcome::new(self.config.name, parsed, output, timeout);
        outcome.model = outcome.model.or(self.model);
        tracing::debug!(
            "{} finished: {:?} after {:?}",
            outcome.backend,
            outcome.status,
            outcome.duration
        );
        outcome
    }
}

/// A finished backend call.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub backend: &'static str,
    pub status: Status,
    pub text: String,
    pub error: Option<String>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub usage: Option<TokenUsage>,
    pub cost_usd: Option<f64>,
    pub tool_usage: Vec<ToolUsageEntry>,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub output_truncated: bool,
    pub duration: Duration,
}

impl Outcome {
    fn new(
        backend: &'static str,
        parsed: ParsedOutput,
        output: ExecOutput,
        timeout: Duration,
    ) -> Self {
        let stderr = strip_ansi(&output.stderr);
        let reported = parsed.error;
        let problem = parsed.problem.map(str::to_string);
        let (status, exit_code, error) = match output.end {
            End::Exited { code: Some(0) } => match reported.or(problem) {
                None => (Status::Completed, Some(0), None),
                Some(reason) => (
                    Status::Failed,
                    Some(0),
                    Some(format!("{backend} failed: {reason}")),
                ),
            },
            End::Exited { code } => {
                let how = match code {
                    Some(code) => format!("exit code {code}"),
                    None => "killed by a signal".to_string(),
                };
                // A CLI that dies early explains itself on stderr, which says
                // more than the fact that its output is incomplete.
                let stderr = Some(stderr.trim()).filter(|s| !s.is_empty());
                let error = match reported.or(stderr.map(str::to_string)).or(problem) {
                    Some(reason) => format!("{backend} failed ({how}): {reason}"),
                    None => format!("{backend} failed ({how})"),
                };
                (Status::Failed, code, Some(error))
            }
            End::TimedOut => (
                Status::TimedOut,
                None,
                Some(format!(
                    "{backend} was stopped after the {}s timeout",
                    timeout.as_secs()
                )),
            ),
            End::Cancelled => (
                Status::Killed,
                None,
                Some(format!("{backend} was stopped on request")),
            ),
        };
        Self {
            backend,
            status,
            text: parsed.text,
            error: error.map(|error| excerpt(&error)),
            session_id: parsed.session_id,
            model: parsed.model,
            usage: parsed.usage,
            cost_usd: parsed.cost_usd,
            tool_usage: parsed.tool_usage,
            stderr,
            exit_code,
            output_truncated: output.stdout_truncated,
            duration: output.duration,
        }
    }

    /// The part of this result that starts at character `offset`.
    pub fn page(&self, offset: usize, max_chars: usize, verbose: bool) -> BackendReply {
        let total_chars = self.text.chars().count();
        let result: String = self.text.chars().skip(offset).take(max_chars).collect();
        let end = offset.saturating_add(max_chars);
        BackendReply {
            task_id: None,
            backend: self.backend.to_string(),
            status: self.status,
            result,
            error: self.error.clone(),
            session_id: self.session_id.clone(),
            model: self.model.clone(),
            usage: self.usage.clone(),
            cost_usd: self.cost_usd,
            duration_ms: millis(self.duration),
            exit_code: self.exit_code,
            total_chars,
            next_offset: (end < total_chars).then_some(end),
            output_truncated: self.output_truncated,
            note: None,
            tool_usage: verbose.then(|| {
                self.tool_usage
                    .iter()
                    .take(MAX_TOOL_ENTRIES)
                    .map(shorten)
                    .collect()
            }),
            stderr: (verbose && !self.stderr.trim().is_empty()).then(|| excerpt(&self.stderr)),
        }
    }
}

/// The result of a backend call. Every tool that returns one uses this shape,
/// whichever backend answered.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BackendReply {
    /// Set for background tasks, and for results too long to return at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub backend: String,
    pub status: Status,
    /// The backend's answer, or the requested part of it. Can hold a partial
    /// answer when the status is not "completed".
    pub result: String,
    /// What went wrong, when the status is "failed", "timed_out" or "killed".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Pass this as `session_id` to continue the conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    /// Cost of this call in US dollars, when the backend reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Length of the whole answer in characters.
    pub total_chars: usize,
    /// Set when more of the answer is left. Pass it as `offset` to get_result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    /// The backend printed so much that part of its output was dropped.
    pub output_truncated: bool,
    /// How to get the rest of a long answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Tools the backend used (only with `verbose`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_usage: Option<Vec<ToolUsageEntry>>,
    /// The end of the backend's diagnostic output (only with `verbose`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
}

impl BackendReply {
    /// The reply for a task that has not finished.
    pub fn running(backend: &str, elapsed: Duration) -> Self {
        Self {
            task_id: None,
            backend: backend.to_string(),
            status: Status::Running,
            result: String::new(),
            error: None,
            session_id: None,
            model: None,
            usage: None,
            cost_usd: None,
            duration_ms: millis(elapsed),
            exit_code: None,
            total_chars: 0,
            next_offset: None,
            output_truncated: false,
            note: None,
            tool_usage: None,
            stderr: None,
        }
    }
}

pub fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn shorten(entry: &ToolUsageEntry) -> ToolUsageEntry {
    let input = entry.input.as_ref().map(|input| {
        let json = input.to_string();
        if json.chars().count() <= MAX_TOOL_INPUT_CHARS {
            input.clone()
        } else {
            let start: String = json.chars().take(MAX_TOOL_INPUT_CHARS).collect();
            Value::String(format!("{start}..."))
        }
    });
    ToolUsageEntry {
        name: entry.name.clone(),
        input,
    }
}

/// The end of a long message, which is where CLIs put the actual error.
fn excerpt(text: &str) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(MAX_ERROR_CHARS);
    if skip == 0 {
        return text.to_string();
    }
    let end: String = text.chars().skip(skip).collect();
    format!("...{end}")
}

/// Remove terminal escape sequences (colours, cursor movement).
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        // CSI sequences end at the first byte in '@'..='~'. Others are two
        // characters long.
        if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(end: End, parsed: ParsedOutput, stdout: &str, stderr: &str) -> Outcome {
        let output = ExecOutput {
            end,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            stdout_truncated: false,
            duration: Duration::from_millis(5),
        };
        Outcome::new("codex", parsed, output, Duration::from_secs(9))
    }

    fn error(message: &str) -> ParsedOutput {
        ParsedOutput {
            error: Some(message.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn exit_status_decides_the_state() {
        let ok = outcome(
            End::Exited { code: Some(0) },
            ParsedOutput::default(),
            "",
            "noise",
        );
        assert_eq!((ok.status, ok.error), (Status::Completed, None));

        let failed = outcome(
            End::Exited { code: Some(2) },
            ParsedOutput::default(),
            "x",
            "\u{1b}[31mbad flag\u{1b}[0m\n",
        );
        assert_eq!(failed.status, Status::Failed);
        assert_eq!(
            failed.error.as_deref(),
            Some("codex failed (exit code 2): bad flag")
        );

        let silent = outcome(
            End::Exited { code: Some(1) },
            ParsedOutput::default(),
            "",
            "",
        );
        assert_eq!(silent.error.as_deref(), Some("codex failed (exit code 1)"));
    }

    #[test]
    fn reported_errors_fail_the_call_even_with_exit_code_zero() {
        let failed = outcome(End::Exited { code: Some(0) }, error("quota"), "{}", "");
        assert_eq!(failed.status, Status::Failed);
        assert_eq!(failed.error.as_deref(), Some("codex failed: quota"));
    }

    #[test]
    fn stderr_explains_an_early_exit() {
        let failed = outcome(
            End::Exited { code: Some(1) },
            ParsedOutput {
                problem: Some("the output ended early"),
                ..Default::default()
            },
            "",
            "Not inside a trusted directory",
        );
        assert_eq!(
            failed.error.as_deref(),
            Some("codex failed (exit code 1): Not inside a trusted directory")
        );
    }

    #[test]
    fn stopping_is_reported() {
        let timed_out = outcome(End::TimedOut, error("ended"), "", "");
        assert_eq!(timed_out.status, Status::TimedOut);
        assert!(timed_out.error.unwrap().contains("9s timeout"));
        let killed = outcome(End::Cancelled, error("ended"), "", "");
        assert_eq!(killed.status, Status::Killed);
    }

    #[test]
    fn pages_cover_the_text_without_splitting_characters() {
        let text = "a\u{20ac}\u{1f600}bc";
        let parsed = ParsedOutput {
            text: text.to_string(),
            ..Default::default()
        };
        let outcome = outcome(End::Exited { code: Some(0) }, parsed, "", "");
        let mut offset = 0;
        let mut joined = String::new();
        loop {
            let page = outcome.page(offset, 2, false);
            assert_eq!(page.total_chars, 5);
            joined.push_str(&page.result);
            match page.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(joined, text);
        assert_eq!(outcome.page(9, 2, false).result, "");
    }

    #[test]
    fn verbose_output_is_bounded() {
        let parsed = ParsedOutput {
            tool_usage: vec![
                ToolUsageEntry {
                    name: "Write".to_string(),
                    input: Some(Value::String("x".repeat(10_000))),
                };
                MAX_TOOL_ENTRIES + 1
            ],
            ..Default::default()
        };
        let outcome = outcome(
            End::Exited { code: Some(0) },
            parsed,
            "",
            &"e".repeat(10_000),
        );
        let quiet = outcome.page(0, 10, false);
        assert!(quiet.tool_usage.is_none() && quiet.stderr.is_none());
        let verbose = outcome.page(0, 10, true);
        let tools = verbose.tool_usage.unwrap();
        assert_eq!(tools.len(), MAX_TOOL_ENTRIES);
        assert!(tools[0].input.as_ref().unwrap().to_string().len() < 600);
        assert!(verbose.stderr.unwrap().len() < 5_000);
    }
}
