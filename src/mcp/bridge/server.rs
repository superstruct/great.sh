//! The MCP server: tool definitions, dispatch and lifecycle.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::tool::{schema_for_output, ToolCallContext, ToolRouter};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, MetaObject, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServerInitializeError};
use rmcp::{tool, tool_router, ErrorData as McpError, ServerHandler, ServiceExt};
use serde::Serialize;
use serde_json::Value;

use super::backends::{BackendConfig, Invocation};
use super::exec::Executor;
use super::nesting;
use super::outcome::{BackendReply, Call, Outcome, Status};
use super::paths::Allowlist;
use super::registry::{wait_for_all, TaskRegistry};
use super::tools::*;
use crate::config::schema::AccessLevel;

/// Characters of a result returned at once, unless the client asks otherwise.
const PAGE_CHARS: usize = 40_000;

/// Most characters of a result a client can ask for at once.
const MAX_PAGE_CHARS: usize = 100_000;

/// Most tasks one `wait` call accepts.
const MAX_WAIT_TASKS: usize = 50;

/// Longest accepted timeout. Larger values are cut to this.
const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Default for `wait`, in seconds.
const DEFAULT_WAIT_SECS: u64 = 300;

/// Text size Claude Code accepts from tools that return results, in place of
/// its default of 50,000 characters. Leaves room for JSON escaping.
const MAX_RESULT_SIZE_CHARS: usize = 250_000;

/// Why the bridge offers no tools although it is running.
const NO_BACKENDS_MSG: &str =
    "No AI CLI backends found. Install at least one of: gemini, codex, claude, grok, ollama. \
     Run `great doctor` to check backend availability.";
const NESTED_MSG: &str =
    "This great mcp-bridge was started by a backend of another great mcp-bridge, so it offers \
     no tools. That keeps backends from calling each other without end. Answer directly \
     instead of delegating.";

/// Everything that configures a bridge.
pub struct BridgeOptions {
    pub backends: Vec<BackendConfig>,
    pub default_backend: Option<String>,
    pub preset: Preset,
    pub access: AccessLevel,
    pub allowlist: Allowlist,
    /// Time limit for backend calls that do not set their own.
    pub timeout: Duration,
    /// How long finished tasks are kept.
    pub cleanup_ttl: Duration,
}

/// The MCP bridge server handler.
#[derive(Clone)]
pub struct GreatBridge {
    options: Arc<BridgeOptions>,
    /// Set when the bridge serves no tools; says why.
    unavailable: Option<&'static str>,
    executor: Executor,
    registry: TaskRegistry,
    tool_router: ToolRouter<Self>,
}

/// A tool call that failed before a backend could answer.
type ToolResult = Result<CallToolResult, String>;

#[tool_router]
impl GreatBridge {
    fn new(options: BridgeOptions, nested: bool) -> Self {
        let unavailable = if nested {
            Some(NESTED_MSG)
        } else if options.backends.is_empty() {
            Some(NO_BACKENDS_MSG)
        } else {
            None
        };
        let mut tool_router = Self::tool_router();
        let names: Vec<_> = tool_router.map.keys().cloned().collect();
        for name in names {
            if unavailable.is_some() || !options.preset.includes(&name) {
                tool_router.disable_route(name);
            }
        }
        for route in tool_router.map.values_mut() {
            describe_behaviour(&mut route.attr, options.access);
        }
        Self {
            registry: TaskRegistry::new(options.cleanup_ttl),
            executor: Executor::default(),
            options: Arc::new(options),
            unavailable,
            tool_router,
        }
    }

    // -- chat group -------------------------------------------------------

    #[tool(
        description = "Ask another AI model (Gemini, Codex/GPT, Claude, Grok or a local Ollama \
                       model) and wait for its answer. Use for a second opinion, a cross-check \
                       or a question better suited to another model. Pass the returned \
                       session_id to continue the conversation.",
        output_schema = schema_for_output::<BackendReply>()
    )]
    async fn prompt(
        &self,
        Parameters(params): Parameters<PromptParams>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let call = Invocation {
            prompt: params.prompt,
            model: params.model,
            effort: params.effort,
            session_id: params.session_id,
            ..Default::default()
        };
        self.ask(params.backend, call, context).await
    }

    // -- agent group ------------------------------------------------------

    #[tool(
        description = "Start a background task on another AI model (Gemini, Codex/GPT, Claude, \
                       Grok or Ollama) and return a task_id at once. Use for long jobs or to \
                       run several models in parallel. Collect answers with wait or get_result.",
        output_schema = schema_for_output::<TaskHandle>()
    )]
    async fn run(&self, Parameters(params): Parameters<RunParams>) -> CallToolResult {
        let call = Invocation {
            prompt: params.prompt,
            model: params.model,
            effort: params.effort,
            session_id: params.session_id,
            ..Default::default()
        };
        or_error(self.start_task(params.backend, call, params.work_dir, params.timeout_secs))
    }

    #[tool(
        description = "Wait for background tasks started with run or clink, and return their \
                       results. Long results are cut; read the rest with get_result.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = schema_for_output::<WaitReply>()
    )]
    async fn wait(
        &self,
        Parameters(params): Parameters<WaitParams>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        or_error(self.wait_for(params, context).await)
    }

    #[tool(
        description = "List background tasks with their status, backend and duration. Does not \
                       include results.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = schema_for_output::<TaskList>()
    )]
    async fn list_tasks(&self) -> CallToolResult {
        success(&TaskList {
            tasks: self.registry.list(),
        })
    }

    #[tool(
        description = "Get the result or current status of a background task. Reads long results \
                       in parts with offset and max_chars; verbose adds the tools the backend \
                       used and its diagnostic output.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = schema_for_output::<BackendReply>()
    )]
    async fn get_result(&self, Parameters(params): Parameters<GetResultParams>) -> CallToolResult {
        or_error(self.registry.get(&params.task_id).map(|task| {
            success(
                &task.page(
                    params.offset.unwrap_or(0),
                    params
                        .max_chars
                        .unwrap_or(PAGE_CHARS)
                        .clamp(1, MAX_PAGE_CHARS),
                    params.verbose.unwrap_or(false),
                ),
            )
        }))
    }

    #[tool(
        description = "Stop a running background task and every process it started.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        ),
        output_schema = schema_for_output::<TaskHandle>()
    )]
    async fn kill_task(&self, Parameters(params): Parameters<KillTaskParams>) -> CallToolResult {
        let killed = async {
            let status = self.registry.get(&params.task_id)?.kill().await?;
            Ok(success(&TaskHandle {
                task_id: params.task_id.clone(),
                status,
            }))
        };
        or_error(killed.await)
    }

    #[tool(
        description = "Remove finished background tasks and their results from memory. Running \
                       tasks are kept.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        ),
        output_schema = schema_for_output::<CleanupReply>()
    )]
    async fn cleanup_tasks(
        &self,
        Parameters(params): Parameters<CleanupTasksParams>,
    ) -> CallToolResult {
        success(&CleanupReply {
            removed: self.registry.cleanup(params.force.unwrap_or(false)),
        })
    }

    // -- research group ---------------------------------------------------

    #[tool(
        description = "Research a question with another AI model, with the contents of local \
                       files as context, and wait for the answer.",
        output_schema = schema_for_output::<BackendReply>()
    )]
    async fn research(
        &self,
        Parameters(params): Parameters<ResearchParams>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let mut prompt = String::new();
        for path in params.files.iter().flatten() {
            match self.options.allowlist.read(path).await {
                Ok(text) => prompt.push_str(&format!("--- FILE: {path} ---\n{text}\n\n")),
                Err(e) => return error(e),
            }
        }
        prompt.push_str(&params.query);
        let call = Invocation {
            prompt,
            model: params.model,
            effort: params.effort,
            ..Default::default()
        };
        self.ask(params.backend, call, context).await
    }

    // -- analysis group ---------------------------------------------------

    #[tool(
        description = "Analyze code with another AI model: review it, explain it, optimize it, \
                       audit its security or write tests. Takes a snippet or a file path and \
                       waits for the answer.",
        output_schema = schema_for_output::<BackendReply>()
    )]
    async fn analyze_code(
        &self,
        Parameters(params): Parameters<AnalyzeCodeParams>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let input = params.code_or_path;
        let code = if names_a_file(&input) {
            match self.options.allowlist.read(&input).await {
                Ok(text) => text,
                Err(e) => return error(e),
            }
        } else {
            input
        };
        let call = Invocation {
            prompt: format!("{}{code}", params.analysis_type.instruction_prefix()),
            model: params.model,
            effort: params.effort,
            ..Default::default()
        };
        self.ask(params.backend, call, context).await
    }

    // -- subagent group ---------------------------------------------------

    #[tool(
        description = "Delegate a task to a subagent: another AI model with its own system \
                       prompt, running in the background. Returns a task_id at once; collect \
                       the answer with wait or get_result.",
        output_schema = schema_for_output::<TaskHandle>()
    )]
    async fn clink(&self, Parameters(params): Parameters<ClinkParams>) -> CallToolResult {
        let call = Invocation {
            prompt: params.prompt,
            system_prompt: Some(params.system_prompt),
            model: params.model,
            effort: params.effort,
            session_id: params.session_id,
            ..Default::default()
        };
        or_error(self.start_task(params.backend, call, params.work_dir, None))
    }
}

// -- ServerHandler implementation -----------------------------------------

impl ServerHandler for GreatBridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("great-mcp-bridge", env!("CARGO_PKG_VERSION"))
                    .with_title("great.sh MCP Bridge"),
            )
            .with_instructions(self.instructions())
    }

    /// List the tools of the active preset, or none if the bridge is
    /// unavailable.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tool_router.list_all()))
    }

    /// Dispatch a tool call. Tools the preset leaves out are refused with an
    /// explanation the calling model can act on.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if let Some(reason) = self.unavailable {
            return Ok(error(reason).into());
        }
        if self.tool_router.is_disabled(&request.name) {
            let needed = Preset::smallest_with(&request.name).unwrap_or(Preset::Full);
            return Ok(error(format!(
                "The tool '{}' is not part of the '{}' preset. Start the bridge with \
                 `--preset {}` to use it.",
                request.name,
                self.options.preset.as_str(),
                needed.as_str()
            ))
            .into());
        }
        let context = ToolCallContext::new(self, request, context);
        self.tool_router.call(context).await
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.get(name).cloned()
    }
}

// -- Private helpers ------------------------------------------------------

impl GreatBridge {
    /// Guidance for the client's model. Claude Code shows the first 4,096
    /// characters, and uses them to decide when to look for these tools.
    fn instructions(&self) -> String {
        if let Some(reason) = self.unavailable {
            return reason.to_string();
        }
        let options = &self.options;
        let default = match self.default_backend() {
            Ok(backend) => format!("; the default is {}", backend.name),
            Err(_) => String::new(),
        };
        let mut text = format!(
            "Ask other AI models through their command-line tools. Use this for a second \
             opinion, a review by a different model, or work to run in parallel.\n\
             Available backends: {}{default}.\n",
            self.backend_names()
        );
        text.push_str("- prompt: ask one question and wait for the answer.\n");
        if options.preset.includes("run") {
            text.push_str(
                "- run: start a background task; then use wait, get_result, list_tasks and \
                 kill_task. Use it for anything that may take minutes.\n",
            );
        }
        if options.preset.includes("research") {
            text.push_str(
                "- research: ask a question with local files as context.\n\
                 - analyze_code: review, explain, optimize, audit or test code.\n",
            );
        }
        if options.preset.includes("clink") {
            text.push_str(
                "- clink: start a background subagent with its own system prompt; collect \
                 its answer like a run task.\n",
            );
        }
        text.push_str(match options.access {
            AccessLevel::ReadOnly => {
                "Backends have read-only access: ask for answers and reviews, not for changes."
            }
            AccessLevel::WorkspaceWrite => "Backends may edit files in their working directory.",
            AccessLevel::Full => {
                "Backends may edit files and run any command without asking. Be careful what \
                 you delegate."
            }
        });
        text.push_str(
            "\nBackends do not see this conversation, so put everything they need in the \
             prompt. To continue with a backend, pass the session_id from its last result.",
        );
        text
    }

    fn backend_names(&self) -> String {
        let names: Vec<_> = self.options.backends.iter().map(|b| b.name).collect();
        names.join(", ")
    }

    fn default_backend(&self) -> Result<&BackendConfig, String> {
        match &self.options.default_backend {
            Some(name) => self.backend(name),
            None => self
                .options
                .backends
                .first()
                .ok_or_else(|| NO_BACKENDS_MSG.to_string()),
        }
    }

    fn backend(&self, name: &str) -> Result<&BackendConfig, String> {
        self.options
            .backends
            .iter()
            .find(|b| b.name == name)
            .ok_or_else(|| {
                format!(
                    "backend '{name}' is not available. Available: {}",
                    self.backend_names()
                )
            })
    }

    fn start_call(&self, backend: Option<&str>, call: &Invocation) -> Result<Call, String> {
        let backend = match backend {
            Some(name) => self.backend(name)?,
            None => self.default_backend()?,
        };
        Call::start(&self.executor, backend, call, self.options.access)
    }

    /// Call a backend and wait for its answer.
    async fn ask(
        &self,
        backend: Option<String>,
        call: Invocation,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let started = match self.start_call(backend.as_deref(), &call) {
            Ok(started) => started,
            Err(e) => return error(e),
        };
        let outcome = started
            .finish(self.options.timeout, context.ct.cancelled())
            .await;
        self.reply(&call.prompt, outcome)
    }

    /// Turn a finished call into a tool result, keeping a long answer so the
    /// client can read the rest of it.
    fn reply(&self, prompt: &str, outcome: Outcome) -> CallToolResult {
        let mut reply = outcome.page(0, PAGE_CHARS, false);
        if reply.next_offset.is_some() {
            if self.options.preset.includes("get_result") {
                let id = self.registry.keep(prompt, outcome);
                match self.registry.get(&id) {
                    Ok(task) => reply = task.page(0, PAGE_CHARS, false),
                    Err(e) => return error(e),
                }
            } else {
                reply.next_offset = None;
                reply.note = Some(format!(
                    "Only the first {PAGE_CHARS} characters are shown. Ask for a shorter \
                     answer, or start the bridge with `--preset agent` to read long answers \
                     in parts."
                ));
            }
        }
        if reply.status == Status::Completed {
            return success(&reply);
        }
        let mut message = reply.error.clone().unwrap_or_default();
        if let Some(id) = &reply.session_id {
            message.push_str(&format!("\nsession_id: {id}"));
        }
        if !reply.result.is_empty() {
            message.push_str(&format!("\nPartial answer:\n{}", reply.result));
        }
        let mut result = error(message);
        result.structured_content = serde_json::to_value(&reply).ok();
        result
    }

    /// Start a backend call in the background.
    fn start_task(
        &self,
        backend: Option<String>,
        mut call: Invocation,
        work_dir: Option<String>,
        timeout_secs: Option<u64>,
    ) -> ToolResult {
        if let Some(dir) = work_dir {
            call.work_dir = Some(self.options.allowlist.check_dir(&dir)?);
        }
        let timeout = match timeout_secs {
            Some(0) => return Err("timeout_secs must be at least 1".to_string()),
            Some(secs) => Duration::from_secs(secs).min(MAX_TIMEOUT),
            None => self.options.timeout,
        };
        let started = self.start_call(backend.as_deref(), &call)?;
        let task_id = self
            .registry
            .track(started.backend(), &call.prompt, started, timeout);
        Ok(success(&TaskHandle {
            task_id,
            status: Status::Running,
        }))
    }

    async fn wait_for(
        &self,
        params: WaitParams,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let mut seen = HashSet::new();
        let mut tasks = Vec::new();
        let mut not_found = Vec::new();
        for id in params.task_ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            match self.registry.get(&id) {
                Ok(task) => tasks.push(task),
                Err(_) => not_found.push(id),
            }
        }
        if tasks.is_empty() {
            return Err(if not_found.is_empty() {
                "task_ids is empty".to_string()
            } else {
                format!("no such tasks: {}", not_found.join(", "))
            });
        }
        if tasks.len() > MAX_WAIT_TASKS {
            return Err(format!(
                "cannot wait for more than {MAX_WAIT_TASKS} tasks at once"
            ));
        }

        let timeout = Duration::from_secs(params.timeout_secs.unwrap_or(DEFAULT_WAIT_SECS));
        wait_for_all(&tasks, timeout.min(MAX_TIMEOUT), context.ct.cancelled()).await;

        // Share one page between the tasks.
        let share = PAGE_CHARS / tasks.len();
        let tasks: Vec<_> = tasks
            .iter()
            .map(|task| task.page(0, share, false))
            .collect();
        Ok(success(&WaitReply {
            all_finished: tasks.iter().all(|task| task.status != Status::Running),
            tasks,
            not_found,
        }))
    }
}

/// Fill in what the tool attributes cannot say: hints that depend on the
/// access level, the size of results, and schemas without Rust's own formats.
fn describe_behaviour(tool: &mut Tool, access: AccessLevel) {
    for schema in [Some(&mut tool.input_schema), tool.output_schema.as_mut()] {
        if let Some(schema) = schema {
            Arc::make_mut(schema).values_mut().for_each(drop_formats);
        }
    }
    // Tools without annotations of their own are the ones that call a backend.
    if tool.annotations.is_none() {
        let read_only = access == AccessLevel::ReadOnly;
        tool.annotations = Some(
            ToolAnnotations::new()
                .read_only(read_only)
                .destructive(!read_only)
                .idempotent(false)
                .open_world(true),
        );
    }
    let mut meta = MetaObject::new();
    meta.0.insert(
        "anthropic/maxResultSizeChars".to_string(),
        MAX_RESULT_SIZE_CHARS.into(),
    );
    tool.meta = Some(meta);
}

/// Remove `format` keywords such as "uint64", which are not part of JSON
/// Schema. Claude Code logs a warning for each one.
fn drop_formats(schema: &mut Value) {
    match schema {
        Value::Object(object) => {
            if object.get("format").is_some_and(Value::is_string) {
                object.remove("format");
            }
            object.values_mut().for_each(drop_formats);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_formats),
        _ => {}
    }
}

/// Whether `analyze_code` input is a path rather than code. An absolute path
/// counts even if nothing exists there, so that a typo is reported instead of
/// being analyzed as code.
fn names_a_file(input: &str) -> bool {
    let absolute = (input.starts_with('/') && !input.starts_with("//")) || input.starts_with("~/");
    (absolute && !input.contains(char::is_whitespace)) || super::paths::expand_tilde(input).exists()
}

/// A successful result: the value as structured content, and as JSON text for
/// clients that do not read that.
fn success(value: &impl Serialize) -> CallToolResult {
    match serde_json::to_value(value) {
        Ok(value) => CallToolResult::structured(value),
        Err(e) => error(format!("could not encode the result: {e}")),
    }
}

/// A failed result whose message reaches the calling model.
fn error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

fn or_error(result: ToolResult) -> CallToolResult {
    result.unwrap_or_else(error)
}

/// Run the bridge on stdio until the client disconnects or a signal arrives.
pub async fn start_bridge(options: BridgeOptions) -> anyhow::Result<()> {
    let nested = nesting::is_nested();
    if nested {
        tracing::warn!("{NESTED_MSG}");
    }
    tracing::info!(
        "great-mcp-bridge starting (preset={}, access={}, backends={:?})",
        options.preset.as_str(),
        options.access.as_str(),
        options.backends.iter().map(|b| b.name).collect::<Vec<_>>(),
    );

    let bridge = GreatBridge::new(options, nested);
    let executor = bridge.executor.clone();
    let serve = async {
        let service = match bridge.serve(rmcp::transport::io::stdio()).await {
            Ok(service) => service,
            // Clients may probe with `server/discover` and leave.
            Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
            Err(e) => anyhow::bail!("failed to start MCP bridge server: {e}"),
        };
        service
            .waiting()
            .await
            .map_err(|e| anyhow::anyhow!("bridge server error: {e}"))?;
        Ok(())
    };
    let result = tokio::select! {
        result = serve => result,
        signal = shutdown_signal() => signal.map_err(Into::into),
    };
    // Backends run in process groups of their own, so nothing else stops them.
    executor.shutdown().await;
    result
}

/// Resolves when the process is asked to stop.
#[cfg(unix)]
async fn shutdown_signal() -> std::io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
        _ = hangup.recv() => {}
    }
    Ok(())
}

#[cfg(not(unix))]
async fn shutdown_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(preset: Preset, access: AccessLevel, nested: bool) -> GreatBridge {
        let backends = super::super::backends::all_backend_specs()
            .iter()
            .filter_map(|(name, _, _)| super::super::backends::BackendConfig::for_test(name))
            .collect();
        GreatBridge::new(
            BridgeOptions {
                backends,
                default_backend: None,
                preset,
                access,
                allowlist: Allowlist::default(),
                timeout: Duration::from_secs(1),
                cleanup_ttl: Duration::from_secs(1),
            },
            nested,
        )
    }

    #[test]
    fn router_and_presets_name_the_same_tools() {
        let bridge = bridge(Preset::Full, AccessLevel::ReadOnly, false);
        let mut expected: Vec<_> = Preset::Full.tool_names().collect();
        expected.sort_unstable();
        let listed = bridge.tool_router.list_all();
        let listed: Vec<_> = listed.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(listed, expected);
    }

    #[test]
    fn schemas_are_plain_json_schema_objects() {
        let bridge = bridge(Preset::Full, AccessLevel::ReadOnly, false);
        for tool in bridge.tool_router.list_all() {
            for schema in [Some(&tool.input_schema), tool.output_schema.as_ref()] {
                let schema = schema.unwrap_or_else(|| panic!("{} has no schema", tool.name));
                assert_eq!(schema["type"], "object", "{}", tool.name);
                let json = serde_json::to_string(schema).unwrap();
                assert!(!json.contains("\"format\":"), "{}: {json}", tool.name);
            }
        }
    }

    #[test]
    fn hints_follow_the_access_level() {
        let hints = |access| {
            let bridge = bridge(Preset::Full, access, false);
            ["prompt", "clink", "wait", "kill_task"].map(|name| {
                let hints = bridge.tool_router.get(name).unwrap().annotations.clone();
                hints.unwrap().read_only_hint.unwrap()
            })
        };
        assert_eq!(hints(AccessLevel::ReadOnly), [true, true, true, false]);
        for access in [AccessLevel::WorkspaceWrite, AccessLevel::Full] {
            assert_eq!(hints(access), [false, false, true, false]);
        }
    }

    #[test]
    fn instructions_match_the_preset() {
        let full = bridge(Preset::Full, AccessLevel::ReadOnly, false).instructions();
        assert!(full.contains("- clink:") && full.contains("read-only"));
        assert!(full.chars().count() < 4096);
        let minimal = bridge(Preset::Minimal, AccessLevel::Full, false).instructions();
        for tool in ["- run:", "- research:", "- clink:", "get_result"] {
            assert!(!minimal.contains(tool), "{tool}");
        }
        let nested = bridge(Preset::Full, AccessLevel::Full, true);
        assert_eq!(nested.instructions(), NESTED_MSG);
        assert!(nested.tool_router.list_all().is_empty());
    }

    #[test]
    fn paths_are_told_apart_from_code() {
        assert!(names_a_file("/no/such/file.rs"));
        assert!(names_a_file("~/missing.rs"));
        assert!(names_a_file(env!("CARGO_MANIFEST_DIR")));
        assert!(!names_a_file("// a comment"));
        assert!(!names_a_file("//comment"));
        assert!(!names_a_file("fn main() {}"));
        assert!(!names_a_file(&"x".repeat(1_000_000)));
    }
}
