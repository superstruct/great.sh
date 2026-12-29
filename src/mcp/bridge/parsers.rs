//! Reads each CLI's output into one common shape.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::backends::Backend;

/// What a backend's output says about the run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedOutput {
    /// The final answer. May hold a partial answer when `error` is set.
    pub text: String,
    /// The failure the backend reported, if any.
    pub error: Option<String>,
    /// Set when the output is not what a finished run prints.
    pub problem: Option<&'static str>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub usage: Option<TokenUsage>,
    pub cost_usd: Option<f64>,
    pub tool_usage: Vec<ToolUsageEntry>,
}

/// Tokens used by one call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, JsonSchema)]
pub struct TokenUsage {
    /// All input tokens, including cached ones.
    pub input_tokens: u64,
    /// Input tokens served from the provider's cache.
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
}

/// A tool the backend used while answering.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ToolUsageEntry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

/// Parse a finished run. `resumed` says whether it continued a session.
pub fn parse_output(backend: Backend, stdout: &str, stderr: &str, resumed: bool) -> ParsedOutput {
    match backend {
        Backend::Claude | Backend::Grok => parse_messages_stream(stdout, resumed),
        Backend::Codex => parse_codex(stdout),
        Backend::Gemini => parse_gemini(stdout, stderr),
        Backend::Ollama => parse_ollama(stdout),
    }
}

/// The JSON objects in a stream with one per line. Other lines are skipped.
fn json_lines(raw: &str) -> impl Iterator<Item = Value> + '_ {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(Value::is_object)
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn u64_at(value: &Value, pointer: &str) -> u64 {
    value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

/// Usage of zero tokens means the backend did not know.
fn known(usage: TokenUsage) -> Option<TokenUsage> {
    (usage != TokenUsage::default()).then_some(usage)
}

/// Parse Claude's `stream-json`, which Grok's `streaming-messages-json` copies.
fn parse_messages_stream(raw: &str, resumed: bool) -> ParsedOutput {
    let mut out = ParsedOutput::default();
    let mut last_message = String::new();
    let mut finished = false;

    for event in json_lines(raw) {
        if let Some(id) = str_at(&event, "/session_id") {
            out.session_id = Some(id.to_string());
        }
        match str_at(&event, "/type") {
            Some("system") => {
                if let Some(model) = str_at(&event, "/model").filter(|m| *m != "unknown") {
                    out.model = Some(model.to_string());
                }
            }
            Some("assistant") => {
                let blocks = event
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                let mut text = Vec::new();
                for block in blocks {
                    match str_at(block, "/type") {
                        Some("text") => text.extend(str_at(block, "/text")),
                        Some("tool_use") => {
                            if let Some(name) = str_at(block, "/name") {
                                out.tool_usage.push(ToolUsageEntry {
                                    name: name.to_string(),
                                    input: block.get("input").cloned(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                // Messages with a parent come from subagents.
                if !text.is_empty() && str_at(&event, "/parent_tool_use_id").is_none() {
                    last_message = text.join("\n");
                }
            }
            Some("result") => {
                finished = true;
                read_messages_result(&event, resumed, &mut out);
            }
            _ => {}
        }
    }

    if !finished {
        out.problem = Some("the output ended without a result");
    }
    if (out.error.is_some() || !finished) && out.text.is_empty() {
        // Claude also reports an API error as if it were the last message.
        if out.error.as_deref() != Some(last_message.as_str()) {
            out.text = last_message;
        }
    }
    out
}

fn read_messages_result(event: &Value, resumed: bool, out: &mut ParsedOutput) {
    let subtype = str_at(event, "/subtype").unwrap_or("success");
    let result = str_at(event, "/result").unwrap_or_default();
    // A failed API request has subtype "success", with is_error set and the
    // error in `result`. Other failures have no `result`.
    if event.get("is_error").and_then(Value::as_bool) == Some(true) || subtype != "success" {
        let errors: Vec<&str> = event
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.text = String::new();
        out.error = Some(if !errors.is_empty() {
            errors.join("\n")
        } else if !result.is_empty() {
            result.to_string()
        } else {
            subtype.to_string()
        });
    } else {
        out.text = result.to_string();
        out.error = None;
    }

    // A resumed run reports totals for the whole conversation. The per-model
    // breakdown since the last result covers just this one.
    if let Some(models) = event
        .get("model_usage_since_last_result")
        .and_then(Value::as_object)
    {
        let mut usage = out.usage.take().unwrap_or_default();
        let mut cost = out.cost_usd.unwrap_or(0.0);
        for model in models.values() {
            let cached = u64_at(model, "/cacheReadInputTokens");
            usage.cached_input_tokens += cached;
            usage.input_tokens +=
                u64_at(model, "/inputTokens") + u64_at(model, "/cacheCreationInputTokens") + cached;
            usage.output_tokens += u64_at(model, "/outputTokens");
            cost += model.get("costUSD").and_then(Value::as_f64).unwrap_or(0.0);
        }
        out.usage = known(usage);
        out.cost_usd = Some(cost).filter(|cost| *cost > 0.0);
    } else {
        let cached = u64_at(event, "/usage/cache_read_input_tokens");
        out.usage = known(TokenUsage {
            input_tokens: u64_at(event, "/usage/input_tokens")
                + u64_at(event, "/usage/cache_creation_input_tokens")
                + cached,
            cached_input_tokens: cached,
            output_tokens: u64_at(event, "/usage/output_tokens"),
        });
        out.cost_usd = event
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .filter(|cost| *cost > 0.0 && !resumed);
    }
}

/// Parse the events of `codex exec --json`.
fn parse_codex(raw: &str) -> ParsedOutput {
    let mut out = ParsedOutput::default();
    let mut completed = false;

    for event in json_lines(raw) {
        match str_at(&event, "/type") {
            Some("thread.started") => {
                out.session_id = str_at(&event, "/thread_id").map(str::to_string);
            }
            Some("item.completed") => match str_at(&event, "/item/type") {
                Some("agent_message") => {
                    out.text = str_at(&event, "/item/text").unwrap_or_default().to_string();
                }
                Some("command_execution") => out.tool_usage.push(ToolUsageEntry {
                    name: "shell".to_string(),
                    input: event.pointer("/item/command").cloned(),
                }),
                Some("mcp_tool_call") => out.tool_usage.push(ToolUsageEntry {
                    name: [str_at(&event, "/item/server"), str_at(&event, "/item/tool")]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join("."),
                    input: event.pointer("/item/arguments").cloned(),
                }),
                Some("web_search") => out.tool_usage.push(ToolUsageEntry {
                    name: "web_search".to_string(),
                    input: event.pointer("/item/query").cloned(),
                }),
                Some("file_change") => out.tool_usage.push(ToolUsageEntry {
                    name: "file_change".to_string(),
                    input: event.pointer("/item/changes").cloned(),
                }),
                // Items of type "error" are warnings about the setup.
                _ => {}
            },
            Some("turn.completed") => {
                completed = true;
                // Codex reports lost connections as errors, then retries.
                out.error = None;
                out.usage = known(TokenUsage {
                    input_tokens: u64_at(&event, "/usage/input_tokens"),
                    cached_input_tokens: u64_at(&event, "/usage/cached_input_tokens"),
                    output_tokens: u64_at(&event, "/usage/output_tokens"),
                });
            }
            Some("turn.failed") => {
                completed = false;
                out.error = str_at(&event, "/error/message")
                    .map(unwrap_api_error)
                    .or(out.error);
            }
            Some("error") => {
                out.error = str_at(&event, "/message").map(unwrap_api_error);
            }
            _ => {}
        }
    }

    if !completed && out.error.is_none() {
        out.problem = Some("the output ended before the turn completed");
    }
    out
}

/// Codex sometimes passes on an API error as raw JSON. Take the message out.
fn unwrap_api_error(message: &str) -> String {
    serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|error| {
            ["/error/message", "/message", "/detail"]
                .iter()
                .find_map(|path| str_at(&error, path).map(str::to_string))
        })
        .unwrap_or_else(|| message.to_string())
}

/// Parse Gemini's single JSON object, which goes to stderr when it fails.
fn parse_gemini(stdout: &str, stderr: &str) -> ParsedOutput {
    let Some(report) = gemini_report(stdout).or_else(|| gemini_report(stderr)) else {
        return ParsedOutput {
            text: stdout.trim().to_string(),
            problem: Some("the output was not the expected JSON"),
            ..Default::default()
        };
    };

    let error = report.get("error").filter(|e| !e.is_null()).map(|error| {
        str_at(error, "/message")
            .map(str::to_string)
            .unwrap_or_else(|| error.to_string())
    });
    let mut usage = TokenUsage::default();
    let mut model: Option<(&String, u64)> = None;
    let models = report.pointer("/stats/models").and_then(Value::as_object);
    for (name, stats) in models.into_iter().flatten() {
        usage.input_tokens += u64_at(stats, "/tokens/prompt");
        usage.cached_input_tokens += u64_at(stats, "/tokens/cached");
        usage.output_tokens +=
            u64_at(stats, "/tokens/candidates") + u64_at(stats, "/tokens/thoughts");
        // Smaller models do side jobs such as routing. Name the main one.
        let requests = u64_at(stats, "/roles/main/totalRequests");
        if requests > 0 && model.is_none_or(|(_, most)| requests > most) {
            model = Some((name, requests));
        }
    }
    let mut tool_usage = Vec::new();
    let tools = report
        .pointer("/stats/tools/byName")
        .and_then(Value::as_object);
    for (name, stats) in tools.into_iter().flatten() {
        for _ in 0..u64_at(stats, "/count").min(1000) {
            tool_usage.push(ToolUsageEntry {
                name: name.clone(),
                input: None,
            });
        }
    }

    ParsedOutput {
        text: str_at(&report, "/response").unwrap_or_default().to_string(),
        error,
        session_id: str_at(&report, "/session_id").map(str::to_string),
        model: model.map(|(name, _)| name.clone()),
        usage: known(usage),
        tool_usage,
        ..Default::default()
    }
}

/// Find Gemini's report in `raw`, which may hold log lines and other JSON.
fn gemini_report(raw: &str) -> Option<Value> {
    let mut offset = 0;
    for line in raw.split_inclusive('\n') {
        if line.starts_with('{') {
            let mut values = serde_json::Deserializer::from_str(&raw[offset..]).into_iter();
            if let Some(Ok(value)) = values.next() {
                let value: Value = value;
                if value.get("response").or(value.get("error")).is_some() {
                    return Some(value);
                }
            }
        }
        offset += line.len();
    }
    None
}

/// Ollama prints just the answer.
fn parse_ollama(stdout: &str) -> ParsedOutput {
    let text = stdout.trim().to_string();
    // This one failure is printed as if it were an answer, with exit code 0.
    if text.starts_with("You need to be signed in to Ollama") {
        return ParsedOutput {
            error: Some(text),
            ..Default::default()
        };
    }
    ParsedOutput {
        problem: text.is_empty().then_some("the model returned no text"),
        text,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../../tests/fixtures/bridge/", $name))
        };
    }

    const SESSION: Option<&str> = Some("00000000-0000-4000-8000-000000000003");

    fn parse(backend: Backend, stdout: &str) -> ParsedOutput {
        parse_output(backend, stdout, "", false)
    }

    fn usage(input: u64, cached: u64, output: u64) -> Option<TokenUsage> {
        Some(TokenUsage {
            input_tokens: input,
            cached_input_tokens: cached,
            output_tokens: output,
        })
    }

    #[test]
    fn claude_success() {
        let out = parse(Backend::Claude, fixture!("claude-success.jsonl"));
        assert_eq!(out.text, "ok");
        assert_eq!(out.error, None);
        assert_eq!(out.session_id.as_deref(), SESSION);
        assert_eq!(out.model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(out.usage, usage(36_069, 14_005, 4));
        assert_eq!(out.cost_usd, Some(0.179385));
    }

    #[test]
    fn claude_resumed_run_reports_only_its_own_cost() {
        let raw = fixture!("claude-resumed.jsonl");
        let out = parse_output(Backend::Claude, raw, "", true);
        assert_eq!(out.text, "ok");
        assert_eq!(out.usage, usage(37_251, 36_067, 4));
        let cost = out.cost_usd.unwrap();
        assert!((cost - 0.0167574).abs() < 1e-9, "{cost}");

        // Without the breakdown, the cumulative total would be misleading.
        let raw = raw.replace("model_usage_since_last_result", "other");
        assert_eq!(parse_output(Backend::Claude, &raw, "", true).cost_usd, None);
    }

    #[test]
    fn claude_api_error_is_not_an_answer() {
        let raw = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"API Error: 401"}]},"parent_tool_use_id":null}
{"type":"result","subtype":"success","is_error":true,"result":"API Error: 401","session_id":"s"}"#;
        let out = parse(Backend::Claude, raw);
        assert_eq!(out.error.as_deref(), Some("API Error: 401"));
        assert_eq!(out.text, "");
    }

    #[test]
    fn claude_failure_without_result_keeps_the_partial_answer() {
        let raw = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"so far"},{"type":"tool_use","name":"Read","input":{"file_path":"a"}}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"from a subagent"}]},"parent_tool_use_id":"t1"}
{"type":"result","subtype":"error_max_turns","is_error":false,"session_id":"s"}"#;
        let out = parse(Backend::Claude, raw);
        assert_eq!(out.error.as_deref(), Some("error_max_turns"));
        assert_eq!(out.text, "so far");
        assert_eq!(out.tool_usage.len(), 1);
        assert_eq!(out.tool_usage[0].name, "Read");
    }

    #[test]
    fn unfinished_streams_are_errors() {
        for backend in [Backend::Claude, Backend::Grok, Backend::Codex] {
            let out = parse(backend, "{\"type\":\"system\"}\n{\"type\":\"resu");
            assert!(out.problem.unwrap().contains("ended"), "{backend:?}");
        }
    }

    #[test]
    fn grok_not_signed_in() {
        let out = parse(Backend::Grok, fixture!("grok-not-signed-in.jsonl"));
        assert!(out.error.unwrap().starts_with("Not signed in."));
        assert_eq!((out.session_id, out.model, out.usage), (None, None, None));
        assert_eq!(out.cost_usd, None);
    }

    #[test]
    fn codex_turn_failure() {
        let out = parse(Backend::Codex, fixture!("codex-turn-failed.jsonl"));
        let error = out.error.unwrap();
        assert!(error.contains("model is not supported"), "{error}");
        assert_eq!(out.text, "");
        assert!(out.session_id.is_some());
    }

    #[test]
    fn codex_success_after_reconnecting() {
        let raw = r#"{"type":"thread.started","thread_id":"t1"}
{"type":"error","message":"Reconnecting... 1/5"}
{"type":"item.completed","item":{"id":"i0","type":"command_execution","command":"ls","aggregated_output":"","exit_code":0,"status":"completed"}}
{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"first"}}
{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"final"}}
{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":40,"output_tokens":5}}"#;
        let out = parse(Backend::Codex, raw);
        assert_eq!((out.text.as_str(), out.error), ("final", None));
        assert_eq!(out.session_id.as_deref(), Some("t1"));
        assert_eq!(out.usage, usage(100, 40, 5));
        assert_eq!(out.tool_usage[0].name, "shell");
    }

    #[test]
    fn codex_error_json_is_unwrapped() {
        let raw = r#"{"type":"turn.failed","error":{"message":"{\"error\":{\"message\":\"no such model\"}}"}}"#;
        let out = parse(Backend::Codex, raw);
        assert_eq!(out.error.as_deref(), Some("no such model"));
    }

    #[test]
    fn gemini_success() {
        let out = parse(Backend::Gemini, fixture!("gemini-success.json"));
        assert_eq!((out.text.as_str(), out.error), ("ok done", None));
        assert!(out.session_id.is_some());
        assert_eq!(
            out.model.as_deref(),
            Some("gemini-3.1-pro-preview-customtools")
        );
        assert_eq!(out.usage, usage(420, 20, 22));
        assert!(out.tool_usage.iter().any(|tool| tool.name == "read_file"));
    }

    #[test]
    fn gemini_reports_errors_on_stderr() {
        let stderr = format!(
            "Warning: something\n{{\"model\":\"m\"}}\n{}",
            fixture!("gemini-no-auth.stderr.txt")
        );
        let out = parse_output(Backend::Gemini, "", &stderr, false);
        assert!(out.error.unwrap().contains("Please set an Auth method"));
        let out = parse(Backend::Gemini, "plain text");
        assert!(out.problem.unwrap().contains("not the expected JSON"));
        assert_eq!(out.text, "plain text");
    }

    #[test]
    fn ollama_text() {
        let out = parse(Backend::Ollama, "hello\n\n");
        assert_eq!((out.text.as_str(), out.error), ("hello", None));
        for raw in [
            "",
            "You need to be signed in to Ollama to run Cloud models.\n",
        ] {
            let out = parse(Backend::Ollama, raw);
            assert!(out.error.is_some() || out.problem.is_some());
            assert_eq!(out.text, "");
        }
    }
}
