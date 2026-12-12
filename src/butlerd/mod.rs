//! A butlerd client: spawns `butler daemon` and speaks newline-delimited
//! JSON-RPC 2.0 to it over TCP.
//!
//! See https://itch.io/docs/butler/launcher-integration.html and the full
//! protocol reference at https://itchio.github.io/butler/butlerd/. The
//! message types in [`types`] are generated from butler's sources by
//! `make sync-butler`.

pub mod types;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A message the client sends and the daemon answers.
pub trait Request: Serialize {
    const METHOD: &'static str;
    type Result: DeserializeOwned;
}

/// A message the daemon sends on its own, with no reply expected. The
/// generated impls name each method; decoding goes by the name on the
/// wire, so the constant is for callers that want it.
pub trait Notification: DeserializeOwned {
    #[allow(dead_code)]
    const METHOD: &'static str;
}

/// A [`Request`] the daemon makes of the client in the middle of one of the
/// client's own calls; the client answers with the request's `Result`.
pub trait ServerRequest: Request {}

/// A running `butler daemon` process. Killed when dropped; `--destiny-pid`
/// also reaps it if this process dies first.
pub struct Daemon {
    child: Mutex<Child>,
    pub address: String,
    pub secret: String,
}

/// butlerd's code for a request that failed for want of a network.
const CODE_NETWORK_DISCONNECTED: i64 = 9000;

/// Whether a call failed because butler could not reach itch.io.
pub fn is_offline(error: &anyhow::Error) -> bool {
    rpc_code(error) == Some(CODE_NETWORK_DISCONNECTED)
}

/// butlerd's error code behind a failed call, if that is what failed.
pub fn rpc_code(error: &anyhow::Error) -> Option<i64> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<RpcError>())
        .map(|rpc| rpc.code)
}

#[derive(Deserialize)]
struct ListenNotification {
    #[serde(rename = "type")]
    kind: String,
    secret: Option<String>,
    tcp: Option<ListenTcp>,
}

#[derive(Deserialize)]
struct ListenTcp {
    address: String,
}

impl Daemon {
    pub fn spawn(butler: &Path, dbpath: &Path, api_url: &str, low_power: bool) -> Result<Self> {
        if let Some(parent) = dbpath.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let mut command = Command::new(butler);
        command
            .arg("daemon")
            .arg("--json")
            .arg("--transport")
            .arg("tcp")
            .arg("--keep-alive")
            .arg("--dbpath")
            .arg(dbpath)
            .arg("--destiny-pid")
            .arg(std::process::id().to_string())
            .arg("--address")
            .arg(api_url)
            .arg("--user-agent")
            .arg(concat!("zitch/", env!("ZITCH_VERSION")));
        if low_power {
            command.arg("--low-power");
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("spawning {}", butler.display()))?;
        let stdout = child.stdout.take().expect("piped stdout");
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let Some(line) = lines.next() else {
                let _ = child.kill();
                bail!("butler daemon exited before announcing its address");
            };
            let line = line.context("reading butler daemon stdout")?;
            let Ok(note) = serde_json::from_str::<ListenNotification>(&line) else {
                log::debug!("butler: {line}");
                continue;
            };
            if note.kind != "butlerd/listen-notification" {
                continue;
            }
            let (Some(secret), Some(tcp)) = (note.secret, note.tcp) else {
                let _ = child.kill();
                bail!("listen-notification without a tcp address and secret");
            };
            // Nothing else useful arrives on stdout; let a thread drain it so
            // the daemon never blocks on a full pipe.
            std::thread::Builder::new()
                .name("butler-stdout".into())
                .spawn(move || {
                    for line in lines.map_while(Result::ok) {
                        log::debug!("butler: {line}");
                    }
                })
                .expect("spawning stdout drain");
            return Ok(Self {
                child: Mutex::new(child),
                address: tcp.address,
                secret,
            });
        }
    }
}

impl Daemon {
    /// Whether the process is still running.
    pub fn alive(&self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        matches!(child.try_wait(), Ok(None))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// An error returned by butlerd for a request.
#[derive(Debug, Clone, Deserialize)]
struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // itch.io API failures carry the user-facing messages in
        // data.apiError.messages.
        let api_messages = self
            .data
            .as_ref()
            .and_then(|data| data.get("apiError"))
            .and_then(|error| error.get("messages"))
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|joined| !joined.is_empty());
        match api_messages {
            Some(messages) => write!(f, "{messages}"),
            None => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for RpcError {}

/// A message from the daemon that is not a reply to one of our requests.
#[derive(Debug, Clone)]
pub enum Incoming {
    /// Progress and status, with no reply expected.
    Notification { method: String, params: Value },
    /// The daemon needs an answer before it can continue the call it is in.
    /// Answer with [`Client::reply`] or [`Client::reply_error`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

/// What the reader thread has taken off the socket and nobody has
/// collected yet. Callers sleep on `arrived` rather than poll.
#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    arrived: Condvar,
}

#[derive(Default)]
struct InboxState {
    /// Requests sent whose reply has not been collected; a reply sits in
    /// its slot until its caller wakes.
    replies: HashMap<u64, Option<Result<Value, RpcError>>>,
    incoming: VecDeque<Incoming>,
    closed: bool,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// One authenticated JSON-RPC connection to the daemon.
pub struct Client {
    writer: Mutex<TcpStream>,
    inbox: Arc<Inbox>,
    next_id: AtomicU64,
}

/// Ends a connection from another thread. butlerd cancels the call in
/// flight when its connection closes; for `Launch` that kills the game.
pub struct Cancel(TcpStream);

impl Cancel {
    pub fn cancel(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

impl Client {
    pub fn is_closed(&self) -> bool {
        self.inbox.lock().closed
    }

    pub fn cancel_handle(&self) -> std::io::Result<Cancel> {
        let stream = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        stream.try_clone().map(Cancel)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // The reader thread holds a clone of this socket and would otherwise
        // block on it until the daemon exits.
        if let Ok(stream) = self.writer.lock() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[derive(Deserialize)]
struct Message {
    id: Option<Value>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<RpcError>,
}

impl Client {
    pub fn connect(daemon: &Daemon) -> Result<Self> {
        let stream = TcpStream::connect(&daemon.address)
            .with_context(|| format!("connecting to butlerd at {}", daemon.address))?;
        let client = Self::from_stream(stream)?;
        let ok = client.call(types::MetaAuthenticateParams {
            secret: daemon.secret.clone(),
        })?;
        if !ok.ok {
            bail!("butlerd refused the secret");
        }
        Ok(client)
    }

    #[cfg(test)]
    pub fn test_pair() -> (Self, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (
            Self::from_stream(stream).unwrap(),
            listener.accept().unwrap().0,
        )
    }

    fn from_stream(stream: TcpStream) -> Result<Self> {
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let inbox: Arc<Inbox> = Arc::default();
        let reader_inbox = Arc::clone(&inbox);
        std::thread::Builder::new()
            .name("butlerd-reader".into())
            .spawn(move || read_loop(reader, &reader_inbox))
            .expect("spawning butlerd reader");
        Ok(Self {
            writer: Mutex::new(stream),
            inbox,
            next_id: AtomicU64::new(1),
        })
    }

    /// Sends a request and blocks until its reply arrives. Server requests
    /// that arrive meanwhile are refused as unsupported, so a call the
    /// daemon wants to ask a question during fails instead of hanging;
    /// notifications are logged. Use [`Self::call_streaming`] to answer.
    pub fn call<R: Request>(&self, params: R) -> Result<R::Result> {
        self.call_raw(R::METHOD, params)
    }

    /// Like [`Self::call`], but hands every notification and server request
    /// that arrives before the reply to `on_incoming` as it comes. For
    /// long calls such as `Downloads.Drive` or `Launch`, whose progress is
    /// the point.
    pub fn call_streaming<R: Request>(
        &self,
        params: R,
        on_incoming: impl FnMut(Incoming),
    ) -> Result<R::Result> {
        self.call_inner(R::METHOD, params, false, on_incoming)
    }

    /// [`Self::call`] for a method these bindings do not know.
    fn call_raw<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R> {
        let redact = method.starts_with("Profile.Login");
        self.call_inner(method, params, redact, |incoming| self.refuse(incoming))
    }

    /// The default handling for what arrives during a blocking call: the
    /// same answer the main loop gives unsolicited requests.
    fn refuse(&self, incoming: Incoming) {
        match incoming {
            Incoming::Notification { method, params } => {
                if method == "Log" {
                    let message = params["message"].as_str().unwrap_or_default();
                    log::debug!("butler: {message}");
                } else {
                    log::debug!("{method} {params}");
                }
            }
            Incoming::Request { id, method, .. } => {
                log::warn!("{method} asked during a blocking call; refused");
                let _ = self.reply_error(&id, -32601, "not supported by this client");
            }
        }
    }

    fn call_inner<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
        redact: bool,
        mut on_incoming: impl FnMut(Incoming),
    ) -> Result<R> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.inbox.lock().replies.insert(id, None);
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if redact {
            log::trace!("-> {method} <credentials redacted>");
        } else {
            log::trace!("-> {method} {}", message["params"]);
        }
        if let Err(error) = self.send(&message) {
            self.inbox.lock().replies.remove(&id);
            return Err(error);
        }
        let result = loop {
            let mut state = self.inbox.lock();
            let batch: Vec<Incoming> = loop {
                if !state.incoming.is_empty() {
                    break state.incoming.drain(..).collect();
                }
                if matches!(state.replies.get(&id), Some(Some(_))) || state.closed {
                    break Vec::new();
                }
                state = self
                    .inbox
                    .arrived
                    .wait(state)
                    .unwrap_or_else(|p| p.into_inner());
            };
            if batch.is_empty() {
                match state.replies.remove(&id).flatten() {
                    Some(result) => break result,
                    None => bail!("butlerd connection closed while waiting for {method}"),
                }
            }
            // Handlers write back to the daemon; not under the lock.
            drop(state);
            for incoming in batch {
                on_incoming(incoming);
            }
        };
        let result = result.with_context(|| format!("{method} failed"))?;
        log::trace!("<- {method} {result}");
        serde_json::from_value(result).with_context(|| format!("decoding {method} result"))
    }

    pub fn reply<R: Serialize>(&self, id: &Value, result: R) -> Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    pub fn reply_error(&self, id: &Value, code: i64, message: &str) -> Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": code, "message": message }
        }))
    }

    /// Everything the daemon sent that was not a reply, in order.
    pub fn poll(&self) -> Vec<Incoming> {
        self.inbox.lock().incoming.drain(..).collect()
    }

    fn send(&self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        let mut writer = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        writer.write_all(&line).context("writing to butlerd")?;
        writer.flush().context("flushing to butlerd")
    }
}

fn read_loop(stream: TcpStream, inbox: &Inbox) {
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                log::warn!("butlerd connection lost: {error}");
                break;
            }
        };
        let message: Message = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                log::warn!("unparseable line from butlerd ({error}): {line}");
                continue;
            }
        };
        match (message.id, message.method) {
            (Some(id), Some(method)) => {
                inbox.lock().incoming.push_back(Incoming::Request {
                    id,
                    method,
                    params: message.params.unwrap_or(Value::Null),
                });
                inbox.arrived.notify_all();
            }
            (None, Some(method)) => {
                inbox.lock().incoming.push_back(Incoming::Notification {
                    method,
                    params: message.params.unwrap_or(Value::Null),
                });
                inbox.arrived.notify_all();
            }
            (Some(id), None) => {
                let Some(id) = id.as_u64() else {
                    log::warn!("reply with a non-numeric id: {id}");
                    continue;
                };
                let outcome = match (message.result, message.error) {
                    (_, Some(error)) => Err(error),
                    (Some(result), None) => Ok(result),
                    (None, None) => Ok(Value::Null),
                };
                match inbox.lock().replies.get_mut(&id) {
                    Some(slot) => *slot = Some(outcome),
                    None => {
                        log::warn!("reply to unknown request {id}");
                        continue;
                    }
                }
                inbox.arrived.notify_all();
            }
            (None, None) => log::warn!("message with neither id nor method: {line}"),
        }
    }
    // Wake every caller still waiting so they fail instead of hanging.
    inbox.lock().closed = true;
    inbox.arrived.notify_all();
}

#[cfg(test)]
mod tests {
    use super::types::{FetchCavesResult, ProfileListResult, SearchGamesResult};

    #[test]
    fn null_collections_decode_as_empty() {
        let result: FetchCavesResult = serde_json::from_str(r#"{"items":null}"#).unwrap();
        assert!(result.items.is_empty());
        let result: ProfileListResult = serde_json::from_str(r#"{"profiles":null}"#).unwrap();
        assert!(result.profiles.is_empty());
        // Search.Games answers an empty query with a nil slice.
        let result: SearchGamesResult = serde_json::from_str(r#"{"games":null}"#).unwrap();
        assert!(result.games.is_empty());
    }

    #[test]
    fn missing_fields_decode_as_default() {
        let result: FetchCavesResult = serde_json::from_str("{}").unwrap();
        assert!(result.items.is_empty());
        assert!(result.next_cursor.is_none());
    }

    #[test]
    fn catch_all_variant_has_no_wire_form() {
        use super::types::{GameClassification, LaunchStrategy};
        assert!(serde_json::to_string(&GameClassification::Unknown).is_err());
        // A Go zero value is the default where the enum declares one.
        assert_eq!(LaunchStrategy::default(), LaunchStrategy::Unknown);
        assert_eq!(
            serde_json::to_string(&LaunchStrategy::Unknown).unwrap(),
            r#""""#
        );
        assert!(serde_json::to_string(&LaunchStrategy::Other).is_err());
    }

    #[test]
    fn unknown_enum_values_decode() {
        use super::types::{Game, GameClassification};
        let game: Game =
            serde_json::from_str(r#"{"id":1,"title":"x","classification":"hologram"}"#).unwrap();
        assert_eq!(game.classification, GameClassification::Unknown);
    }
}
