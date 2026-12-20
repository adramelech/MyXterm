//! The stdio bridge: `myxterm mcp --client <id>` (design 4.1, 5.4; review R2-M8, Q4).
//!
//! It speaks MCP (JSON-RPC 2.0, one message per line) on stdin and stdout and forwards tool calls as typed frames to
//! the running app. It holds no policy: the app validates everything again.
//!
//! - stdout carries protocol messages only, one per line, under one lock; nothing else ever writes to it.
//! - `initialize`, `ping` and `tools/list` are answered by the bridge itself (they are constants), also when the app is
//!   not running, so a client's start-up check never depends on the app.
//! - Concurrent: the stdin reader is never blocked by a call; calls are multiplexed by id over one IPC connection; a
//!   separate thread delivers results and progress; `notifications/cancelled` reaches the app at once.
//! - The app is contacted only on a `tools/call` (no polling, no timer); after `app_not_running` the next call tries
//!   again.
//! - When stdin ends the IPC connection is closed, and the app withdraws every request of that connection.
//! - Bounds: a stdin line is at most [`LINE_MAX`] bytes; JSON-RPC batches (arrays) are refused; requests before
//!   `initialize` are refused.

use crate::handshake::{self, NONCE_LEN, Role, TOKEN_LEN};
use crate::tools::{self, ToolCall};
use crate::wire::{self, ErrorCode, IPC_VERSION, Ran, Status, ToApp, ToBridge, ToolResult};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

/// Longest stdin line.
pub const LINE_MAX: usize = 256 * 1024;

/// MCP protocol versions offered, newest first. `2025-03-26` is not offered: it allowed JSON-RPC batches, which this
/// bridge refuses (review Q4).
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];

/// The version to answer `initialize` with: the client's if offered, otherwise the newest.
pub fn negotiate(requested: Option<&str>) -> &'static str {
    PROTOCOL_VERSIONS
        .iter()
        .find(|v| Some(**v) == requested)
        .copied()
        .unwrap_or(PROTOCOL_VERSIONS[0])
}

/// One connection to the app, after the handshake.
pub struct Conn {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Closes both directions (so the reader thread ends).
    pub shutdown: Box<dyn Fn() + Send + Sync>,
    /// Called once the handshake succeeded: lifts the handshake deadline.
    pub ready: Option<Box<dyn FnOnce() + Send>>,
}

/// Opens a raw connection to the app's endpoint (Unix socket, Windows pipe; a test double in tests).
///
/// Contract (review 3b-3 recheck): an error from the writer means the frame's last byte was not delivered. The bridge
/// shuts the connection on any write error before it writes again, so the app can never complete that frame, and a
/// `run_command` whose write failed is answered `ran: no`. A writer that can fail after full delivery (a buffered
/// writer that fails in `flush`, or a pipe that reports late) breaks this and must not be used here as is.
pub trait Connector: Send + Sync + 'static {
    /// `Err(AppNotRunning)` when there is no endpoint or it is not trustworthy.
    fn open(&self) -> Result<Conn, ErrorCode>;
}

/// No endpoint on this platform yet (Windows until its pipe lands): `initialize`, `ping` and `tools/list` still work;
/// calls answer `app_not_running`.
pub struct Unavailable;

impl Connector for Unavailable {
    fn open(&self) -> Result<Conn, ErrorCode> {
        Err(ErrorCode::AppNotRunning)
    }
}

/// Runs the handshake on a fresh connection (design 5.3). With a token (Windows) the app must prove it holds it before
/// anything else is sent; without one (macOS, Linux) the 0700 control directory is the check.
pub fn handshake(
    mut conn: Conn,
    client_id: &str,
    token: Option<&[u8; TOKEN_LEN]>,
) -> Result<Conn, ErrorCode> {
    let fail = |_| ErrorCode::AppNotRunning;
    let nonce_b = handshake::nonce().map_err(fail)?;
    wire::write_frame(
        &mut conn.writer,
        &ToApp::Hello {
            ipc_version: IPC_VERSION,
            client_id: client_id.to_string(),
            nonce_b: hex::encode(nonce_b),
        },
    )
    .map_err(fail)?;
    let body = wire::read_frame(&mut conn.reader, wire::PRE_AUTH_MAX)
        .map_err(fail)?
        .ok_or(ErrorCode::AppNotRunning)?;
    let (nonce_s, proof_s) = match wire::parse::<ToBridge>(&body) {
        Ok(ToBridge::Challenge { nonce_s, proof }) => (nonce_s, proof),
        Ok(ToBridge::Refused { code }) => return Err(code),
        // An app that can't parse a newer bridge's frames still answers `refused`; anything else is not our app.
        _ => return Err(ErrorCode::AppNotRunning),
    };
    let mut ns = [0u8; NONCE_LEN];
    hex::decode_to_slice(&nonce_s, &mut ns).map_err(|_| ErrorCode::AppNotRunning)?;
    let proof_b = match token {
        Some(k) => {
            let claimed = proof_s
                .as_deref()
                .and_then(|p| hex::decode(p).ok())
                .ok_or(ErrorCode::AppNotRunning)?;
            if !handshake::verify(
                k,
                Role::Server,
                IPC_VERSION,
                client_id,
                &nonce_b,
                &ns,
                &claimed,
            ) {
                // Not the app holding this client's token (pipe squatting): send nothing else.
                (conn.shutdown)();
                return Err(ErrorCode::AppNotRunning);
            }
            Some(hex::encode(handshake::proof(
                k,
                Role::Bridge,
                IPC_VERSION,
                client_id,
                &nonce_b,
                &ns,
            )))
        }
        None => None,
    };
    wire::write_frame(&mut conn.writer, &ToApp::Proof { proof: proof_b }).map_err(fail)?;
    let body = wire::read_frame(&mut conn.reader, wire::PRE_AUTH_MAX)
        .map_err(fail)?
        .ok_or(ErrorCode::AppNotRunning)?;
    match wire::parse::<ToBridge>(&body) {
        Ok(ToBridge::Welcome) => Ok(conn),
        Ok(ToBridge::Refused { code }) => Err(code),
        _ => Err(ErrorCode::AppNotRunning),
    }
}

/// How long a write to the app may block (addendum 7.1, review S2).
pub const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long past a call's own `wait_s` the bridge waits for the app before answering for it (addendum 7.1, S2): the
/// app's answer normally comes within `wait_s`; this covers a slow audit sync, never a lost call.
const WATCHDOG_GRACE: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(15)
};

/// What kind of call is waiting, for the answer the bridge gives itself when the app is lost (review 3b-3 M1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    List,
    Run,
    FollowUp,
}

impl Kind {
    fn of(call: &ToolCall) -> Kind {
        match call {
            ToolCall::ListProfiles { .. } => Kind::List,
            ToolCall::RunCommand { .. } => Kind::Run,
            ToolCall::CommandStatus { .. } | ToolCall::CancelCommand { .. } => Kind::FollowUp,
        }
    }

    /// The app went away (or did not answer in time) after the call was sent.
    fn lost(self) -> ToolResult {
        match self {
            Kind::Run => {
                let mut r = ToolResult::status(Status::OutcomeUnknown);
                r.ran = Some(Ran::Unknown);
                r
            }
            Kind::FollowUp => {
                let mut r = ToolResult::error(ErrorCode::AppNotRunning);
                r.ran = Some(Ran::Unknown);
                r
            }
            Kind::List => ToolResult::error(ErrorCode::AppNotRunning),
        }
    }

    /// The call never reached the app: the connection was closed before the app could read a whole frame, so no
    /// card can exist for it (review 3b-3 M3).
    fn not_sent(self) -> ToolResult {
        let mut r = ToolResult::error(ErrorCode::AppNotRunning);
        r.ran = match self {
            Kind::Run => Some(Ran::No),
            Kind::FollowUp => Some(Ran::Unknown),
            Kind::List => None,
        };
        r
    }
}

struct Pending {
    rpc_id: Value,
    kind: Kind,
    /// The connection the call was sent on: only its end answers the call (review 3b-3 recheck R1).
    generation: u64,
    progress_token: Option<Value>,
    progress: u64,
}

struct Ipc {
    writer: Box<dyn Write + Send>,
    shutdown: Arc<dyn Fn() + Send + Sync>,
    generation: u64,
}

struct Shared {
    out: Mutex<Box<dyn Write + Send>>,
    ipc: Mutex<Option<Ipc>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_call: AtomicU64,
    generation: AtomicU64,
    initialized: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic while holding one of these only ever leaves a half-written line; the bridge exits on the next error.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    fn send(&self, msg: &Value) {
        let mut line = msg.to_string();
        line.push('\n');
        let mut out = lock(&self.out);
        let _ = out.write_all(line.as_bytes()).and_then(|()| out.flush());
    }

    fn respond(&self, id: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn error(&self, id: &Value, code: i64, message: &str) {
        self.send(
            &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        );
    }

    /// The connection is gone: every call still waiting gets an answer now.
    fn fail_pending(&self, generation: u64) {
        {
            let mut ipc = lock(&self.ipc);
            if ipc.as_ref().is_some_and(|i| i.generation == generation) {
                *ipc = None;
            }
        }
        // Only this connection's calls: after a cut write the next call may already wait on a new connection, and
        // the old reader ending must not answer it (review 3b-3 recheck R1).
        let drained: Vec<Pending> = {
            let mut pending = lock(&self.pending);
            let ids: Vec<u64> = pending
                .iter()
                .filter(|(_, p)| p.generation == generation)
                .map(|(n, _)| *n)
                .collect();
            ids.into_iter().filter_map(|n| pending.remove(&n)).collect()
        };
        for p in drained {
            self.respond(&p.rpc_id, p.kind.lost().to_mcp());
        }
    }

    /// A write to the app failed or timed out, possibly after part of a frame left: the framing can no longer be
    /// trusted, so the connection ends now and the reader answers every call still waiting; the next call
    /// reconnects (review 3b-3 M3).
    fn drop_ipc(&self) {
        if let Some(ipc) = lock(&self.ipc).take() {
            (ipc.shutdown)();
        }
    }
}

/// The bridge for one paired client.
pub struct Bridge<C: Connector> {
    client_id: String,
    connector: C,
    token: Option<Zeroizing<[u8; TOKEN_LEN]>>,
    version: String,
}

impl<C: Connector> Bridge<C> {
    pub fn new(
        client_id: String,
        connector: C,
        token: Option<Zeroizing<[u8; TOKEN_LEN]>>,
    ) -> Bridge<C> {
        Bridge {
            client_id,
            connector,
            token,
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    /// The version reported in `serverInfo` (the app's own version).
    pub fn with_server_version(mut self, version: impl Into<String>) -> Bridge<C> {
        self.version = version.into();
        self
    }

    /// Serves until stdin ends.
    pub fn run<R: BufRead>(self, mut stdin: R, stdout: Box<dyn Write + Send>) -> io::Result<()> {
        let shared = Arc::new(Shared {
            out: Mutex::new(stdout),
            ipc: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            next_call: AtomicU64::new(1),
            generation: AtomicU64::new(0),
            initialized: AtomicBool::new(false),
        });
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match read_line_bounded(&mut stdin, &mut buf)? {
                Line::Eof => break,
                Line::TooLong => shared.error(&Value::Null, -32700, "line too long"),
                Line::Ok => self.handle_line(&shared, &buf),
            }
        }
        // Closing the connection tells the app to withdraw this bridge's requests.
        if let Some(ipc) = lock(&shared.ipc).take() {
            (ipc.shutdown)();
        }
        Ok(())
    }

    fn handle_line(&self, shared: &Arc<Shared>, line: &[u8]) {
        let text = match std::str::from_utf8(line) {
            Ok(t) => t.trim(),
            Err(_) => return shared.error(&Value::Null, -32700, "not UTF-8"),
        };
        if text.is_empty() {
            return;
        }
        // Addendum 7.2: a repeated key anywhere (a second `command`, `id` or `method`) refuses the whole line before
        // anything is read from it; no id can be trusted then either.
        let msg: Value = match wire::strict_value(text.as_bytes()) {
            Ok(v) => v,
            Err(_) => return shared.error(&Value::Null, -32700, "parse error"),
        };
        let Value::Object(obj) = &msg else {
            return shared.error(
                &Value::Null,
                -32600,
                "batches and non-object messages are not supported",
            );
        };
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return; // a response or something else from the client: nothing to answer
        };
        let params = obj.get("params");
        match obj.get("id") {
            None => self.notification(shared, method, params),
            Some(id) if valid_id(id) => self.request(shared, id, method, params),
            Some(_) => shared.error(&Value::Null, -32600, "invalid id"),
        }
    }

    fn notification(&self, shared: &Arc<Shared>, method: &str, params: Option<&Value>) {
        if method != "notifications/cancelled" {
            return; // notifications/initialized and anything else: no answer, ever
        }
        let Some(rid) = params
            .and_then(|p| p.get("requestId"))
            .filter(|r| valid_id(r))
        else {
            return;
        };
        let call = lock(&shared.pending)
            .iter()
            .find(|(_, p)| &p.rpc_id == rid)
            .map(|(c, _)| *c);
        if let Some(call) = call {
            let failed = lock(&shared.ipc).as_mut().is_some_and(|ipc| {
                wire::write_frame(&mut ipc.writer, &ToApp::Cancel { call }).is_err()
            });
            if failed {
                shared.drop_ipc();
            }
        }
    }

    fn request(&self, shared: &Arc<Shared>, id: &Value, method: &str, params: Option<&Value>) {
        match method {
            "initialize" => {
                let requested = params
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(Value::as_str);
                shared.initialized.store(true, Ordering::SeqCst);
                shared.respond(
                    id,
                    json!({
                        "protocolVersion": negotiate(requested),
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {"name": "myxterm", "version": self.version},
                        "instructions": tools::INSTRUCTIONS,
                    }),
                );
            }
            "ping" => shared.respond(id, json!({})),
            _ if !shared.initialized.load(Ordering::SeqCst) => {
                shared.error(id, -32600, "initialize first")
            }
            "tools/list" => shared.respond(id, tools::list()),
            "tools/call" => self.call(shared, id, params),
            _ => shared.error(id, -32601, "method not found"),
        }
    }

    fn call(&self, shared: &Arc<Shared>, id: &Value, params: Option<&Value>) {
        let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
            return shared.error(id, -32602, "missing tool name");
        };
        if !matches!(
            name,
            "list_profiles" | "run_command" | "command_status" | "cancel_command"
        ) {
            return shared.error(id, -32602, "unknown tool");
        }
        let call = match ToolCall::parse(name, params.and_then(|p| p.get("arguments"))) {
            Ok(c) => c,
            Err(_) => {
                // Nothing was sent (review 3b-3 recheck R2): a run did not run; a follow-up refused at call level
                // says nothing about its command.
                let mut r = ToolResult::error(ErrorCode::InvalidArguments);
                r.ran = (name == "run_command").then_some(Ran::No);
                return shared.respond(id, r.to_mcp());
            }
        };
        let progress_token = params
            .and_then(|p| p.get("_meta"))
            .and_then(|m| m.get("progressToken"))
            .filter(|t| valid_id(t))
            .cloned();
        // Addendum 7.2 (review M5): one in-flight call per id, so a cancel can never reach another call.
        if lock(&shared.pending).values().any(|p| &p.rpc_id == id) {
            return shared.error(
                &Value::Null,
                -32600,
                "this id is already in use by a call in progress",
            );
        }
        if let Err(code) = self.ensure_ipc(shared) {
            // No connection: nothing was sent (review 3b-3 recheck R2).
            let mut r = ToolResult::error(code);
            r.ran = match Kind::of(&call) {
                Kind::Run => Some(Ran::No),
                Kind::FollowUp if code == ErrorCode::AppNotRunning => Some(Ran::Unknown),
                Kind::FollowUp | Kind::List => None,
            };
            return shared.respond(id, r.to_mcp());
        }
        let generation = lock(&shared.ipc).as_ref().map_or(0, |i| i.generation);
        let wait = match &call {
            ToolCall::RunCommand { wait_s, .. } | ToolCall::CommandStatus { wait_s, .. } => {
                u64::from(*wait_s)
            }
            ToolCall::ListProfiles { .. } | ToolCall::CancelCommand { .. } => 0,
        };
        let n = shared.next_call.fetch_add(1, Ordering::SeqCst);
        lock(&shared.pending).insert(
            n,
            Pending {
                rpc_id: id.clone(),
                kind: Kind::of(&call),
                generation,
                progress_token: progress_token.clone(),
                progress: 0,
            },
        );
        let sent = match lock(&shared.ipc).as_mut() {
            Some(ipc) => wire::write_frame(
                &mut ipc.writer,
                &ToApp::Call {
                    call: n,
                    request: call,
                    progress: progress_token.is_some(),
                },
            )
            .is_ok(),
            None => false,
        };
        if !sent {
            // Part of the frame may have left; the connection ends before any later frame could complete it, so the
            // app never reads this call (review 3b-3 M3).
            let p = lock(&shared.pending).remove(&n);
            shared.drop_ipc();
            if let Some(p) = p {
                shared.respond(&p.rpc_id, p.kind.not_sent().to_mcp());
            }
            return;
        }
        // Addendum 7.1 (review S2): the agent never waits past wait_s plus a grace for an app that does not answer.
        // A late answer from the app finds no pending call and is dropped.
        let s = shared.clone();
        let _ = std::thread::Builder::new()
            .name("mcp-bridge-watchdog".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(wait) + WATCHDOG_GRACE);
                if let Some(p) = lock(&s.pending).remove(&n) {
                    s.respond(&p.rpc_id, p.kind.lost().to_mcp());
                }
            });
    }

    fn ensure_ipc(&self, shared: &Arc<Shared>) -> Result<(), ErrorCode> {
        if lock(&shared.ipc).is_some() {
            return Ok(());
        }
        let raw = self.connector.open()?;
        let conn = handshake(raw, &self.client_id, self.token.as_deref())?;
        let Conn {
            mut reader,
            writer,
            shutdown,
            ready,
        } = conn;
        if let Some(ready) = ready {
            ready();
        }
        let shutdown: Arc<dyn Fn() + Send + Sync> = Arc::from(shutdown);
        let generation = shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *lock(&shared.ipc) = Some(Ipc {
            writer,
            shutdown,
            generation,
        });
        let s = shared.clone();
        std::thread::Builder::new()
            .name("mcp-bridge-ipc".into())
            .spawn(move || {
                while let Ok(Some(body)) = wire::read_frame(&mut reader, wire::FRAME_MAX) {
                    match wire::parse::<ToBridge>(&body) {
                        Ok(ToBridge::Result { call, result }) => {
                            if let Some(p) = lock(&s.pending).remove(&call) {
                                s.respond(&p.rpc_id, result.to_mcp());
                            }
                        }
                        Ok(ToBridge::Progress { call, status }) => {
                            let note = lock(&s.pending).get_mut(&call).and_then(|p| {
                                p.progress += 1;
                                p.progress_token.clone().map(|t| (t, p.progress))
                            });
                            if let Some((token, n)) = note {
                                s.send(&json!({
                                    "jsonrpc": "2.0",
                                    "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": n, "message": progress_text(status)},
                                }));
                            }
                        }
                        _ => break,
                    }
                }
                s.fail_pending(generation);
            })
            .map_err(|_| ErrorCode::Internal)?;
        Ok(())
    }
}

/// Progress messages are constants: no command text, host names or remote output (review R2-S18).
fn progress_text(s: Status) -> &'static str {
    match s {
        Status::PendingApproval => "waiting for the user's approval in MyXterm",
        Status::Connecting => "connecting",
        Status::Running => "running",
        _ => "finished",
    }
}

enum Line {
    Ok,
    TooLong,
    Eof,
}

/// Reads one line of at most [`LINE_MAX`] bytes; a longer one is consumed to its end and reported.
/// A JSON-RPC id the bridge accepts (addendum 7.2, review M5): a string of at most 128 bytes, or an exact integer.
/// Floats and integers beyond 64 bits are refused: two different ids must never compare equal.
fn valid_id(id: &Value) -> bool {
    match id {
        Value::String(s) => s.len() <= 128,
        Value::Number(n) => n.is_u64() || n.is_i64(),
        _ => false,
    }
}

fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> io::Result<Line> {
    let n = r
        .by_ref()
        .take((LINE_MAX + 1) as u64)
        .read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(Line::Eof);
    }
    // Addendum 7.2 (review S5): a last line cut off without its newline is dropped, never parsed.
    if buf.len() <= LINE_MAX && buf.last() != Some(&b'\n') {
        return Ok(Line::Eof);
    }
    if buf.len() > LINE_MAX && buf.last() != Some(&b'\n') {
        // Skip the rest of the line in bounded pieces.
        loop {
            let mut skip = Vec::new();
            let m = r.by_ref().take(64 * 1024).read_until(b'\n', &mut skip)?;
            if m == 0 || skip.last() == Some(&b'\n') {
                break;
            }
        }
        return Ok(Line::TooLong);
    }
    Ok(Line::Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc;

    /// A connector that is never reachable.
    struct Down;
    impl Connector for Down {
        fn open(&self) -> Result<Conn, ErrorCode> {
            Err(ErrorCode::AppNotRunning)
        }
    }

    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);
    impl Write for Out {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            lock(&self.0).extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Out {
        fn lines(&self) -> Vec<Value> {
            String::from_utf8(lock(&self.0).clone())
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }
    }

    fn run_with<C: Connector>(c: C, token: Option<[u8; 32]>, input: &str) -> Vec<Value> {
        let out = Out::default();
        Bridge::new("opencode-7f3a".into(), c, token.map(Zeroizing::new))
            .run(
                Cursor::new(input.as_bytes().to_vec()),
                Box::new(out.clone()),
            )
            .unwrap();
        out.lines()
    }

    const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;

    #[test]
    fn version_negotiation() {
        assert_eq!(negotiate(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate(Some("2025-06-18")), "2025-06-18");
        assert_eq!(negotiate(Some("2025-03-26")), "2025-11-25");
        assert_eq!(negotiate(Some("1999-01-01")), "2025-11-25");
        assert_eq!(negotiate(None), "2025-11-25");
    }

    #[test]
    fn initialize_ping_and_list_work_without_the_app() {
        let input = format!(
            "{INIT}\n{}\n{}\n{}\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"x":1}}}"#,
        );
        let out = run_with(Down, None, &input);
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[0]["id"], 1);
        assert_eq!(out[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "myxterm");
        assert_eq!(out[1]["id"], "p");
        assert_eq!(out[1]["result"], json!({}));
        assert_eq!(out[2]["result"]["tools"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn protocol_faults_are_json_rpc_errors() {
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, // before initialize
            INIT,
            "not json",
            r#"[{"jsonrpc":"2.0","id":5,"method":"ping"}]"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"rm_rf"}}"#,
            r#"{"jsonrpc":"2.0","method":"unknown/notification"}"#,
            r#"{"jsonrpc":"2.0","id":8,"result":{}}"#,
        ]
        .join("\n");
        let out = run_with(Down, None, &input);
        let codes: Vec<_> = out.iter().map(|m| m["error"]["code"].clone()).collect();
        assert_eq!(
            codes,
            vec![
                json!(-32600),
                Value::Null,
                json!(-32700),
                json!(-32600),
                json!(-32600),
                json!(-32601),
                json!(-32602)
            ]
        );
        assert_eq!(out[5]["id"], 6);
    }

    #[test]
    fn tool_calls_without_the_app_are_tool_errors() {
        let input = format!(
            "{INIT}\n{}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_profiles","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1"}}}"#,
        );
        let out = run_with(Down, None, &input);
        assert_eq!(out[1]["result"]["isError"], true);
        let meta: Value =
            serde_json::from_str(out[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["error"], "app_not_running");
        let meta: Value =
            serde_json::from_str(out[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["error"], "invalid_arguments");
    }

    #[test]
    fn long_lines_are_refused_and_the_next_line_still_works() {
        let long = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"ping","x":"{}"}}"#,
            "a".repeat(LINE_MAX)
        );
        let input = format!(
            "{long}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#
        );
        let out = run_with(Down, None, &input);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["id"], 2);
    }

    /// An in-memory app: a pair of pipes and a thread that plays the app side.
    type Script = Arc<dyn Fn(mpsc::Receiver<Vec<u8>>, mpsc::Sender<Vec<u8>>) + Send + Sync>;

    struct Fake {
        script: Script,
    }

    struct ChanRead {
        rx: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
    }
    impl Read for ChanRead {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.buf.is_empty() {
                match self.rx.recv() {
                    Ok(b) => self.buf = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.buf.len());
            out[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
    }
    struct ChanWrite(Option<mpsc::Sender<Vec<u8>>>);
    impl Write for ChanWrite {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            match &self.0 {
                Some(tx) => tx
                    .send(b.to_vec())
                    .map(|()| b.len())
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe)),
                None => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Connector for Fake {
        fn open(&self) -> Result<Conn, ErrorCode> {
            let (to_app, app_rx) = mpsc::channel::<Vec<u8>>();
            let (app_tx, from_app) = mpsc::channel::<Vec<u8>>();
            let script = self.script.clone();
            std::thread::spawn(move || script(app_rx, app_tx));
            Ok(Conn {
                reader: Box::new(ChanRead {
                    rx: from_app,
                    buf: Vec::new(),
                }),
                writer: Box::new(ChanWrite(Some(to_app))),
                shutdown: Box::new(|| {}),
                ready: None,
            })
        }
    }

    fn app_read(r: &mut ChanRead) -> Option<ToApp> {
        wire::read_frame(r, wire::FRAME_MAX)
            .ok()
            .flatten()
            .map(|b| wire::parse(&b).unwrap())
    }

    fn app_send(tx: &mpsc::Sender<Vec<u8>>, m: &ToBridge) {
        let mut w = ChanWrite(Some(tx.clone()));
        wire::write_frame(&mut w, m).unwrap();
    }

    /// The app side of a handshake; `token` makes it prove itself (`wrong` proves with another key).
    fn app_handshake(
        r: &mut ChanRead,
        tx: &mpsc::Sender<Vec<u8>>,
        token: Option<[u8; 32]>,
    ) -> bool {
        let Some(ToApp::Hello {
            client_id, nonce_b, ..
        }) = app_read(r)
        else {
            return false;
        };
        let mut nb = [0u8; 32];
        hex::decode_to_slice(&nonce_b, &mut nb).unwrap();
        let ns = [9u8; 32];
        let proof = token.map(|k| {
            hex::encode(handshake::proof(
                &k,
                Role::Server,
                IPC_VERSION,
                &client_id,
                &nb,
                &ns,
            ))
        });
        app_send(
            tx,
            &ToBridge::Challenge {
                nonce_s: hex::encode(ns),
                proof,
            },
        );
        let Some(ToApp::Proof { proof }) = app_read(r) else {
            return false;
        };
        if let Some(k) = token {
            let p = hex::decode(proof.unwrap()).unwrap();
            assert!(handshake::verify(
                &k,
                Role::Bridge,
                IPC_VERSION,
                &client_id,
                &nb,
                &ns,
                &p
            ));
        }
        app_send(tx, &ToBridge::Welcome);
        true
    }

    #[test]
    fn calls_are_forwarded_and_answered_with_progress() {
        let fake = Fake {
            script: Arc::new(|rx, tx| {
                let mut r = ChanRead {
                    rx,
                    buf: Vec::new(),
                };
                assert!(app_handshake(&mut r, &tx, None));
                let Some(ToApp::Call {
                    call,
                    request,
                    progress,
                }) = app_read(&mut r)
                else {
                    panic!()
                };
                assert!(progress);
                assert!(matches!(request, ToolCall::RunCommand { .. }));
                app_send(
                    &tx,
                    &ToBridge::Progress {
                        call,
                        status: Status::PendingApproval,
                    },
                );
                let mut res = ToolResult::status(Status::PendingApproval);
                res.request_id = Some("r-1a".into());
                app_send(
                    &tx,
                    &ToBridge::Result {
                        call,
                        result: Box::new(res),
                    },
                );
                // Wait for the bridge to close.
                while app_read(&mut r).is_some() {}
            }),
        };
        let input = format!(
            "{INIT}\n{}\n",
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"uptime"},"_meta":{"progressToken":"t1"}}}"#,
        );
        let out = Out::default();
        let w = out.clone();
        // stdin stays open until the result arrived: feed the lines, then wait, then end stdin.
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(input.into_bytes()).unwrap();
        let reader = io::BufReader::new(ChanRead {
            rx: line_rx,
            buf: Vec::new(),
        });
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), fake, None).run(reader, Box::new(w))
        });
        for _ in 0..200 {
            if out.lines().len() >= 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(line_tx);
        t.join().unwrap().unwrap();
        let lines = out.lines();
        assert_eq!(lines[1]["method"], "notifications/progress");
        assert_eq!(lines[1]["params"]["progressToken"], "t1");
        assert_eq!(lines[2]["id"], 9);
        assert_eq!(lines[2]["result"]["isError"], false);
    }

    #[test]
    fn a_lost_app_answers_pending_calls_with_outcome_unknown() {
        let fake = Fake {
            script: Arc::new(|rx, tx| {
                let mut r = ChanRead {
                    rx,
                    buf: Vec::new(),
                };
                assert!(app_handshake(&mut r, &tx, None));
                let _ = app_read(&mut r);
                // The app dies without answering.
            }),
        };
        let input = format!(
            "{INIT}\n{}\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"reboot"}}}"#,
        );
        let out = Out::default();
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(input.into_bytes()).unwrap();
        let reader = io::BufReader::new(ChanRead {
            rx: line_rx,
            buf: Vec::new(),
        });
        let w = out.clone();
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), fake, None).run(reader, Box::new(w))
        });
        for _ in 0..200 {
            if out.lines().len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(line_tx);
        t.join().unwrap().unwrap();
        let lines = out.lines();
        let meta: Value =
            serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(meta["status"], "outcome_unknown");
    }

    /// The Windows pipe writer's rule (crates/agent-pipe `contract`): a write the OS fails after counting every byte is
    /// reported written and the connection is ended. The app did get the call, so the answer must be `ran: unknown`,
    /// never `ran: no`. That OS failure can't be provoked on a real pipe, so the writer here is a double that applies
    /// the same `judge` verdict; the pipe writer's own branch is covered by reading only.
    #[test]
    fn a_write_failed_after_every_byte_went_in_is_ran_unknown() {
        use myxterm_agent_pipe::contract::{WriteVerdict, judge};
        struct Late {
            got_call: Arc<AtomicBool>,
        }
        struct LateWrite {
            inner: ChanWrite,
            armed: Arc<AtomicBool>,
            shut: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
        }
        impl Write for LateWrite {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                let n = self.inner.write(b)?;
                if !self.armed.load(Ordering::SeqCst) {
                    return Ok(n);
                }
                // The OS counted every byte but reported an error.
                match judge(b.len(), n, false) {
                    WriteVerdict::DeliveredThenFailed => {
                        // End the connection: the reader sees its end.
                        lock(&self.shut).take();
                        Ok(b.len())
                    }
                    WriteVerdict::Wrote(n) => Ok(n),
                    WriteVerdict::NotDelivered => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl Connector for Late {
            fn open(&self) -> Result<Conn, ErrorCode> {
                let (to_app, app_rx) = mpsc::channel::<Vec<u8>>();
                let (app_tx, from_app) = mpsc::channel::<Vec<u8>>();
                let got = self.got_call.clone();
                // The bridge's reader is fed through this relay; taking its sender ends the reader.
                let (relay_tx, relay_rx) = mpsc::channel::<Vec<u8>>();
                let shut = Arc::new(Mutex::new(Some(relay_tx)));
                let relay = shut.clone();
                std::thread::spawn(move || {
                    for b in from_app {
                        match lock(&relay).as_ref() {
                            Some(tx) => drop(tx.send(b)),
                            None => break,
                        }
                    }
                });
                std::thread::spawn(move || {
                    let mut r = ChanRead {
                        rx: app_rx,
                        buf: Vec::new(),
                    };
                    assert!(app_handshake(&mut r, &app_tx, None));
                    if let Some(ToApp::Call { .. }) = app_read(&mut r) {
                        got.store(true, Ordering::SeqCst);
                    }
                    // The app keeps the connection open and never answers.
                    while app_read(&mut r).is_some() {}
                    drop(app_tx);
                });
                let armed = Arc::new(AtomicBool::new(false));
                let a = armed.clone();
                let s2 = shut.clone();
                Ok(Conn {
                    reader: Box::new(ChanRead {
                        rx: relay_rx,
                        buf: Vec::new(),
                    }),
                    writer: Box::new(LateWrite {
                        inner: ChanWrite(Some(to_app)),
                        armed,
                        shut,
                    }),
                    shutdown: Box::new(move || drop(lock(&s2).take())),
                    ready: Some(Box::new(move || a.store(true, Ordering::SeqCst))),
                })
            }
        }
        let got_call = Arc::new(AtomicBool::new(false));
        let late = Late {
            got_call: got_call.clone(),
        };
        let input = format!(
            "{INIT}\n{}\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"reboot","wait_s":30}}}"#,
        );
        let out = Out::default();
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(input.into_bytes()).unwrap();
        let reader = io::BufReader::new(ChanRead {
            rx: line_rx,
            buf: Vec::new(),
        });
        let w = out.clone();
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), late, None).run(reader, Box::new(w))
        });
        for _ in 0..200 {
            if out.lines().len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(line_tx);
        t.join().unwrap().unwrap();
        assert!(
            got_call.load(Ordering::SeqCst),
            "the app read the call whole"
        );
        let lines = out.lines();
        let meta: Value =
            serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(meta["status"], "outcome_unknown", "{meta}");
        assert_eq!(meta["ran"], "unknown", "{meta}");
    }

    /// Runs `line` against an app that reads the call and dies without answering; returns the answer's metadata.
    fn lost_answer(line: &str) -> Value {
        let fake = Fake {
            script: Arc::new(|rx, tx| {
                let mut r = ChanRead {
                    rx,
                    buf: Vec::new(),
                };
                assert!(app_handshake(&mut r, &tx, None));
                let _ = app_read(&mut r);
            }),
        };
        let out = Out::default();
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx
            .send(format!("{INIT}\n{line}\n").into_bytes())
            .unwrap();
        let reader = io::BufReader::new(ChanRead {
            rx: line_rx,
            buf: Vec::new(),
        });
        let w = out.clone();
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), fake, None).run(reader, Box::new(w))
        });
        for _ in 0..200 {
            if out.lines().len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(line_tx);
        t.join().unwrap().unwrap();
        let lines = out.lines();
        serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Review 3b-3 M1: a lost app is answered per kind of call: a follow-up may concern a command that ran; a list
    /// says nothing about any command.
    #[test]
    fn a_lost_app_is_answered_per_kind_of_call() {
        let m = lost_answer(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"reboot"}}}"#,
        );
        assert_eq!(
            (m["status"].as_str(), m["ran"].as_str()),
            (Some("outcome_unknown"), Some("unknown"))
        );
        let m = lost_answer(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"command_status","arguments":{"request_id":"r-1a"}}}"#,
        );
        assert_eq!(
            (m["error"].as_str(), m["ran"].as_str()),
            (Some("app_not_running"), Some("unknown"))
        );
        let m = lost_answer(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"cancel_command","arguments":{"request_id":"r-1a"}}}"#,
        );
        assert_eq!(
            (m["error"].as_str(), m["ran"].as_str()),
            (Some("app_not_running"), Some("unknown"))
        );
        let m = lost_answer(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_profiles","arguments":{}}}"#,
        );
        assert_eq!(m["error"], "app_not_running");
        assert!(m.get("ran").is_none(), "{m}");
    }

    /// The first connection's writer takes `k` bytes of the first frame after the handshake, then times out.
    struct Cut {
        k: usize,
        opens: Arc<AtomicU64>,
        shut: Arc<AtomicBool>,
        writes_after_error: Arc<AtomicU64>,
        answered: Arc<AtomicBool>,
    }
    struct CutWrite {
        inner: ChanWrite,
        armed: Arc<AtomicBool>,
        budget: usize,
        failed: bool,
        writes_after_error: Arc<AtomicU64>,
    }
    impl Write for CutWrite {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if !self.armed.load(Ordering::SeqCst) {
                return self.inner.write(b);
            }
            if self.failed {
                self.writes_after_error.fetch_add(1, Ordering::SeqCst);
            }
            if self.budget == 0 {
                self.failed = true;
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            let n = b.len().min(self.budget);
            self.budget -= n;
            self.inner.write(&b[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Connector for Cut {
        fn open(&self) -> Result<Conn, ErrorCode> {
            let first = self.opens.fetch_add(1, Ordering::SeqCst) == 0;
            let (to_app, app_rx) = mpsc::channel::<Vec<u8>>();
            let (app_tx, from_app) = mpsc::channel::<Vec<u8>>();
            let answered = self.answered.clone();
            std::thread::spawn(move || {
                let mut r = ChanRead {
                    rx: app_rx,
                    buf: Vec::new(),
                };
                assert!(app_handshake(&mut r, &app_tx, None));
                if first {
                    // A cut frame never parses as a call.
                    assert!(app_read_raw(&mut r).is_none());
                    return;
                }
                let Some(ToApp::Call { call, .. }) = app_read(&mut r) else {
                    return;
                };
                let mut res = ToolResult::status(Status::PendingApproval);
                res.request_id = Some("r-2b".into());
                app_send(
                    &app_tx,
                    &ToBridge::Result {
                        call,
                        result: Box::new(res),
                    },
                );
                answered.store(true, Ordering::SeqCst);
                while app_read(&mut r).is_some() {}
            });
            let armed = Arc::new(AtomicBool::new(false));
            let a = armed.clone();
            let shut = self.shut.clone();
            Ok(Conn {
                reader: Box::new(ChanRead {
                    rx: from_app,
                    buf: Vec::new(),
                }),
                writer: Box::new(CutWrite {
                    inner: ChanWrite(Some(to_app)),
                    armed,
                    budget: if first { self.k } else { usize::MAX },
                    failed: false,
                    writes_after_error: self.writes_after_error.clone(),
                }),
                shutdown: Box::new(move || shut.store(true, Ordering::SeqCst)),
                ready: Some(Box::new(move || a.store(true, Ordering::SeqCst))),
            })
        }
    }

    /// A frame that may be cut: `None` when the stream ends first or the bytes are not a whole message.
    fn app_read_raw(r: &mut ChanRead) -> Option<ToApp> {
        wire::read_frame(r, wire::FRAME_MAX)
            .ok()
            .flatten()
            .and_then(|b| wire::parse(&b).ok())
    }

    /// Review 3b-3 recheck R1: the cut connection's reader ends only after the next call went out on a new
    /// connection; that call must still get the app's answer, not the old connection's "outcome unknown".
    #[test]
    fn the_old_connection_ending_late_never_answers_a_call_on_the_new_one() {
        struct Race {
            opens: Arc<AtomicU64>,
            second_sent: Arc<(Mutex<bool>, std::sync::Condvar)>,
            first_ended: Arc<(Mutex<bool>, std::sync::Condvar)>,
        }
        fn set(f: &(Mutex<bool>, std::sync::Condvar)) {
            *lock(&f.0) = true;
            f.1.notify_all();
        }
        fn wait(f: &(Mutex<bool>, std::sync::Condvar)) {
            let mut g = lock(&f.0);
            while !*g {
                g = f.1.wait(g).unwrap();
            }
        }
        impl Connector for Race {
            fn open(&self) -> Result<Conn, ErrorCode> {
                let first = self.opens.fetch_add(1, Ordering::SeqCst) == 0;
                let (to_app, app_rx) = mpsc::channel::<Vec<u8>>();
                let (app_tx, from_app) = mpsc::channel::<Vec<u8>>();
                let (sent, ended) = (self.second_sent.clone(), self.first_ended.clone());
                std::thread::spawn(move || {
                    let mut r = ChanRead {
                        rx: app_rx,
                        buf: Vec::new(),
                    };
                    assert!(app_handshake(&mut r, &app_tx, None));
                    if first {
                        // Keep this connection's reader alive until the next call is on the new connection.
                        wait(&sent);
                        drop(app_tx);
                        std::thread::sleep(Duration::from_millis(100));
                        set(&ended);
                        return;
                    }
                    let Some(ToApp::Call { call, .. }) = app_read(&mut r) else {
                        return;
                    };
                    set(&sent);
                    wait(&ended);
                    let mut res = ToolResult::status(Status::PendingApproval);
                    res.request_id = Some("r-2b".into());
                    app_send(
                        &app_tx,
                        &ToBridge::Result {
                            call,
                            result: Box::new(res),
                        },
                    );
                    while app_read(&mut r).is_some() {}
                });
                let armed = Arc::new(AtomicBool::new(false));
                let a = armed.clone();
                Ok(Conn {
                    reader: Box::new(ChanRead {
                        rx: from_app,
                        buf: Vec::new(),
                    }),
                    writer: Box::new(CutWrite {
                        inner: ChanWrite(Some(to_app)),
                        armed,
                        budget: if first { 3 } else { usize::MAX },
                        failed: false,
                        writes_after_error: Arc::default(),
                    }),
                    shutdown: Box::new(|| {}),
                    ready: Some(Box::new(move || a.store(true, Ordering::SeqCst))),
                })
            }
        }
        let race = Race {
            opens: Arc::default(),
            second_sent: Arc::default(),
            first_ended: Arc::default(),
        };
        let out = Out::default();
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        let run = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"uptime","wait_s":0}}}"#;
        let second = run.replace(r#""id":7"#, r#""id":8"#);
        line_tx
            .send(format!("{INIT}\n{run}\n{second}\n").into_bytes())
            .unwrap();
        let reader = io::BufReader::new(ChanRead {
            rx: line_rx,
            buf: Vec::new(),
        });
        let w = out.clone();
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), race, None).run(reader, Box::new(w))
        });
        for _ in 0..300 {
            if out.lines().len() >= 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(line_tx);
        t.join().unwrap().unwrap();
        let answers: Vec<Value> = out
            .lines()
            .iter()
            .filter(|l| l["id"] == 8)
            .map(|l| {
                serde_json::from_str(l["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
            })
            .collect();
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers[0]["status"], "pending_approval", "{answers:?}");
    }

    /// Review 3b-3 M3: a write that fails part-way (inside the length prefix or inside the body) ends that
    /// connection: the call is answered once as not sent, nothing more is written to it, and the next call opens a
    /// new connection.
    #[test]
    fn a_cut_write_ends_the_connection_and_the_next_call_reconnects() {
        for k in [2usize, 4, 30] {
            let cut = Cut {
                k,
                opens: Arc::default(),
                shut: Arc::default(),
                writes_after_error: Arc::default(),
                answered: Arc::default(),
            };
            let (opens, shut, after, answered) = (
                cut.opens.clone(),
                cut.shut.clone(),
                cut.writes_after_error.clone(),
                cut.answered.clone(),
            );
            let out = Out::default();
            let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
            let run = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"uptime","wait_s":0}}}"#;
            let second = run.replace(r#""id":7"#, r#""id":8"#);
            line_tx
                .send(format!("{INIT}\n{run}\n{second}\n").into_bytes())
                .unwrap();
            let reader = io::BufReader::new(ChanRead {
                rx: line_rx,
                buf: Vec::new(),
            });
            let w = out.clone();
            let t = std::thread::spawn(move || {
                Bridge::new("opencode-7f3a".into(), cut, None).run(reader, Box::new(w))
            });
            for _ in 0..300 {
                if out.lines().len() >= 3 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            drop(line_tx);
            t.join().unwrap().unwrap();
            let lines = out.lines();
            let of = |id: i64| -> Vec<Value> {
                lines
                    .iter()
                    .filter(|l| l["id"] == id)
                    .map(|l| {
                        serde_json::from_str(l["result"]["content"][0]["text"].as_str().unwrap())
                            .unwrap()
                    })
                    .collect()
            };
            let first = of(7);
            assert_eq!(first.len(), 1, "k={k}: answered once");
            assert_eq!(first[0]["error"], "app_not_running", "k={k}");
            assert_eq!(first[0]["ran"], "no", "k={k}");
            assert!(
                shut.load(Ordering::SeqCst),
                "k={k}: the cut connection is shut"
            );
            assert_eq!(
                after.load(Ordering::SeqCst),
                0,
                "k={k}: nothing more written to it"
            );
            assert_eq!(
                opens.load(Ordering::SeqCst),
                2,
                "k={k}: the next call reconnects"
            );
            assert!(answered.load(Ordering::SeqCst), "k={k}");
            let second = of(8);
            assert_eq!(second.len(), 1, "k={k}");
            assert_eq!(second[0]["status"], "pending_approval", "k={k}");
        }
    }

    #[test]
    fn a_squatting_endpoint_without_the_token_gets_nothing() {
        let saw_call = Arc::new(AtomicBool::new(false));
        let flag = saw_call.clone();
        let fake = Fake {
            script: Arc::new(move |rx, tx| {
                let mut r = ChanRead {
                    rx,
                    buf: Vec::new(),
                };
                // Proves with the wrong key.
                let Some(ToApp::Hello {
                    client_id, nonce_b, ..
                }) = app_read(&mut r)
                else {
                    return;
                };
                let mut nb = [0u8; 32];
                hex::decode_to_slice(&nonce_b, &mut nb).unwrap();
                let ns = [3u8; 32];
                let p =
                    handshake::proof(&[1u8; 32], Role::Server, IPC_VERSION, &client_id, &nb, &ns);
                app_send(
                    &tx,
                    &ToBridge::Challenge {
                        nonce_s: hex::encode(ns),
                        proof: Some(hex::encode(p)),
                    },
                );
                if app_read(&mut r).is_some() {
                    flag.store(true, Ordering::SeqCst);
                }
            }),
        };
        let input = format!(
            "{INIT}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_profiles"}}"#
        );
        let out = run_with(fake, Some([2u8; 32]), &input);
        let meta: Value =
            serde_json::from_str(out[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["error"], "app_not_running");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !saw_call.load(Ordering::SeqCst),
            "nothing is sent after a bad server proof"
        );
    }

    #[test]
    fn a_refusal_in_the_handshake_is_typed() {
        let fake = Fake {
            script: Arc::new(|rx, tx| {
                let mut r = ChanRead {
                    rx,
                    buf: Vec::new(),
                };
                let _ = app_read(&mut r);
                app_send(
                    &tx,
                    &ToBridge::Refused {
                        code: ErrorCode::AppRestartNeeded,
                    },
                );
            }),
        };
        let input = format!(
            "{INIT}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_profiles"}}"#
        );
        let out = run_with(fake, None, &input);
        let meta: Value =
            serde_json::from_str(out[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["error"], "app_restart_needed");
    }
}

/// Addendum 7.2 (review M6): no call reaches the app from a malformed, partial or ambiguous line, and what does reach
/// it is byte-equal to what a strict parser reads.
#[cfg(test)]
mod strict_input_tests {
    use super::tests_support::*;
    use super::*;

    const RUN: &str = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_command","arguments":{"profile_id":"p1","command":"uptime","wait_s":0}}}"#;

    fn calls_for(lines: &str) -> (Vec<ToolCall>, Vec<Value>) {
        let rec = Recorder::default();
        let out = run_lines(&rec, &format!("{INIT}\n{lines}"));
        (rec.calls(), out)
    }

    #[test]
    fn a_valid_call_goes_through_once() {
        let (calls, _) = calls_for(&format!("{RUN}\n"));
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn no_proper_prefix_makes_a_call_with_or_without_a_newline() {
        for cut in 1..RUN.len() {
            let prefix = &RUN[..cut];
            for tail in ["", "\n"] {
                let (calls, _) = calls_for(&format!("{prefix}{tail}"));
                assert!(calls.is_empty(), "prefix {cut}{tail:?}");
            }
        }
        // The whole line without its newline at the end of input is dropped too.
        assert!(calls_for(RUN).0.is_empty());
    }

    #[test]
    fn a_line_arriving_one_byte_at_a_time_is_one_call() {
        let rec = Recorder::default();
        let input = format!("{INIT}\n{}\n", RUN.replace("uptime", "echo \\u00e9t\u{e9}"));
        let out = Out::default();
        Bridge::new("opencode-7f3a".into(), rec.clone(), None)
            .run(
                std::io::BufReader::with_capacity(1, OneByte(input.into_bytes(), 0)),
                Box::new(out.clone()),
            )
            .unwrap();
        let calls = rec.calls();
        assert_eq!(calls.len(), 1);
        let ToolCall::RunCommand { command, .. } = &calls[0] else {
            panic!()
        };
        assert_eq!(command, "echo \u{e9}t\u{e9}");
    }

    #[test]
    fn several_messages_batches_and_bare_values_make_no_call() {
        for line in [
            format!("{RUN} {RUN}"),
            format!("[{RUN}]"),
            format!("[{RUN},{RUN}]"),
            "\"tools/call\"".to_string(),
            "42".to_string(),
            "null".to_string(),
        ] {
            let (calls, out) = calls_for(&format!("{line}\n"));
            assert!(calls.is_empty(), "{line}");
            assert!(
                out.iter().any(|m| m.get("error").is_some()),
                "{line}: {out:?}"
            );
        }
    }

    #[test]
    fn a_call_without_an_id_is_ignored() {
        let line = RUN.replace(r#""id":7,"#, "");
        let (calls, out) = calls_for(&format!("{line}\n"));
        assert!(calls.is_empty());
        assert_eq!(out.len(), 1, "only the initialize answer: {out:?}");
    }

    #[test]
    fn ids_must_be_short_strings_or_exact_integers() {
        let long = format!("\"{}\"", "x".repeat(200 * 1024));
        for id in [
            "null",
            "true",
            "{}",
            "[]",
            "1.5",
            "1e400",
            "18446744073709551616",
            long.as_str(),
        ] {
            let line = RUN.replace(r#""id":7"#, &format!(r#""id":{id}"#));
            let (calls, _) = calls_for(&format!("{line}\n"));
            assert!(calls.is_empty(), "id {}", &id[..id.len().min(20)]);
        }
        for id in [r#""a-1""#, "-3", "18446744073709551615"] {
            let line = RUN.replace(r#""id":7"#, &format!(r#""id":{id}"#));
            assert_eq!(calls_for(&format!("{line}\n")).0.len(), 1, "id {id}");
        }
    }

    #[test]
    fn an_id_still_in_flight_is_refused() {
        let rec = Recorder {
            answer: false,
            ..Recorder::default()
        };
        let out = run_lines(
            &rec,
            &format!("{INIT}\n{RUN}\n{}\n", RUN.replace("uptime", "id")),
        );
        assert_eq!(
            rec.calls().len(),
            1,
            "the second call with the same id never left"
        );
        assert!(out.iter().any(|m| m["error"]["code"] == -32600), "{out:?}");
    }

    #[test]
    fn repeated_keys_anywhere_refuse_the_line() {
        for (key, value) in [
            ("command", r#""rm -rf /tmp/x""#),
            ("profile_id", r#""p2""#),
            ("wait_s", "1"),
        ] {
            let line = RUN.replace(
                r#""wait_s":0}"#,
                &format!(r#""wait_s":0,"{key}":{value}}}"#),
            );
            assert!(calls_for(&format!("{line}\n")).0.is_empty(), "{key}");
        }
        for (find, extra) in [
            (r#""arguments":{"#, r#""arguments":{},"#),
            (r#""params":{"#, r#""params":{},"#),
            (
                r#""name":"run_command""#,
                r#""name":"list_profiles","name":"run_command""#,
            ),
            (r#""id":7"#, r#""id":8,"id":7"#),
            (
                r#""method":"tools/call""#,
                r#""method":"ping","method":"tools/call""#,
            ),
        ] {
            let line = RUN.replacen(find, extra, 1);
            assert_ne!(line, RUN);
            assert!(calls_for(&format!("{line}\n")).0.is_empty(), "{extra}");
        }
    }

    #[test]
    fn arguments_and_numbers_of_the_wrong_shape_make_no_call() {
        let args = r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":0}"#;
        for bad in [
            r#""arguments":"{\"profile_id\":\"p1\",\"command\":\"uptime\"}""#,
            r#""arguments":["p1","uptime"]"#,
            r#""arguments":null"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":-1}"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":1.0}"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":"5"}"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":4294967296}"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","wait_s":1e3}"#,
            r#""arguments":{"profile_id":"p1","command":"uptime","sudo":true}"#,
        ] {
            let line = RUN.replace(args, bad);
            assert_ne!(line, RUN);
            assert!(calls_for(&format!("{line}\n")).0.is_empty(), "{bad}");
        }
    }

    /// Review S2: an app that takes a call and never answers still gives the agent a typed answer, after wait_s and
    /// the grace; for run_command it says the outcome is unknown (never a made-up pending state).
    #[test]
    fn a_silent_app_never_leaves_the_agent_waiting() {
        let rec = Recorder {
            answer: false,
            ..Recorder::default()
        };
        let out = Out::default();
        let input = format!("{INIT}\n{RUN}\n");
        let bridge = Bridge::new("opencode-7f3a".into(), rec.clone(), None);
        let o = out.clone();
        let t = std::thread::spawn(move || {
            // Keep stdin open past the grace, as a real client does.
            let r = std::io::Read::chain(
                Cursor::new(input.into_bytes()),
                Slow(Duration::from_millis(900)),
            );
            bridge.run(std::io::BufReader::new(r), Box::new(o)).unwrap();
        });
        t.join().unwrap();
        let lines = out.lines();
        let answer = lines
            .iter()
            .find(|m| m["id"] == 7)
            .expect("an answer for the call");
        let meta: Value =
            serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["status"], "outcome_unknown", "{meta}");
        assert_eq!(meta["ran"], "unknown");
        assert!(meta.get("request_id").is_none());
    }

    /// A reader that blocks for a while and then ends.
    struct Slow(Duration);
    impl Read for Slow {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(self.0);
            Ok(0)
        }
    }

    #[test]
    fn deep_nesting_huge_lines_and_bad_bytes_make_no_call_and_the_next_line_still_works() {
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"run_command","arguments":{}{}}}}}"#,
            "[".repeat(200),
            "]".repeat(200)
        );
        assert!(calls_for(&format!("{deep}\n")).0.is_empty());
        let huge = "x".repeat(10 * 1024 * 1024);
        assert_eq!(
            calls_for(&format!("{huge}\n{RUN}\n")).0.len(),
            1,
            "after a 10 MiB line"
        );
        let rec = Recorder::default();
        let mut input = format!("{INIT}\n").into_bytes();
        input.extend_from_slice(b"\xff\xfe{}\n");
        input.extend_from_slice("\u{feff}".as_bytes());
        input.extend_from_slice(RUN.as_bytes());
        input.extend_from_slice(b"\n");
        let out = Out::default();
        Bridge::new("opencode-7f3a".into(), rec.clone(), None)
            .run(Cursor::new(input), Box::new(out.clone()))
            .unwrap();
        assert!(
            rec.calls().is_empty(),
            "not UTF-8, and a BOM before the object"
        );
        // CRLF line ends are fine.
        assert_eq!(calls_for(&format!("{RUN}\r\n")).0.len(), 1);
    }

    #[test]
    fn the_command_reaches_the_app_byte_for_byte() {
        let cmd = r#"  printf 'a\tb'\r\nline two\n\u00a0end  "#;
        let line = RUN.replace(r#""uptime""#, &format!("\"{cmd}\""));
        let calls = calls_for(&format!("{line}\n")).0;
        let ToolCall::RunCommand { command, .. } = &calls[0] else {
            panic!()
        };
        let expected: Value = serde_json::from_str(&format!("\"{cmd}\"")).unwrap();
        assert_eq!(command, expected.as_str().unwrap());
    }

    /// The invariant over random damage to a valid line: either no call, or its command is exactly what a strict
    /// parser reads from the same bytes.
    #[test]
    fn random_damage_never_changes_what_runs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let base = RUN.replace("uptime", "ls -la /tmp");
        for _ in 0..600 {
            let mut b = base.clone().into_bytes();
            for _ in 0..(next() % 3 + 1) {
                let i = (next() as usize) % b.len();
                match next() % 3 {
                    0 => b[i] = b"{}[],:\"\\ a0"[(next() % 11) as usize],
                    1 => {
                        b.remove(i);
                    }
                    _ => b.insert(i, b",\"}"[(next() % 3) as usize]),
                }
            }
            let Ok(text) = String::from_utf8(b) else {
                continue;
            };
            let calls = calls_for(&format!("{text}\n")).0;
            if let Some(ToolCall::RunCommand { command, .. }) = calls.first() {
                let v = wire::strict_value(text.trim().as_bytes())
                    .expect("a call came from a valid line");
                assert_eq!(
                    command,
                    v["params"]["arguments"]["command"].as_str().unwrap(),
                    "{text}"
                );
            }
        }
    }
}

/// Shared by the bridge's test modules: an in-memory app that records every call.
#[cfg(test)]
mod tests_support {
    use super::*;
    pub use std::io::Cursor;
    use std::sync::mpsc;
    use std::time::Duration;

    pub const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;

    #[derive(Clone, Default)]
    pub struct Out(pub Arc<Mutex<Vec<u8>>>);
    impl Write for Out {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            lock(&self.0).extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Out {
        pub fn lines(&self) -> Vec<Value> {
            String::from_utf8(lock(&self.0).clone())
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }
    }

    /// A reader that hands out one byte per call.
    pub struct OneByte(pub Vec<u8>, pub usize);
    impl Read for OneByte {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.1 >= self.0.len() || out.is_empty() {
                return Ok(0);
            }
            out[0] = self.0[self.1];
            self.1 += 1;
            Ok(1)
        }
    }

    /// The app: completes the handshake (no token), records every call, and answers it with `ok` unless told not to.
    #[derive(Clone)]
    pub struct Recorder {
        pub seen: Arc<Mutex<Vec<ToolCall>>>,
        pub answer: bool,
    }
    impl Default for Recorder {
        fn default() -> Recorder {
            Recorder {
                seen: Arc::default(),
                answer: true,
            }
        }
    }
    impl Recorder {
        pub fn calls(&self) -> Vec<ToolCall> {
            // The app thread may still be writing down the last call.
            std::thread::sleep(Duration::from_millis(5));
            lock(&self.seen).clone()
        }
    }

    struct Pipe(mpsc::Receiver<Vec<u8>>, Vec<u8>);
    impl Read for Pipe {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(b) => self.1 = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.1.len());
            out[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }
    struct Send(mpsc::Sender<Vec<u8>>);
    impl Write for Send {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0
                .send(b.to_vec())
                .map(|()| b.len())
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Connector for Recorder {
        fn open(&self) -> Result<Conn, ErrorCode> {
            let (to_app, app_rx) = mpsc::channel::<Vec<u8>>();
            let (app_tx, from_app) = mpsc::channel::<Vec<u8>>();
            let seen = self.seen.clone();
            let answer = self.answer;
            std::thread::spawn(move || {
                let mut r = Pipe(app_rx, Vec::new());
                let mut w = Send(app_tx);
                let read = |r: &mut Pipe| {
                    wire::read_frame(r, wire::FRAME_MAX)
                        .ok()
                        .flatten()
                        .and_then(|b| wire::parse::<ToApp>(&b).ok())
                };
                let Some(ToApp::Hello { .. }) = read(&mut r) else {
                    return;
                };
                let _ = wire::write_frame(
                    &mut w,
                    &ToBridge::Challenge {
                        nonce_s: hex::encode([9u8; 32]),
                        proof: None,
                    },
                );
                let Some(ToApp::Proof { .. }) = read(&mut r) else {
                    return;
                };
                let _ = wire::write_frame(&mut w, &ToBridge::Welcome);
                while let Some(m) = read(&mut r) {
                    if let ToApp::Call { call, request, .. } = m {
                        lock(&seen).push(request);
                        if answer {
                            let _ = wire::write_frame(
                                &mut w,
                                &ToBridge::Result {
                                    call,
                                    result: Box::new(ToolResult::status(Status::Ok)),
                                },
                            );
                        }
                    }
                }
            });
            Ok(Conn {
                reader: Box::new(Pipe(from_app, Vec::new())),
                writer: Box::new(Send(to_app)),
                shutdown: Box::new(|| {}),
                ready: None,
            })
        }
    }

    /// Runs the bridge over `input` with `app`, and returns what it wrote to stdout.
    pub fn run_lines(app: &Recorder, input: &str) -> Vec<Value> {
        let out = Out::default();
        Bridge::new("opencode-7f3a".into(), app.clone(), None)
            .run(
                Cursor::new(input.as_bytes().to_vec()),
                Box::new(out.clone()),
            )
            .unwrap();
        out.lines()
    }
}
