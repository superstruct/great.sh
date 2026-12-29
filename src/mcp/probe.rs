//! Checking that an MCP server works, by speaking MCP to it.
//!
//! Servers up to protocol revision 2025-11-25 start with an `initialize`
//! handshake. From 2026-07-28 there is no handshake: a server describes itself
//! through `server/discover`, and every request carries its protocol version.
//! The older form is tried first because most servers understand it, and
//! because some of them give up on any other first message.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::timeout;

use crate::platform::sigpipe::IgnoreSigpipe;

const LEGACY_VERSION: &str = "2025-11-25";
const MODERN_VERSION: &str = "2026-07-28";
/// Largest message accepted from a server.
const MAX_MESSAGE: u64 = 16 * 1024 * 1024;
/// Upper bound on `tools/list` pages, against a server that never stops.
const MAX_PAGES: usize = 100;
/// How long a server may take to exit once its input is closed, and again
/// after SIGTERM.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// A server to test, with all references already resolved.
pub enum Target {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        /// Directory to run in: the project's.
        dir: PathBuf,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

/// What a server said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub name: String,
    pub version: Option<String>,
    pub protocol: String,
    pub tools: usize,
}

/// Result of a test that did not fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The handshake completed.
    Ready(Report),
    /// The endpoint exists but wants credentials (HTTP 401 or 403).
    NeedsAuthorization,
}

/// The user interrupted the test; everything has been cleaned up.
#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("interrupted")
    }
}

impl std::error::Error for Interrupted {}

/// Test a server, allowing `limit` for the whole exchange.
///
/// Processes started for the test are gone when this returns, including when
/// it is interrupted: they run in a process group of their own, which the
/// terminal's Ctrl-C does not reach.
pub async fn probe(target: &Target, limit: Duration) -> Result<Outcome> {
    // A server that exits at once closes the pipe we write to.
    let _guard = IgnoreSigpipe::new();
    match target {
        Target::Stdio { .. } => probe_stdio(target, limit).await,
        Target::Http { url, headers } => {
            tokio::select! {
                result = timeout(limit, probe_http(url, headers)) => {
                    result.unwrap_or_else(|_| Err(timed_out(limit)))
                }
                () = interrupted() => Err(Interrupted.into()),
            }
        }
    }
}

fn timed_out(limit: Duration) -> anyhow::Error {
    anyhow!("no complete answer within {} seconds", limit.as_secs())
}

/// Resolves when the user asks the process to stop.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    if tokio::signal::ctrl_c().await.is_err() {
        // Without a handler the default action applies; never resolve.
        std::future::pending::<()>().await;
    }
}

// -------------------------------------------------------------------
// Messages
// -------------------------------------------------------------------

fn initialize_params() -> Value {
    json!({
        "protocolVersion": LEGACY_VERSION,
        "capabilities": {},
        "clientInfo": {"name": "great", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// Add the per-request metadata required since revision 2026-07-28.
fn modern_params(mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
        "io.modelcontextprotocol/clientInfo": {
            "name": "great", "version": env!("CARGO_PKG_VERSION"),
        },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    params
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// The `result` of a response, or its error as text.
fn into_result(response: Value) -> Result<Value> {
    if let Some(error) = response.get("error") {
        let message = error["message"].as_str().unwrap_or("unspecified error");
        let supported = error["data"]["supported"]
            .as_array()
            .map(|versions| {
                let list: Vec<&str> = versions.iter().filter_map(Value::as_str).collect();
                format!(" (server supports {})", list.join(", "))
            })
            .unwrap_or_default();
        bail!("{message}{supported}");
    }
    match response.get("result") {
        Some(result) if result.is_object() => Ok(result.clone()),
        _ => bail!("the response has no result"),
    }
}

fn report(info: &Value, protocol: String, tools: usize) -> Report {
    Report {
        name: info["name"]
            .as_str()
            .unwrap_or("unnamed server")
            .to_string(),
        version: info["version"].as_str().map(str::to_string),
        protocol,
        tools,
    }
}

/// A connection that can exchange requests with a server.
trait Connection {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value>;
    async fn notify(&mut self, method: &str) -> Result<()>;
}

/// The `initialize` handshake of revisions up to 2025-11-25.
async fn legacy_handshake(connection: &mut impl Connection) -> Result<Report> {
    let result = connection.call("initialize", initialize_params()).await?;
    let protocol = result["protocolVersion"]
        .as_str()
        .context("the initialize response has no protocolVersion")?
        .to_string();
    connection.notify("notifications/initialized").await?;
    let tools = if result["capabilities"]["tools"].is_object() {
        count_tools(connection, false).await?
    } else {
        0
    };
    Ok(report(&result["serverInfo"], protocol, tools))
}

/// Discovery for servers that only speak revision 2026-07-28.
async fn modern_handshake(connection: &mut impl Connection) -> Result<Report> {
    let result = connection
        .call("server/discover", modern_params(json!({})))
        .await?;
    let versions: Vec<&str> = result["supportedVersions"]
        .as_array()
        .context("the server/discover response has no supportedVersions")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if !versions.contains(&MODERN_VERSION) {
        bail!(
            "no protocol version in common (server supports {})",
            versions.join(", ")
        );
    }
    let tools = if result["capabilities"]["tools"].is_object() {
        count_tools(connection, true).await?
    } else {
        0
    };
    let info = &result["_meta"]["io.modelcontextprotocol/serverInfo"];
    Ok(report(info, MODERN_VERSION.to_string(), tools))
}

async fn count_tools(connection: &mut impl Connection, modern: bool) -> Result<usize> {
    let mut count = 0;
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let params = if modern {
            modern_params(params)
        } else {
            params
        };
        let page = connection
            .call("tools/list", params)
            .await
            .context("tools/list failed")?;
        count += page["tools"]
            .as_array()
            .context("the tools/list response has no tools")?
            .len();
        cursor = page["nextCursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            return Ok(count);
        }
    }
    bail!("tools/list did not finish after {MAX_PAGES} pages")
}

// -------------------------------------------------------------------
// stdio
// -------------------------------------------------------------------

async fn probe_stdio(target: &Target, limit: Duration) -> Result<Outcome> {
    let deadline = tokio::time::Instant::now() + limit;
    let left = || deadline.saturating_duration_since(tokio::time::Instant::now());

    let legacy = with_process(target, left(), limit, false).await;
    let legacy_error = match legacy {
        Ok(report) => return Ok(Outcome::Ready(report)),
        Err(e) if e.is::<Interrupted>() || left().is_zero() => return Err(e),
        Err(e) => e,
    };

    // A fresh process, since the server may have stopped at the first message.
    match with_process(target, left(), limit, true).await {
        Ok(report) => Ok(Outcome::Ready(report)),
        Err(e) if e.is::<Interrupted>() => Err(e),
        Err(modern_error) => {
            let (legacy, modern) = (format!("{legacy_error:#}"), format!("{modern_error:#}"));
            if legacy == modern {
                bail!("{legacy}");
            }
            bail!("initialize: {legacy}; server/discover: {modern}")
        }
    }
}

/// Start the server, run one handshake, and always take the server down again.
async fn with_process(
    target: &Target,
    remaining: Duration,
    limit: Duration,
    modern: bool,
) -> Result<Report> {
    let mut process = ServerProcess::start(target)?;
    let handshake = async {
        if modern {
            modern_handshake(&mut process).await
        } else {
            legacy_handshake(&mut process).await
        }
    };
    let result = tokio::select! {
        result = timeout(remaining, handshake) => {
            result.unwrap_or_else(|_| Err(timed_out(limit)))
        }
        () = interrupted() => Err(Interrupted.into()),
    };
    process.stop().await;
    result
}

struct ServerProcess {
    child: Child,
    group: ProcessGroup,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: tokio::task::JoinHandle<String>,
    next_id: u64,
}

impl ServerProcess {
    fn start(target: &Target) -> Result<Self> {
        let Target::Stdio {
            command,
            args,
            env,
            dir,
        } = target
        else {
            bail!("not a stdio server");
        };

        // A relative path means relative to the project, wherever great runs.
        let program = if command.contains(std::path::MAIN_SEPARATOR) {
            dir.join(command)
        } else {
            PathBuf::from(command)
        };
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .envs(env)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("could not start '{command}'"))?;
        let group = ProcessGroup(child.id());
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().context("no server output")?;
        let stderr = child.stderr.take().context("no server error output")?;

        Ok(Self {
            child,
            group,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: tokio::spawn(last_line(stderr)),
            next_id: 1,
        })
    }

    async fn send(&mut self, message: &Value) {
        if let Some(stdin) = &mut self.stdin {
            // If the server is gone, reading its output reports that better.
            let _ = stdin.write_all(format!("{message}\n").as_bytes()).await;
            let _ = stdin.flush().await;
        }
    }

    /// Explain why the server's output ended.
    async fn exit_error(&mut self) -> anyhow::Error {
        let status = match timeout(EXIT_GRACE, self.child.wait()).await {
            Ok(Ok(status)) => format!("the server exited ({status}) without answering"),
            _ => "the server closed its output without answering".to_string(),
        };
        let detail = match timeout(EXIT_GRACE, &mut self.stderr).await {
            Ok(Ok(line)) if !line.is_empty() => format!(": {line}"),
            _ => String::new(),
        };
        anyhow!("{status}{detail}")
    }

    async fn stop(mut self) {
        // Closing its input is how a stdio server is asked to exit.
        drop(self.stdin.take());
        let _ = timeout(EXIT_GRACE, self.child.wait()).await;
        if self.group.is_alive() {
            self.group.signal_terminate();
            let deadline = tokio::time::Instant::now() + EXIT_GRACE;
            while self.group.is_alive() && tokio::time::Instant::now() < deadline {
                // Reap the leader, which otherwise counts as alive.
                let _ = self.child.try_wait();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        self.group.kill();
        let _ = timeout(EXIT_GRACE, self.child.wait()).await;
        self.stderr.abort();
    }
}

impl Connection for ServerProcess {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&request(id, method, params)).await;

        loop {
            let mut line = Vec::new();
            let read = (&mut self.stdout)
                .take(MAX_MESSAGE)
                .read_until(b'\n', &mut line)
                .await
                .context("failed to read from the server")?;
            if read == 0 {
                return Err(self.exit_error().await);
            }
            if read as u64 == MAX_MESSAGE {
                bail!("the server sent an oversized message");
            }
            // Skip notifications, and log lines from servers that misuse stdout.
            if let Ok(message) = serde_json::from_slice::<Value>(&line) {
                if message["id"] == id && message.get("method").is_none() {
                    return into_result(message);
                }
            }
        }
    }

    async fn notify(&mut self, method: &str) -> Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "method": method}))
            .await;
        Ok(())
    }
}

/// Drain a stream, keeping its last non-empty line.
async fn last_line(stream: impl tokio::io::AsyncRead + Unpin) -> String {
    let mut reader = BufReader::new(stream);
    let mut last = String::new();
    loop {
        let mut line = Vec::new();
        match (&mut reader)
            .take(64 * 1024)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => return last,
            Ok(_) => {
                let line = String::from_utf8_lossy(&line);
                if !line.trim().is_empty() {
                    last = line.trim().chars().take(300).collect();
                }
            }
        }
    }
}

/// The process group a server runs in, holding its pid while it exists.
///
/// Launchers such as `npx` start the real server as a child, so stopping only
/// the process that was spawned would leave the server running.
struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) -> bool {
        match self.0.and_then(|pid| libc::pid_t::try_from(pid).ok()) {
            // SAFETY: kill has no memory effects. The group was created for
            // this server, so nothing else can be in it.
            Some(pgid) if pgid > 1 => unsafe { libc::kill(-pgid, signal) == 0 },
            _ => false,
        }
    }

    #[cfg(unix)]
    fn is_alive(&self) -> bool {
        self.signal(0)
    }

    #[cfg(unix)]
    fn signal_terminate(&self) {
        self.signal(libc::SIGTERM);
    }

    #[cfg(unix)]
    fn kill(&mut self) {
        self.signal(libc::SIGKILL);
        self.0 = None;
    }

    // Elsewhere the child itself is killed when it is dropped.
    #[cfg(not(unix))]
    fn is_alive(&self) -> bool {
        false
    }
    #[cfg(not(unix))]
    fn signal_terminate(&self) {}
    #[cfg(not(unix))]
    fn kill(&mut self) {
        self.0 = None;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // Only reached with a live group if the test itself panicked.
        self.kill();
    }
}

// -------------------------------------------------------------------
// HTTP
// -------------------------------------------------------------------

/// The endpoint refused us for lack of credentials.
#[derive(Debug)]
struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authorization required")
    }
}

impl std::error::Error for Unauthorized {}

async fn probe_http(url: &str, headers: &BTreeMap<String, String>) -> Result<Outcome> {
    let mut connection = HttpConnection::new(url, headers)?;
    let legacy = legacy_handshake(&mut connection).await;
    connection.end_session().await;
    let legacy_error = match legacy {
        Ok(report) => return Ok(Outcome::Ready(report)),
        Err(e) if e.is::<Unauthorized>() => return Ok(Outcome::NeedsAuthorization),
        Err(e) if e.is::<Unreachable>() => return Err(e),
        Err(e) => e,
    };

    let mut connection = HttpConnection::new(url, headers)?;
    connection.modern = true;
    match modern_handshake(&mut connection).await {
        Ok(report) => Ok(Outcome::Ready(report)),
        Err(e) if e.is::<Unauthorized>() => Ok(Outcome::NeedsAuthorization),
        Err(modern_error) => {
            bail!("initialize: {legacy_error:#}; server/discover: {modern_error:#}")
        }
    }
}

/// The request got no HTTP response at all.
#[derive(Debug)]
struct Unreachable(String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not connect: {}", self.0)
    }
}

impl std::error::Error for Unreachable {}

struct HttpConnection {
    client: reqwest::Client,
    url: String,
    modern: bool,
    /// Negotiated legacy version, sent back on later requests.
    version: Option<String>,
    session: Option<String>,
    next_id: u64,
}

impl HttpConnection {
    fn new(url: &str, headers: &BTreeMap<String, String>) -> Result<Self> {
        let mut map = reqwest::header::HeaderMap::new();
        for (name, value) in headers {
            let header = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("'{name}' is not a valid header name"))?;
            let mut value = reqwest::header::HeaderValue::from_str(value)
                .with_context(|| format!("header '{name}' has an invalid value"))?;
            value.set_sensitive(true);
            map.insert(header, value);
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("great/", env!("CARGO_PKG_VERSION")))
            .default_headers(map)
            // The configured headers may hold credentials, so they must not
            // follow a redirect to another host.
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let same_origin = attempt.previous().first().is_some_and(|first| {
                    (
                        first.scheme(),
                        first.host_str(),
                        first.port_or_known_default(),
                    ) == (
                        attempt.url().scheme(),
                        attempt.url().host_str(),
                        attempt.url().port_or_known_default(),
                    )
                });
                if same_origin && attempt.previous().len() < 5 {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .context("failed to create an HTTP client")?;
        Ok(Self {
            client,
            url: url.to_string(),
            modern: false,
            version: None,
            session: None,
            next_id: 1,
        })
    }

    async fn post(&self, message: &Value) -> Result<reqwest::Response> {
        let mut request = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .json(message);
        if self.modern {
            request = request
                .header("MCP-Protocol-Version", MODERN_VERSION)
                .header("Mcp-Method", message["method"].as_str().unwrap_or_default());
        } else if let Some(version) = &self.version {
            request = request.header("MCP-Protocol-Version", version);
        }
        if let Some(session) = &self.session {
            request = request.header("Mcp-Session-Id", session);
        }
        // The URL may contain a secret, so it is kept out of error messages.
        request.send().await.map_err(|e| {
            let e = e.without_url();
            let cause = std::error::Error::source(&e)
                .map(|s| s.to_string())
                .unwrap_or_else(|| e.to_string());
            Unreachable(cause).into()
        })
    }

    /// End a legacy session; servers without sessions ignore or reject this.
    async fn end_session(&self) {
        if let Some(session) = &self.session {
            let request = self
                .client
                .delete(&self.url)
                .header("Mcp-Session-Id", session)
                .send();
            let _ = timeout(Duration::from_secs(2), request).await;
        }
    }
}

impl Connection for HttpConnection {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let response = self.post(&request(id, method, params)).await?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            return Err(Unauthorized.into());
        }
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = session.to_str().ok().map(str::to_string);
        }

        match read_response(response, id).await? {
            Some(message) => {
                let result = into_result(message)?;
                if method == "initialize" {
                    self.version = result["protocolVersion"].as_str().map(str::to_string);
                }
                Ok(result)
            }
            None if status.is_success() => bail!("the endpoint did not send an MCP response"),
            None => bail!("the endpoint answered HTTP {status}"),
        }
    }

    async fn notify(&mut self, method: &str) -> Result<()> {
        self.post(&json!({"jsonrpc": "2.0", "method": method}))
            .await
            .map(|_| ())
    }
}

/// Read the JSON-RPC response to request `id` from an HTTP response, which is
/// either one JSON document or an event stream that may stay open afterwards.
async fn read_response(mut response: reqwest::Response, id: u64) -> Result<Option<Value>> {
    let is_stream = response
        .headers()
        .get("content-type")
        .and_then(|t| t.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    let mut events = EventStream::default();
    let mut body = Vec::new();

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| anyhow!("failed to read the response: {}", e.without_url()))?
    {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > MAX_MESSAGE {
            bail!("the server sent an oversized response");
        }
        if is_stream {
            for data in events.push(&chunk) {
                if let Ok(message) = serde_json::from_str::<Value>(&data) {
                    if message["id"] == id && message.get("method").is_none() {
                        return Ok(Some(message));
                    }
                }
            }
        }
    }
    if is_stream {
        return Ok(None);
    }
    Ok(serde_json::from_slice::<Value>(&body)
        .ok()
        .filter(|m| m["jsonrpc"] == "2.0"))
}

/// Incremental parser for the `data` of server-sent events.
#[derive(Default)]
struct EventStream {
    pending: Vec<u8>,
    data: Vec<String>,
}

impl EventStream {
    /// Add received bytes and return the data of each event they complete.
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut complete = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    complete.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data
                    .push(data.strip_prefix(' ').unwrap_or(data).to_string());
            }
        }
        complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_assembled_across_chunks() {
        let mut stream = EventStream::default();
        assert!(stream.push(b": keep-alive\r\nevent: mess").is_empty());
        assert!(stream.push(b"age\r\ndata: {\"a\":\r\n").is_empty());
        assert_eq!(
            stream.push(b"data: 1}\r\n\r\ndata:x\n\n"),
            ["{\"a\":\n1}", "x"]
        );
    }

    #[test]
    fn errors_name_the_versions_a_server_supports() {
        let err = into_result(json!({
            "id": 1,
            "error": {"code": -32022, "message": "Unsupported protocol version",
                      "data": {"supported": ["2027-01-01"], "requested": "2026-07-28"}}
        }))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Unsupported protocol version (server supports 2027-01-01)"
        );
        assert!(into_result(json!({"id": 1})).is_err());
    }
}
