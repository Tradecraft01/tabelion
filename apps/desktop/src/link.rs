//! The app's line to the daemon (`tabelion.ipc.v1`, ADR-0011/0014).
//!
//! - [`Link`]: one long-lived connection with role `app`. The daemon pushes `request`,
//!   `decided` and `lock` events on it; the app sends `pending`, `decide`, `status`, `lock`,
//!   `unlock`. It reconnects on its own (polling the socket), so the app follows daemon
//!   restarts; while the app is connected the daemon doesn't idle out.
//! - [`owner_call`]: a short owner connection for the owner's writes (forget, relabel, accept,
//!   reject, revoke, redaction).
//! - [`ensure_daemon`]: start `tabelion serve` when nobody answers, as the CLI does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tabelion_door::ipc::{connect_path, Event, RequestMsg, ServerHello, PROTOCOL};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use crate::Error;

/// How often a disconnected link looks for the daemon.
const POLL: Duration = Duration::from_millis(250);
/// How long a call waits for its reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait for a daemon we started.
const START_WAIT: Duration = Duration::from_secs(10);

/// What the link reports.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// Connected (again): the daemon's lock state and the requests already waiting.
    Up {
        /// Locked?
        locked: bool,
        /// Pending requests.
        pending: Vec<RequestMsg>,
    },
    /// The daemon went away (stopped or crashed); the link keeps looking for it.
    Down,
    /// A request is waiting.
    Request(RequestMsg),
    /// A request was decided (here or elsewhere).
    Decided {
        /// Request.
        request_id: uuid::Uuid,
        /// Granted?
        approved: bool,
    },
    /// Locked or unlocked (here or by the CLI).
    Lock(bool),
}

type Waiters = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The app's connection.
#[derive(Clone)]
pub struct Link {
    out: Arc<tokio::sync::Mutex<Option<tokio::net::unix::OwnedWriteHalf>>>,
    waiters: Waiters,
    next: Arc<AtomicU64>,
    up: Arc<AtomicBool>,
    task: Arc<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").field("up", &self.is_up()).finish()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if Arc::strong_count(&self.task) == 1 {
            self.task.abort();
        }
    }
}

async fn hello(
    stream: UnixStream,
    role: Value,
) -> Result<
    (
        BufReader<tokio::net::unix::OwnedReadHalf>,
        tokio::net::unix::OwnedWriteHalf,
    ),
    Error,
> {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    w.write_all(format!("{}\n", json!({"v": PROTOCOL, "hello": role})).as_bytes())
        .await?;
    let mut line = String::new();
    tokio::time::timeout(CALL_TIMEOUT, r.read_line(&mut line))
        .await
        .map_err(|_| Error::Daemon("the daemon did not answer".into()))??;
    let sh: ServerHello = serde_json::from_str(&line)
        .map_err(|_| Error::Daemon("the daemon answered something unexpected".into()))?;
    if let Some(e) = sh.error {
        return Err(Error::Daemon(e.message));
    }
    Ok((r, w))
}

/// A reply line → its result.
fn reply(v: &Value) -> Result<Value, Error> {
    if let Some(e) = v.get("err") {
        return Err(Error::Refused {
            code: e["code"].as_str().unwrap_or("internal").to_owned(),
            message: e["message"].as_str().unwrap_or("").to_owned(),
        });
    }
    Ok(v.get("ok").cloned().unwrap_or(Value::Null))
}

impl Link {
    /// Start linking to the daemon of `home`; events go to `events`.
    pub fn start(home: PathBuf, events: mpsc::UnboundedSender<LinkEvent>) -> Self {
        let out = Arc::new(tokio::sync::Mutex::new(None));
        let waiters: Waiters = Arc::default();
        let next = Arc::new(AtomicU64::new(1));
        let up = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run(
            home,
            events,
            Arc::clone(&out),
            Arc::clone(&waiters),
            Arc::clone(&next),
            Arc::clone(&up),
        ));
        Self {
            out,
            waiters,
            next,
            up,
            task: Arc::new(task),
        }
    }

    /// Connected now?
    pub fn is_up(&self) -> bool {
        self.up.load(Ordering::SeqCst)
    }

    /// One call on the app connection.
    pub async fn call(&self, op: Value) -> Result<Value, Error> {
        call_on(&self.out, &self.waiters, &self.next, op).await
    }
}

async fn call_on(
    out: &tokio::sync::Mutex<Option<tokio::net::unix::OwnedWriteHalf>>,
    waiters: &Waiters,
    next: &AtomicU64,
    mut op: Value,
) -> Result<Value, Error> {
    let id = next.fetch_add(1, Ordering::SeqCst);
    op["id"] = json!(id);
    let (tx, rx) = oneshot::channel();
    lock(waiters).insert(id, tx);
    {
        let mut w = out.lock().await;
        let Some(w) = w.as_mut() else {
            lock(waiters).remove(&id);
            return Err(Error::Daemon("Tabelion's daemon isn't running".into()));
        };
        if let Err(e) = w.write_all(format!("{op}\n").as_bytes()).await {
            lock(waiters).remove(&id);
            return Err(e.into());
        }
    }
    match tokio::time::timeout(CALL_TIMEOUT, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err(Error::Daemon("the daemon went away".into())),
        Err(_) => {
            lock(waiters).remove(&id);
            Err(Error::Daemon("the daemon did not answer in time".into()))
        }
    }
}

async fn run(
    home: PathBuf,
    events: mpsc::UnboundedSender<LinkEvent>,
    out: Arc<tokio::sync::Mutex<Option<tokio::net::unix::OwnedWriteHalf>>>,
    waiters: Waiters,
    next: Arc<AtomicU64>,
    up: Arc<AtomicBool>,
) {
    loop {
        let Ok(stream) = UnixStream::connect(connect_path(&home)).await else {
            tokio::time::sleep(POLL).await;
            continue;
        };
        let (mut r, w) = match hello(stream, json!({"role": "app"})).await {
            Ok(h) => h,
            Err(e) => {
                tracing::debug!(error = %e, "app hello failed");
                tokio::time::sleep(POLL).await;
                continue;
            }
        };
        *out.lock().await = Some(w);
        // Read replies and events; the first calls (status, pending) run on a helper task
        // because their replies arrive through this loop.
        let (first_tx, mut first_rx) = oneshot::channel::<Result<(bool, Vec<RequestMsg>), Error>>();
        {
            let (out, waiters, next) = (Arc::clone(&out), Arc::clone(&waiters), Arc::clone(&next));
            tokio::spawn(async move {
                let r = async {
                    let st = call_on(&out, &waiters, &next, json!({"op": "status"})).await?;
                    let p = call_on(&out, &waiters, &next, json!({"op": "pending"})).await?;
                    let pending: Vec<RequestMsg> =
                        serde_json::from_value(p["requests"].clone()).unwrap_or_default();
                    Ok((st["locked"] == true, pending))
                }
                .await;
                let _ = first_tx.send(r);
            });
        }
        let mut announced = false;
        let mut early: Vec<LinkEvent> = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                n = r.read_line(&mut line) => {
                    match n {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Some(id) = v.get("id").and_then(Value::as_u64) {
                        if let Some(tx) = lock(&waiters).remove(&id) {
                            let _ = tx.send(reply(&v));
                        }
                        continue;
                    }
                    // A newer daemon's event is ignored.
                    let Some(ev) = to_link_event(v) else { continue };
                    if announced {
                        let _ = events.send(ev);
                    } else {
                        early.push(ev);
                    }
                }
                first = &mut first_rx, if !announced => {
                    announced = true;
                    match first {
                        Ok(Ok((locked, pending))) => {
                            up.store(true, Ordering::SeqCst);
                            let known: Vec<uuid::Uuid> = pending.iter().map(|r| r.request_id).collect();
                            let _ = events.send(LinkEvent::Up { locked, pending });
                            // Events that raced the first calls, minus requests `pending` had.
                            for ev in early.drain(..) {
                                if matches!(&ev, LinkEvent::Request(r) if known.contains(&r.request_id)) {
                                    continue;
                                }
                                let _ = events.send(ev);
                            }
                        }
                        _ => break,
                    }
                }
            }
        }
        *out.lock().await = None;
        for (_, tx) in lock(&waiters).drain() {
            let _ = tx.send(Err(Error::Daemon("the daemon went away".into())));
        }
        if up.swap(false, Ordering::SeqCst) {
            let _ = events.send(LinkEvent::Down);
        }
        if events.is_closed() {
            return;
        }
        tokio::time::sleep(POLL).await;
    }
}

fn to_link_event(v: Value) -> Option<LinkEvent> {
    Some(match serde_json::from_value::<Event>(v).ok()? {
        Event::Request { request } => LinkEvent::Request(request),
        Event::Decided {
            request_id,
            approved,
        } => LinkEvent::Decided {
            request_id,
            approved,
        },
        Event::Lock { locked } => LinkEvent::Lock(locked),
    })
}

/// One owner operation on a fresh connection (the daemon must be running; see
/// [`ensure_daemon`]).
pub async fn owner_call(home: &Path, op: Value) -> Result<Value, Error> {
    let stream = UnixStream::connect(connect_path(home))
        .await
        .map_err(|_| Error::Daemon("Tabelion's daemon isn't running".into()))?;
    // `client: app` marks the owner's ledger entries made here as the app's (ADR-0018).
    let (mut r, mut w) = hello(stream, json!({"role": "owner", "client": "app"})).await?;
    let mut op = op;
    op["id"] = json!(1);
    w.write_all(format!("{op}\n").as_bytes()).await?;
    let mut line = String::new();
    tokio::time::timeout(CALL_TIMEOUT, r.read_line(&mut line))
        .await
        .map_err(|_| Error::Daemon("the daemon did not answer in time".into()))??;
    let v: Value = serde_json::from_str(&line)
        .map_err(|_| Error::Daemon("the daemon answered something unexpected".into()))?;
    reply(&v)
}

/// Make sure a daemon serves `home`: connect, or start `cli serve` detached (its stderr goes to
/// `daemon.log`), handing it `passphrase` on stdin when the daemon can't unlock itself.
pub async fn ensure_daemon(home: &Path, cli: &Path, passphrase: Option<&str>) -> Result<(), Error> {
    if UnixStream::connect(connect_path(home)).await.is_ok() {
        return Ok(());
    }
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(home.join("daemon.log"))?;
    let mut c = std::process::Command::new(cli);
    c.arg("serve").arg("--dir").arg(home);
    if passphrase.is_some() {
        c.arg("--passphrase-stdin").stdin(Stdio::piped());
    } else {
        c.stdin(Stdio::null());
    }
    c.stdout(Stdio::null()).stderr(log).process_group(0);
    let mut child = c
        .spawn()
        .map_err(|e| Error::Daemon(format!("cannot start {}: {e}", cli.display())))?;
    if let (Some(p), Some(mut stdin)) = (passphrase, child.stdin.take()) {
        use std::io::Write as _;
        stdin.write_all(p.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    let start = std::time::Instant::now();
    while start.elapsed() < START_WAIT {
        if UnixStream::connect(connect_path(home)).await.is_ok() {
            // Reap it later without blocking: it is detached and long-lived.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                let why = std::fs::read_to_string(home.join("daemon.log"))
                    .ok()
                    .and_then(|l| {
                        l.lines()
                            .rev()
                            .find(|l| l.starts_with("error: "))
                            .map(|l| l.trim_start_matches("error: ").to_owned())
                    })
                    .unwrap_or_else(|| format!("exit {status}"));
                return Err(Error::Daemon(format!("the daemon did not start: {why}")));
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err(Error::Daemon(format!(
        "the daemon did not answer within {}s (see {})",
        START_WAIT.as_secs(),
        home.join("daemon.log").display()
    )))
}
