//! Runs backend CLI processes.
//!
//! Every backend call, synchronous or background, goes through [`Executor`].
//! It gives each process its own process group, captures output in bounded
//! memory, and kills the whole group when the call times out, is cancelled,
//! or the bridge shuts down.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// How long a process group gets between SIGTERM and SIGKILL.
const TERMINATE_GRACE: Duration = Duration::from_secs(2);

/// How long to wait for the output pipes to close once the group is dead. Only
/// a descendant that left the process group can hold them open longer.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// Output kept from the start and end of each stream. Structured backends put
/// the session ID first and the answer last, so both ends matter.
const STDOUT_LIMITS: Limits = Limits {
    head: 256 * 1024,
    tail: 8 * 1024 * 1024,
};
const STDERR_LIMITS: Limits = Limits {
    head: 16 * 1024,
    tail: 64 * 1024,
};

/// A backend process that is ready to start.
#[derive(Debug, Default)]
pub struct CommandSpec {
    pub binary: String,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, &'static str)>,
    /// Text written to the process's stdin, which is otherwise empty.
    pub stdin: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Files named in `args`, deleted once the process is done with them.
    pub files: Vec<PrivateFile>,
}

/// A temporary file only the current user can read, deleted on drop.
#[derive(Debug)]
pub struct PrivateFile {
    path: PathBuf,
}

impl PrivateFile {
    pub fn create(extension: &str, contents: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "great-mcp-bridge-{}.{extension}",
            Uuid::new_v4().simple()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        // Own the path before writing, so a failed write still cleans up.
        let private = Self { path };
        file.write_all(contents.as_bytes())?;
        Ok(private)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.path) {
            tracing::warn!("could not delete {}: {e}", self.path.display());
        }
    }
}

/// Why a process stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Exited { code: Option<i32> },
    TimedOut,
    Cancelled,
}

/// Everything a finished process left behind.
#[derive(Debug)]
pub struct ExecOutput {
    pub end: End,
    pub stdout: String,
    pub stderr: String,
    /// Some of the middle of stdout was dropped to bound memory.
    pub stdout_truncated: bool,
    pub duration: Duration,
}

/// Starts processes and keeps track of the ones still running.
#[derive(Clone, Default)]
pub struct Executor {
    live: Arc<Mutex<Live>>,
}

#[derive(Default)]
struct Live {
    /// Set at shutdown; nothing may start afterwards.
    closed: bool,
    groups: HashSet<u32>,
}

impl Executor {
    /// Start a process. Fails if the binary cannot be run.
    pub fn start(&self, spec: CommandSpec) -> Result<Running, String> {
        let started = Instant::now();
        let mut command = Command::new(&spec.binary);
        command
            .args(&spec.args)
            .envs(spec.env.iter().copied())
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        if let Some(dir) = &spec.cwd {
            command.current_dir(dir);
        }

        // Hold the lock across the spawn so that shutdown either sees this
        // process or prevents it from starting.
        let mut live = lock(&self.live);
        if live.closed {
            return Err("the bridge is shutting down".to_string());
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", spec.binary))?;
        let pid = child.id();
        live.groups.extend(pid);
        drop(live);
        let group = ProcessGroup {
            pid,
            live: self.live.clone(),
        };

        let stdin = child.stdin.take().zip(spec.stdin).map(|(mut pipe, text)| {
            tokio::spawn(async move {
                // The backend may exit without reading its input. Its exit
                // status says why, so a broken pipe is not reported here.
                if let Err(e) = pipe.write_all(text.as_bytes()).await {
                    tracing::debug!("backend closed stdin early: {e}");
                }
            })
        });
        let stdout = Capture::start(child.stdout.take(), STDOUT_LIMITS);
        let stderr = Capture::start(child.stderr.take(), STDERR_LIMITS);

        Ok(Running {
            child,
            group,
            stdin,
            stdout,
            stderr,
            started,
            _files: spec.files,
        })
    }

    /// Kill every running process and refuse to start new ones.
    pub async fn shutdown(&self) {
        lock(&self.live).closed = true;
        self.signal_all(Signal::Terminate);
        let deadline = Instant::now() + Duration::from_millis(300);
        while !lock(&self.live).groups.is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.signal_all(Signal::Kill);
    }

    fn signal_all(&self, signal: Signal) {
        for pid in &lock(&self.live).groups {
            signal_group(*pid, signal);
        }
    }
}

/// A process started by [`Executor::start`]. Dropping it kills the group.
pub struct Running {
    child: Child,
    group: ProcessGroup,
    stdin: Option<JoinHandle<()>>,
    stdout: Capture,
    stderr: Capture,
    started: Instant,
    _files: Vec<PrivateFile>,
}

impl Running {
    /// Wait for the process to exit, stopping it when `timeout` passes or
    /// `cancel` resolves.
    pub async fn finish(
        mut self,
        timeout: Duration,
        cancel: impl Future<Output = ()>,
    ) -> ExecOutput {
        let end = tokio::select! {
            status = self.child.wait() => exited(status),
            () = cancel => End::Cancelled,
            () = tokio::time::sleep(timeout) => End::TimedOut,
        };

        if !matches!(end, End::Exited { .. }) {
            // SIGTERM first, so the CLI can save its session and stop the
            // helpers it runs in sessions of their own.
            self.group.signal(Signal::Terminate);
            if tokio::time::timeout(TERMINATE_GRACE, self.child.wait())
                .await
                .is_err()
            {
                self.group.signal(Signal::Kill);
                if let Err(e) = self.child.kill().await {
                    tracing::warn!("could not kill backend process: {e}");
                }
            }
        }
        // Whatever the backend left running in its group ends with the call.
        drop(self.group);
        if let Some(stdin) = self.stdin {
            stdin.abort();
        }

        let duration = self.started.elapsed();
        let (stdout, stdout_truncated) = self.stdout.finish().await;
        let (stderr, _) = self.stderr.finish().await;
        ExecOutput {
            end,
            stdout,
            stderr,
            stdout_truncated,
            duration,
        }
    }
}

fn exited(status: std::io::Result<std::process::ExitStatus>) -> End {
    let code = match status {
        Ok(status) => status.code(),
        Err(e) => {
            tracing::warn!("could not read the backend's exit status: {e}");
            None
        }
    };
    End::Exited { code }
}

/// Kills its process group when dropped.
struct ProcessGroup {
    pid: Option<u32>,
    live: Arc<Mutex<Live>>,
}

impl ProcessGroup {
    fn signal(&self, signal: Signal) {
        if let Some(pid) = self.pid {
            signal_group(pid, signal);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(Signal::Kill);
        if let Some(pid) = self.pid {
            lock(&self.live).groups.remove(&pid);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Signal {
    Terminate,
    Kill,
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: Signal) {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    let signal = match signal {
        Signal::Terminate => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // SAFETY: killpg takes plain integers and has no memory-safety
    // requirements. `pgid` is a child started with process_group(0), so it
    // names that child's own group and never the bridge's.
    unsafe {
        libc::killpg(pgid, signal);
    }
}

/// Without process groups only the child itself is killed, by
/// `Child::kill` and `kill_on_drop`.
#[cfg(not(unix))]
fn signal_group(_pid: u32, _signal: Signal) {}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    head: usize,
    tail: usize,
}

/// Reads a stream to its end in the background, keeping a bounded part of it.
struct Capture {
    buffer: Arc<Mutex<BoundedBuffer>>,
    reader: Option<JoinHandle<()>>,
}

impl Capture {
    fn start(stream: Option<impl AsyncRead + Unpin + Send + 'static>, limits: Limits) -> Self {
        let buffer = Arc::new(Mutex::new(BoundedBuffer::new(limits)));
        let reader = stream.map(|mut stream| {
            let buffer = buffer.clone();
            tokio::spawn(async move {
                let mut chunk = vec![0; 64 * 1024];
                loop {
                    match stream.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => lock(&buffer).push(&chunk[..n]),
                        Err(e) => {
                            tracing::warn!("could not read backend output: {e}");
                            break;
                        }
                    }
                }
            })
        });
        Self { buffer, reader }
    }

    /// The captured text, and whether part of it was dropped.
    async fn finish(self) -> (String, bool) {
        if let Some(mut reader) = self.reader {
            if tokio::time::timeout(DRAIN_GRACE, &mut reader)
                .await
                .is_err()
            {
                reader.abort();
            }
        }
        let buffer = lock(&self.buffer);
        (buffer.text(), buffer.dropped > 0)
    }
}

/// Keeps the first `head` and the last `tail` bytes written to it.
struct BoundedBuffer {
    limits: Limits,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: usize,
}

impl BoundedBuffer {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            head: Vec::new(),
            tail: VecDeque::new(),
            dropped: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let room = self.limits.head.saturating_sub(self.head.len());
        let (head, rest) = bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(self.limits.tail);
        self.tail.drain(..excess);
        self.dropped += excess;
    }

    fn text(&self) -> String {
        let mut bytes = self.head.clone();
        if self.dropped > 0 {
            // On its own line, so line-based parsers skip it.
            bytes.extend(format!("\n[{} bytes omitted]\n", self.dropped).bytes());
        }
        bytes.extend(&self.tail);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_buffer_keeps_both_ends() {
        let mut buffer = BoundedBuffer::new(Limits { head: 4, tail: 4 });
        for chunk in ["ab", "cdef", "ghijkl"] {
            buffer.push(chunk.as_bytes());
        }
        assert_eq!(buffer.text(), "abcd\n[4 bytes omitted]\nijkl");
        assert!(buffer.tail.len() <= 4);
    }

    #[test]
    fn bounded_buffer_is_lossless_under_the_limit() {
        let mut buffer = BoundedBuffer::new(Limits { head: 4, tail: 4 });
        buffer.push(b"abcdefgh");
        assert_eq!(buffer.text(), "abcdefgh");
        assert_eq!(buffer.dropped, 0);
    }

    #[test]
    fn private_file_is_private_and_removed() {
        let file = PrivateFile::create("txt", "secret").unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(file);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn nothing_starts_after_shutdown() {
        let executor = Executor::default();
        executor.shutdown().await;
        let spec = CommandSpec {
            binary: "true".to_string(),
            ..Default::default()
        };
        let error = executor.start(spec).err().unwrap();
        assert!(error.contains("shutting down"), "{error}");
    }
}
