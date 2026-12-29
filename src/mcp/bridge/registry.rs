//! Background tasks: backend calls that outlive the request that began them.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::Serialize;
use tokio::sync::watch;
use uuid::Uuid;

use super::outcome::{millis, BackendReply, Call, Outcome, Status};

/// Characters of the prompt and of an error shown in task lists.
const PREVIEW_CHARS: usize = 80;
const ERROR_PREVIEW_CHARS: usize = 200;

/// Tracks background tasks. Cloning shares the same set of tasks.
#[derive(Clone)]
pub struct TaskRegistry {
    tasks: Arc<Mutex<Tasks>>,
    /// How long to keep finished tasks.
    cleanup_ttl: Duration,
}

#[derive(Default)]
struct Tasks {
    by_id: HashMap<String, Arc<Task>>,
    /// Number of tasks ever added; gives lists a stable order.
    count: u64,
}

pub struct Task {
    id: String,
    order: u64,
    backend: &'static str,
    prompt_preview: String,
    started: Instant,
    cancel: watch::Sender<bool>,
    finished: watch::Sender<Option<Finished>>,
}

#[derive(Clone)]
struct Finished {
    outcome: Arc<Outcome>,
    at: Instant,
}

/// One entry of a task list. It leaves out the result, which can be long.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskSummary {
    pub task_id: String,
    pub backend: String,
    pub status: Status,
    /// Start of the prompt.
    pub prompt_preview: String,
    /// Time taken, or time since the start for a running task.
    pub duration_ms: u64,
    /// Length of the result, when finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Start of the error message, when the task did not complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl TaskRegistry {
    pub fn new(cleanup_ttl: Duration) -> Self {
        Self {
            tasks: Arc::default(),
            cleanup_ttl,
        }
    }

    /// Follow a started call in the background. Returns the task ID.
    pub fn track(
        &self,
        backend: &'static str,
        prompt: &str,
        call: Call,
        timeout: Duration,
    ) -> String {
        let task = self.insert(backend, prompt, None);
        let id = task.id.clone();
        let mut cancel = task.cancel.subscribe();
        tokio::spawn(async move {
            let cancelled = async move {
                // The sender lives in `task`, so this cannot fail early.
                if cancel.wait_for(|cancel| *cancel).await.is_err() {
                    std::future::pending::<()>().await;
                }
            };
            let outcome = call.finish(timeout, cancelled).await;
            task.finished.send_replace(Some(Finished::now(outcome)));
        });
        id
    }

    /// Keep a result that is already complete, so it can be read in parts.
    pub fn keep(&self, prompt: &str, outcome: Outcome) -> String {
        self.insert(outcome.backend, prompt, Some(Finished::now(outcome)))
            .id
            .clone()
    }

    fn insert(&self, backend: &'static str, prompt: &str, finished: Option<Finished>) -> Arc<Task> {
        let mut tasks = self.lock();
        tasks.remove_older_than(self.cleanup_ttl);
        let order = tasks.count;
        tasks.count += 1;
        let task = Arc::new(Task {
            id: Uuid::new_v4().to_string(),
            order,
            backend,
            prompt_preview: prompt.chars().take(PREVIEW_CHARS).collect(),
            started: Instant::now(),
            cancel: watch::Sender::new(false),
            finished: watch::Sender::new(finished),
        });
        tasks.by_id.insert(task.id.clone(), task.clone());
        task
    }

    pub fn get(&self, id: &str) -> Result<Arc<Task>, String> {
        self.lock().by_id.get(id).cloned().ok_or_else(|| {
            format!("no task has the ID '{id}'; finished tasks are removed after a while")
        })
    }

    /// Summaries of all tasks, oldest first.
    pub fn list(&self) -> Vec<TaskSummary> {
        let mut tasks = self.lock();
        tasks.remove_older_than(self.cleanup_ttl);
        let mut all: Vec<_> = tasks.by_id.values().cloned().collect();
        drop(tasks);
        all.sort_by_key(|task| task.order);
        all.iter().map(|task| task.summary()).collect()
    }

    /// Remove finished tasks: all of them with `force`, else only those past
    /// the cleanup TTL. Returns how many were removed.
    pub fn cleanup(&self, force: bool) -> usize {
        let ttl = if force {
            Duration::ZERO
        } else {
            self.cleanup_ttl
        };
        self.lock().remove_older_than(ttl)
    }

    fn lock(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Tasks {
    fn remove_older_than(&mut self, ttl: Duration) -> usize {
        let before = self.by_id.len();
        self.by_id.retain(|_, task| match &*task.finished.borrow() {
            Some(finished) => finished.at.elapsed() < ttl,
            None => true,
        });
        before - self.by_id.len()
    }
}

impl Finished {
    fn now(outcome: Outcome) -> Self {
        Self {
            outcome: Arc::new(outcome),
            at: Instant::now(),
        }
    }
}

impl Task {
    fn outcome(&self) -> Option<Arc<Outcome>> {
        self.finished
            .borrow()
            .as_ref()
            .map(|finished| finished.outcome.clone())
    }

    /// Resolves once the task has finished.
    pub async fn done(&self) {
        // An error means the sender is gone, but `self` holds it.
        let _ = self.finished.subscribe().wait_for(Option::is_some).await;
    }

    /// Stop the task and wait until its processes are gone. Fails if it had
    /// already finished.
    pub async fn kill(&self) -> Result<Status, String> {
        if let Some(outcome) = self.outcome() {
            return Err(format!(
                "task {} is not running; its status is {}",
                self.id,
                status_name(outcome.status)
            ));
        }
        self.cancel.send_replace(true);
        self.done().await;
        Ok(self.outcome().map_or(Status::Killed, |o| o.status))
    }

    /// Part of the result, or just the state while the task is running.
    pub fn page(&self, offset: usize, max_chars: usize, verbose: bool) -> BackendReply {
        let mut reply = match self.outcome() {
            Some(outcome) => outcome.page(offset, max_chars, verbose),
            None => BackendReply::running(self.backend, self.started.elapsed()),
        };
        reply.task_id = Some(self.id.clone());
        if let Some(next) = reply.next_offset {
            reply.note = Some(format!(
                "Read on with get_result(task_id=\"{}\", offset={next}).",
                self.id
            ));
        }
        reply
    }

    fn summary(&self) -> TaskSummary {
        let outcome = self.outcome();
        let outcome = outcome.as_deref();
        TaskSummary {
            task_id: self.id.clone(),
            backend: self.backend.to_string(),
            status: outcome.map_or(Status::Running, |o| o.status),
            prompt_preview: self.prompt_preview.clone(),
            duration_ms: millis(outcome.map_or_else(|| self.started.elapsed(), |o| o.duration)),
            total_chars: outcome.map(|o| o.text.chars().count()),
            session_id: outcome.and_then(|o| o.session_id.clone()),
            error: outcome
                .and_then(|o| o.error.as_ref())
                .map(|error| error.chars().take(ERROR_PREVIEW_CHARS).collect()),
        }
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Running => "running",
        Status::Completed => "completed",
        Status::Failed => "failed",
        Status::TimedOut => "timed_out",
        Status::Killed => "killed",
    }
}

/// Wait until every task has finished, `timeout` passes or `cancel` resolves.
pub async fn wait_for_all(
    tasks: &[Arc<Task>],
    timeout: Duration,
    cancel: impl Future<Output = ()>,
) {
    let all_done = async {
        for task in tasks {
            task.done().await;
        }
    };
    tokio::select! {
        () = all_done => {}
        () = tokio::time::sleep(timeout) => {}
        () = cancel => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(text: &str) -> Outcome {
        Outcome {
            backend: "claude",
            status: Status::Completed,
            text: text.to_string(),
            error: None,
            session_id: Some("s1".to_string()),
            model: None,
            usage: None,
            cost_usd: None,
            tool_usage: Vec::new(),
            stderr: String::new(),
            exit_code: Some(0),
            output_truncated: false,
            duration: Duration::from_millis(5),
        }
    }

    #[test]
    fn lists_metadata_in_order_without_results() {
        let registry = TaskRegistry::new(Duration::from_secs(60));
        assert!(registry.list().is_empty());
        for n in 0..5 {
            registry.keep(&format!("prompt {n}"), outcome("THE-RESULT"));
        }
        let list = registry.list();
        let prompts: Vec<_> = list.iter().map(|t| t.prompt_preview.as_str()).collect();
        assert_eq!(
            prompts,
            ["prompt 0", "prompt 1", "prompt 2", "prompt 3", "prompt 4"]
        );
        let json = serde_json::to_string(&list).unwrap();
        assert!(!json.contains("THE-RESULT"), "{json}");
        assert_eq!(list[0].total_chars, Some(10));
    }

    #[test]
    fn cleanup_respects_age_and_running_tasks() {
        let registry = TaskRegistry::new(Duration::from_secs(60));
        let id = registry.keep("done", outcome("x"));
        registry.insert("codex", "running", None);
        assert_eq!(registry.cleanup(false), 0);
        assert_eq!(registry.cleanup(true), 1);
        assert!(registry.get(&id).is_err());
        assert_eq!(registry.list().len(), 1);

        let registry = TaskRegistry::new(Duration::ZERO);
        registry.keep("done", outcome("x"));
        assert!(registry.list().is_empty());
    }

    #[test]
    fn pages_name_the_next_call() {
        let registry = TaskRegistry::new(Duration::from_secs(60));
        let id = registry.keep("p", outcome("abcdef"));
        let page = registry.get(&id).unwrap().page(2, 2, false);
        assert_eq!((page.result.as_str(), page.next_offset), ("cd", Some(4)));
        assert!(page.note.unwrap().contains("offset=4"));
        let last = registry.get(&id).unwrap().page(4, 2, false);
        assert_eq!((last.result.as_str(), last.next_offset), ("ef", None));
        assert!(last.note.is_none());
    }

    #[tokio::test]
    async fn finished_tasks_cannot_be_killed() {
        let registry = TaskRegistry::new(Duration::from_secs(60));
        let id = registry.keep("p", outcome("x"));
        let error = registry.get(&id).unwrap().kill().await.unwrap_err();
        assert!(error.contains("status is completed"), "{error}");
    }

    #[tokio::test]
    async fn waiting_stops_at_the_timeout() {
        let registry = TaskRegistry::new(Duration::from_secs(60));
        let task = registry.insert("codex", "running", None);
        wait_for_all(&[task], Duration::from_millis(10), std::future::pending()).await;
    }
}
