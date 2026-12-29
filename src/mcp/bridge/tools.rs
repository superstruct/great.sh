//! Tool parameters, tool results, and the presets that select tools.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::outcome::{BackendReply, Status};
use super::registry::TaskSummary;

// -- Tool parameter structs -----------------------------------------------

/// Parameters for the `prompt` tool (synchronous single round-trip).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PromptParams {
    /// The prompt text to send.
    pub prompt: String,
    /// Backend name: gemini, codex, claude, grok, ollama. Omit for default.
    #[serde(default)]
    pub backend: Option<String>,
    /// Optional model override.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort, such as low, medium or high (not for gemini).
    #[serde(default)]
    pub effort: Option<String>,
    /// Session ID from an earlier result, to continue that conversation (not
    /// for ollama).
    #[serde(default)]
    pub session_id: Option<String>,
}

/// Parameters for the `run` tool (async task spawn).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunParams {
    /// Prompt to send asynchronously.
    pub prompt: String,
    /// Backend name: gemini, codex, claude, grok, ollama. Omit for default.
    #[serde(default)]
    pub backend: Option<String>,
    /// Optional model override.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort, such as low, medium or high (not for gemini).
    #[serde(default)]
    pub effort: Option<String>,
    /// Override per-task timeout in seconds.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Session ID from an earlier result, to continue that conversation (not
    /// for ollama). Use the same work_dir as before.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Working directory for the backend process.
    #[serde(default)]
    pub work_dir: Option<String>,
}

/// Parameters for the `wait` tool (block until tasks complete).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitParams {
    /// Task IDs to wait for.
    pub task_ids: Vec<String>,
    /// Timeout in seconds for the wait operation (default 300). The tasks
    /// keep running when it passes.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// Parameters for the `get_result` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetResultParams {
    /// Task ID to retrieve results for.
    pub task_id: String,
    /// When true, include the tools the backend used and its diagnostic output.
    #[serde(default)]
    pub verbose: Option<bool>,
    /// Character to start from (default 0). Use next_offset from the previous
    /// part to read a long result.
    #[serde(default)]
    pub offset: Option<usize>,
    /// Most characters to return (default 40000, at most 100000).
    #[serde(default)]
    pub max_chars: Option<usize>,
}

/// Parameters for the `kill_task` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct KillTaskParams {
    /// Task ID to kill.
    pub task_id: String,
}

/// Parameters for the `research` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResearchParams {
    /// Research query.
    pub query: String,
    /// Backend name: gemini, codex, claude, grok, ollama. Omit for default.
    #[serde(default)]
    pub backend: Option<String>,
    /// Absolute file paths to include as context. At most 100 KiB of each file
    /// is included.
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// Optional model override.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort, such as low, medium or high (not for gemini).
    #[serde(default)]
    pub effort: Option<String>,
}

/// Parameters for the `analyze_code` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnalyzeCodeParams {
    /// Code snippet or absolute file path. At most 100 KiB of a file is
    /// included.
    pub code_or_path: String,
    /// Type of analysis: review, explain, optimize, security, test.
    pub analysis_type: AnalysisType,
    /// Backend name: gemini, codex, claude, grok, ollama. Omit for default.
    #[serde(default)]
    pub backend: Option<String>,
    /// Optional model override.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort, such as low, medium or high (not for gemini).
    #[serde(default)]
    pub effort: Option<String>,
}

/// Analysis types for the `analyze_code` tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AnalysisType {
    Review,
    Explain,
    Optimize,
    Security,
    Test,
}

impl AnalysisType {
    /// Return the instruction prefix for this analysis type.
    pub fn instruction_prefix(&self) -> &'static str {
        match self {
            Self::Review => "Review this code for correctness, design, and maintainability:\n\n",
            Self::Explain => "Explain what this code does, step by step:\n\n",
            Self::Optimize => "Suggest performance and readability improvements for this code:\n\n",
            Self::Security => "Audit this code for security vulnerabilities:\n\n",
            Self::Test => "Write comprehensive tests for this code:\n\n",
        }
    }
}

/// Parameters for the `clink` tool (isolated subagent spawn).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ClinkParams {
    /// Custom system prompt for the subagent.
    pub system_prompt: String,
    /// Task prompt for the subagent.
    pub prompt: String,
    /// Backend name: gemini, codex, claude, grok, ollama. Omit for default.
    #[serde(default)]
    pub backend: Option<String>,
    /// Optional model override.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort, such as low, medium or high (not for gemini).
    #[serde(default)]
    pub effort: Option<String>,
    /// Session ID from an earlier result, to continue that conversation (not
    /// for ollama). Use the same work_dir as before.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Working directory for the backend process.
    #[serde(default)]
    pub work_dir: Option<String>,
}

/// Parameters for the `cleanup_tasks` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CleanupTasksParams {
    /// When true, removes all terminal-state tasks regardless of age.
    /// Default (false): only removes tasks older than the cleanup TTL.
    #[serde(default)]
    pub force: Option<bool>,
}

// -- Tool results ---------------------------------------------------------

/// Result of `run`, `clink` and `kill_task`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskHandle {
    /// Pass this to wait, get_result or kill_task.
    pub task_id: String,
    pub status: Status,
}

/// Result of `wait`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WaitReply {
    /// One entry per known task, in the order requested.
    pub tasks: Vec<BackendReply>,
    /// Requested IDs that match no task.
    pub not_found: Vec<String>,
    /// False when the wait timed out with tasks still running.
    pub all_finished: bool,
}

/// Result of `list_tasks`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskList {
    /// All tracked tasks, oldest first.
    pub tasks: Vec<TaskSummary>,
}

/// Result of `cleanup_tasks`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CleanupReply {
    /// Number of tasks removed.
    pub removed: usize,
}

// -- Preset system --------------------------------------------------------

/// Tool presets control which tools clients can see and call. Each preset
/// contains the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Preset {
    /// Chat only: prompt
    Minimal,
    /// Chat plus background tasks
    Agent,
    /// Agent plus research and code analysis
    Research,
    /// Everything, including subagents (clink)
    Full,
}

/// Every tool, with the smallest preset that includes it.
const TOOLS: [(&str, Preset); 10] = [
    ("prompt", Preset::Minimal),
    ("run", Preset::Agent),
    ("wait", Preset::Agent),
    ("list_tasks", Preset::Agent),
    ("get_result", Preset::Agent),
    ("kill_task", Preset::Agent),
    ("cleanup_tasks", Preset::Agent),
    ("research", Preset::Research),
    ("analyze_code", Preset::Research),
    ("clink", Preset::Full),
];

impl Preset {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "minimal" => Some(Self::Minimal),
            "agent" => Some(Self::Agent),
            "research" => Some(Self::Research),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Agent => "agent",
            Self::Research => "research",
            Self::Full => "full",
        }
    }

    /// Returns the tool names included in this preset.
    pub fn tool_names(self) -> impl Iterator<Item = &'static str> {
        TOOLS
            .iter()
            .filter(move |(_, smallest)| *smallest <= self)
            .map(|(name, _)| *name)
    }

    pub fn includes(self, tool: &str) -> bool {
        self.tool_names().any(|name| name == tool)
    }

    /// The smallest preset that includes `tool`, if there is such a tool.
    pub fn smallest_with(tool: &str) -> Option<Self> {
        TOOLS
            .iter()
            .find(|(name, _)| *name == tool)
            .map(|(_, smallest)| *smallest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preset_tool_counts() {
        assert_eq!(Preset::Minimal.tool_names().count(), 1);
        assert_eq!(Preset::Agent.tool_names().count(), 7);
        assert_eq!(Preset::Research.tool_names().count(), 9);
        assert_eq!(Preset::Full.tool_names().count(), 10);
    }

    #[test]
    fn test_preset_from_str() {
        for preset in [
            Preset::Minimal,
            Preset::Agent,
            Preset::Research,
            Preset::Full,
        ] {
            assert_eq!(Preset::from_str(preset.as_str()), Some(preset));
        }
        assert_eq!(Preset::from_str("invalid"), None);
    }

    #[test]
    fn test_analysis_type_prefix() {
        assert!(AnalysisType::Review.instruction_prefix().contains("Review"));
        assert!(AnalysisType::Explain
            .instruction_prefix()
            .contains("Explain"));
        assert!(AnalysisType::Optimize
            .instruction_prefix()
            .contains("improvements"));
        assert!(AnalysisType::Security
            .instruction_prefix()
            .contains("security"));
        assert!(AnalysisType::Test.instruction_prefix().contains("tests"));
    }

    #[test]
    fn test_presets_are_cumulative() {
        let presets = [
            Preset::Minimal,
            Preset::Agent,
            Preset::Research,
            Preset::Full,
        ];
        for pair in presets.windows(2) {
            for tool in pair[0].tool_names() {
                assert!(pair[1].includes(tool), "{tool}");
            }
        }
    }

    #[test]
    fn smallest_preset_for_a_tool() {
        assert_eq!(Preset::smallest_with("clink"), Some(Preset::Full));
        assert_eq!(Preset::smallest_with("prompt"), Some(Preset::Minimal));
        assert_eq!(Preset::smallest_with("nope"), None);
    }
}
