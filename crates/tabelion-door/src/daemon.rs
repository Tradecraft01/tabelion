//! The daemon (ADR-0011): the single writer for one Tabelion home. It serves door proxies (MCP
//! over the socket), the owner's CLI and the desktop app on `<home>/door.sock`, speaking
//! [`crate::ipc`]. The caller (the `tabelion serve` command) holds the home's lock and opens
//! the vault; this module owns the socket, the connections and the shutdown.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rmcp::ServiceExt;
use serde::Serialize;
use serde_json::{json, Value};
use tabelion_core::AtomicStore;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, watch, Notify};

use crate::config::DoorConfig;
use crate::door::{Approver, Decision, Door, GrantRequest};
use crate::ipc::{
    Call, DecisionMsg, ErrorBody, Event, Hello, OpCall, Reply, RequestMsg, Role, ServerHello,
    Welcome, PROTOCOL, SOCKET,
};
use crate::mcp::DoorServer;
use crate::owner::OwnerGrant;
use crate::requests::{self, OwnerDecision};
use crate::DoorError;

/// Marker file in the home: present while the owner has locked Tabelion (ADR-0014).
pub const LOCKED: &str = "locked";

/// Longest accepted line on the owner/app channel (a memory is at most a few KiB).
const MAX_LINE: u64 = 1 << 20;
/// Time a client has to send its `hello`.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Defers every request and tells connected apps once it is persisted (SPEC-07 prompts).
#[derive(Debug)]
pub struct AppNotifier {
    tx: broadcast::Sender<GrantRequest>,
}

impl Default for AppNotifier {
    fn default() -> Self {
        Self {
            tx: broadcast::channel(64).0,
        }
    }
}

impl AppNotifier {
    /// Receive requests as they are persisted (what connected apps are sent).
    pub fn subscribe(&self) -> broadcast::Receiver<GrantRequest> {
        self.tx.subscribe()
    }
}

impl Approver for AppNotifier {
    fn decide(&self, _: &GrantRequest) -> Decision {
        Decision::Pending
    }

    fn pending(&self, req: &GrantRequest) {
        // No app connected is fine: the request stays pending for the CLI.
        let _ = self.tx.send(req.clone());
    }
}

/// Daemon settings.
#[derive(Clone)]
pub struct DaemonOptions {
    /// Tabelion home (socket and `door.json` live here).
    pub home: PathBuf,
    /// Exit after this long with no connections.
    pub idle: Duration,
    /// Lock on its own while no app is connected: away for the auto-lock time, sleep, screen
    /// lock, with the app's settings (`app.json`) and defaults (SPEC-07 review). `tabelion
    /// serve` passes [`crate::presence::SystemPresence`]; `None` turns it off.
    pub auto_lock: Option<Arc<dyn crate::presence::Presence>>,
}

struct Shared<S: AtomicStore + Clone + Send + Sync + 'static> {
    door: Arc<Door<S>>,
    /// Open door connections → session grants bound to them (ADR-0012).
    sessions: std::sync::Mutex<std::collections::HashMap<uuid::Uuid, Vec<tabelion_core::GrantId>>>,
    events: broadcast::Sender<GrantRequest>,
    /// Decisions and lock changes, for connected apps.
    app_events: broadcast::Sender<Event>,
    active: AtomicUsize,
    /// Connected apps; while one is, the app decides when to lock.
    apps: AtomicUsize,
    /// Last owner or app call (presence fallback where the OS doesn't report input idle time).
    last_owner: std::sync::Mutex<Instant>,
    changed: Notify,
    shutdown: watch::Sender<bool>,
    started: Instant,
    opts: DaemonOptions,
}

/// Decrements the connection count when a connection ends.
struct ConnGuard<S: AtomicStore + Clone + Send + Sync + 'static>(Arc<Shared<S>>);

impl<S: AtomicStore + Clone + Send + Sync + 'static> Drop for ConnGuard<S> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.changed.notify_one();
    }
}

/// Why the daemon stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// No connections for the idle timeout.
    Idle,
    /// An owner sent `shutdown`.
    Requested,
    /// SIGTERM or SIGINT.
    Signal,
}

/// The directory of a short socket path: created 0700. An existing one must be a real
/// directory, owner-only, owned by the home's owner (the caller verified that is us): in a
/// shared `/tmp`, another user could have made it to catch the socket.
fn short_socket_dir(home: &std::path::Path, sock: &std::path::Path) -> Result<(), DoorError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let dir = sock
        .parent()
        .ok_or_else(|| DoorError::Config("socket: no directory".into()))?;
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(e)),
    }
    let md = std::fs::symlink_metadata(dir).map_err(io)?;
    let owner = std::fs::metadata(home).map_err(io)?.uid();
    if !md.is_dir() || md.uid() != owner || md.mode() & 0o077 != 0 {
        return Err(DoorError::Config(format!(
            "socket: {} must be a directory owned by you with mode 0700",
            dir.display()
        )));
    }
    Ok(())
}

fn io(e: std::io::Error) -> DoorError {
    DoorError::Config(format!("socket: {e}"))
}

/// Serve until idle, `shutdown` or a signal; then flush the ledger and remove the socket. The
/// caller must hold the home's lock (so no other daemon owns the socket).
pub async fn run<S>(
    door: Arc<Door<S>>,
    notifier: &AppNotifier,
    opts: DaemonOptions,
) -> Result<Stopped, DoorError>
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let sock = crate::ipc::socket_path(&opts.home);
    let link = opts.home.join(SOCKET);
    if sock != link {
        short_socket_dir(&opts.home, &sock)?;
    }
    // Any socket file here is stale: we hold the lock.
    for stale in [&sock, &link] {
        match std::fs::remove_file(stale) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
    }
    let listener = UnixListener::bind(&sock).map_err(io)?;
    if sock != link {
        // The home's path is too long for a socket: a symlink shows where it is.
        std::os::unix::fs::symlink(&sock, &link).map_err(io)?;
        tracing::info!(
            len = link.as_os_str().len(),
            "home path too long for a socket; using a short path"
        );
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600)).map_err(io)?;
    }
    // A lock survives restarts (ADR-0014): the idle daemon a door starts later stays locked.
    if opts.home.join(LOCKED).exists() {
        door.set_locked(true);
        tracing::info!("starting locked");
    }
    let (shutdown, mut shutdown_rx) = watch::channel(false);
    // No connection survives a restart, so neither does any session grant.
    let swept = door.revoke_session_grants().await?;
    if swept > 0 {
        tracing::info!(swept, "session grants of a previous run revoked");
    }
    let shared = Arc::new(Shared {
        door: Arc::clone(&door),
        sessions: std::sync::Mutex::new(std::collections::HashMap::new()),
        events: notifier.tx.clone(),
        app_events: broadcast::channel(64).0,
        active: AtomicUsize::new(0),
        apps: AtomicUsize::new(0),
        last_owner: std::sync::Mutex::new(Instant::now()),
        changed: Notify::new(),
        shutdown,
        started: Instant::now(),
        opts,
    });
    // A superseded request's prompt closes in the app (SPEC-07.2 §4).
    {
        let mut rx = door.subscribe_outcomes();
        let app_events = shared.app_events.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(crate::door::RequestOutcome::Superseded { old, .. }) => {
                        let _ = app_events.send(Event::Decided {
                            request_id: old,
                            approved: false,
                        });
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).map_err(io)?;
    let mut int = signal(SignalKind::interrupt()).map_err(io)?;
    if shared.opts.auto_lock.is_some() {
        // Before the first connection: a daemon a door starts while the owner is away locks
        // before serving anything.
        auto_lock_check(&shared, &mut crate::presence::SleepWatch::default(), true).await;
        tokio::spawn(watch_presence(Arc::clone(&shared)));
    }
    tracing::info!(idle_secs = shared.opts.idle.as_secs(), "daemon listening");
    let stopped = loop {
        let idle = async {
            loop {
                if shared.active.load(Ordering::SeqCst) == 0 {
                    tokio::select! {
                        _ = tokio::time::sleep(shared.opts.idle) => {
                            if shared.active.load(Ordering::SeqCst) == 0 { return; }
                        }
                        _ = shared.changed.notified() => {}
                    }
                } else {
                    shared.changed.notified().await;
                }
            }
        };
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => {
                    shared.active.fetch_add(1, Ordering::SeqCst);
                    let guard = ConnGuard(Arc::clone(&shared));
                    tokio::spawn(async move {
                        let s = Arc::clone(&guard.0);
                        if let Err(e) = connection(s, stream).await {
                            tracing::debug!(error = %e, "connection ended with an error");
                        }
                        drop(guard);
                    });
                }
                Err(e) => tracing::warn!(error = %e, "accept failed"),
            },
            _ = idle => break Stopped::Idle,
            _ = shutdown_rx.changed() => break Stopped::Requested,
            _ = term.recv() => break Stopped::Signal,
            _ = int.recv() => break Stopped::Signal,
        }
    };
    drop(listener);
    let _ = std::fs::remove_file(&sock);
    if sock != link {
        let _ = std::fs::remove_file(&link);
    }
    door.flush().await?;
    tracing::info!(?stopped, "daemon stopped; ledger flushed");
    Ok(stopped)
}

async fn write_line<T: Serialize>(w: &mut OwnedWriteHalf, v: &T) -> std::io::Result<()> {
    let mut s = serde_json::to_string(v).map_err(std::io::Error::other)?;
    s.push('\n');
    w.write_all(s.as_bytes()).await?;
    w.flush().await
}

async fn read_line<R: AsyncRead + Unpin>(r: &mut BufReader<R>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let n = (&mut *r).take(MAX_LINE).read_line(&mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') && n as u64 >= MAX_LINE {
        return Err(std::io::Error::other("line too long"));
    }
    Ok(Some(line))
}

fn refused(code: &str, message: impl Into<String>) -> ServerHello {
    ServerHello {
        v: PROTOCOL,
        welcome: None,
        error: Some(ErrorBody {
            code: code.into(),
            message: message.into(),
        }),
    }
}

async fn connection<S>(shared: Arc<Shared<S>>, stream: UnixStream) -> std::io::Result<()>
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let first = match tokio::time::timeout(HELLO_TIMEOUT, read_line(&mut r)).await {
        Ok(Ok(Some(l))) => l,
        _ => return Ok(()),
    };
    let hello: Hello = match serde_json::from_str(&first) {
        Ok(h) => h,
        Err(_) => {
            // Tell an old/new client the version we speak, then close.
            let v: Option<u32> = serde_json::from_str::<Value>(&first)
                .ok()
                .and_then(|v| v.get("v").and_then(Value::as_u64))
                .and_then(|v| u32::try_from(v).ok());
            let r = match v {
                Some(v) if v != PROTOCOL => refused(
                    "unsupported_version",
                    format!("this daemon speaks tabelion.ipc.v{PROTOCOL}, not v{v}"),
                ),
                _ => refused("bad_hello", "expected {\"v\":1,\"hello\":{\"role\":…}}"),
            };
            return write_line(&mut w, &r).await;
        }
    };
    if hello.v != PROTOCOL {
        let r = refused(
            "unsupported_version",
            format!(
                "this daemon speaks tabelion.ipc.v{PROTOCOL}, not v{}",
                hello.v
            ),
        );
        return write_line(&mut w, &r).await;
    }
    let welcome = ServerHello {
        v: PROTOCOL,
        welcome: Some(Welcome {
            daemon: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
        }),
        error: None,
    };
    match hello.hello {
        Role::Door {
            agent,
            key,
            resumed,
        } => {
            // door.json is re-read per connection: `agent add/rekey` apply to new connections.
            let cfg = match DoorConfig::load(&shared.opts.home.join("door.json")) {
                Ok(c) => c,
                Err(e) => return write_line(&mut w, &refused("internal", e.to_string())).await,
            };
            let identity = cfg.identify(agent.as_deref(), key.as_deref());
            // Calls the proxy failed while no daemon was up are recorded here.
            for tool in resumed.iter().take(1024) {
                shared
                    .door
                    .record_refusal(&identity, tool, "daemon_restarted");
            }
            let conn = uuid::Uuid::new_v4();
            lock(&shared.sessions).insert(conn, Vec::new());
            write_line(&mut w, &welcome).await?;
            let server = DoorServer::with_session(Arc::clone(&shared.door), identity, conn);
            match server.serve((r, w)).await {
                Ok(running) => {
                    let _ = running.waiting().await;
                }
                Err(e) => tracing::debug!(error = %e, "mcp session did not start"),
            }
            // The connection is gone: so are its "allow once" grants.
            let bound = lock(&shared.sessions).remove(&conn).unwrap_or_default();
            for g in bound {
                if let Err(e) = shared.door.system_revoke(g).await {
                    tracing::error!(error = %e, "cannot revoke a session grant");
                }
            }
            Ok(())
        }
        Role::Owner { client } => {
            let channel = match client {
                Some(crate::ipc::OwnerClient::App) => requests::Channel::App,
                _ => requests::Channel::Cli,
            };
            write_line(&mut w, &welcome).await?;
            while let Some(line) = read_line(&mut r).await? {
                let reply = handle(&shared, false, channel, &line).await;
                write_line(&mut w, &reply).await?;
            }
            Ok(())
        }
        Role::App => {
            write_line(&mut w, &welcome).await?;
            shared.apps.fetch_add(1, Ordering::SeqCst);
            struct AppGuard<'a>(&'a AtomicUsize);
            impl Drop for AppGuard<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _app = AppGuard(&shared.apps);
            let mut events = shared.events.subscribe();
            let mut app_events = shared.app_events.subscribe();
            loop {
                tokio::select! {
                    line = read_line(&mut r) => match line? {
                        Some(line) => {
                            let reply = handle(&shared, true, requests::Channel::App, &line).await;
                            write_line(&mut w, &reply).await?;
                        }
                        None => return Ok(()),
                    },
                    ev = events.recv() => match ev {
                        Ok(req) if req.agent_id.is_some() => {
                            let e = Event::Request { request: shared.door.request_msg(&req).await };
                            write_line(&mut w, &e).await?;
                        }
                        Ok(_) => {}
                        // Missed some: the app can ask for `pending`.
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    },
                    ev = app_events.recv() => match ev {
                        Ok(e) => write_line(&mut w, &e).await?,
                        // Missed some: `pending` and `status` give the current state.
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    },
                }
            }
        }
    }
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// "Allow once": only while the requesting connection is open; the grant is bound to it.
async fn allow_once<S>(
    shared: &Arc<Shared<S>>,
    id: u64,
    request_id: uuid::Uuid,
    labels: Option<Vec<tabelion_core::Label>>,
    channel: requests::Channel,
) -> Reply
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let door = &shared.door;
    let session = {
        let v = door.vault().read().await;
        match requests::pending(&v, &door.space()).await {
            Ok(p) => p
                .into_iter()
                .find(|r| r.request_id == request_id)
                .and_then(|r| r.session),
            Err(e) => return from_door(id, e),
        }
    };
    let Some(conn) = session.filter(|c| lock(&shared.sessions).contains_key(c)) else {
        return err(
            id,
            "invalid",
            "the requesting client is no longer connected; allow it for a time instead",
        );
    };
    let d = match door
        .owner_decide(request_id, OwnerDecision::Once { labels }, channel)
        .await
    {
        Ok(d) => d,
        Err(e) => return from_door(id, e),
    };
    if let Some(g) = d.grant_id {
        let still_open = match lock(&shared.sessions).get_mut(&conn) {
            Some(bound) => {
                bound.push(g);
                true
            }
            None => false,
        };
        if !still_open {
            // Disconnected while we decided: end it at once.
            if let Err(e) = door.system_revoke(g).await {
                return from_door(id, e);
            }
        }
    }
    match serde_json::to_value(d) {
        Ok(v) => ok(id, v),
        Err(_) => err(id, "internal", "cannot encode the decision"),
    }
}

fn err(id: u64, code: &str, message: impl Into<String>) -> Reply {
    Reply {
        id,
        ok: None,
        err: Some(ErrorBody {
            code: code.into(),
            message: message.into(),
        }),
    }
}

fn from_door(id: u64, e: DoorError) -> Reply {
    let code = match &e {
        DoorError::Config(m) if m.starts_with("no ") => "not_found",
        DoorError::Config(_) | DoorError::Core(tabelion_core::CoreError::Projection(_)) => {
            "invalid"
        }
        DoorError::Core(tabelion_core::CoreError::Invalid(_)) => "invalid",
        _ => "internal",
    };
    err(id, code, e.to_string())
}

fn ok(id: u64, v: Value) -> Reply {
    Reply {
        id,
        ok: Some(v),
        err: None,
    }
}

async fn handle<S>(
    shared: &Arc<Shared<S>>,
    app: bool,
    channel: requests::Channel,
    line: &str,
) -> Reply
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let call: Call = match serde_json::from_str(line) {
        Ok(c) => c,
        Err(e) => {
            let id = serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| v.get("id").and_then(Value::as_u64))
                .unwrap_or(0);
            return err(id, "invalid", format!("bad request: {e}"));
        }
    };
    let id = call.id;
    let app_allowed = matches!(
        call.op,
        OpCall::Pending | OpCall::Decide { .. } | OpCall::Status | OpCall::Lock | OpCall::Unlock
    );
    if app && !app_allowed {
        return err(
            id,
            "not_allowed",
            "the app role may only list, decide, lock, unlock and ask status",
        );
    }
    *lock(&shared.last_owner) = Instant::now();
    let decided_request = match &call.op {
        OpCall::Approve { request_id, .. }
        | OpCall::Deny { request_id }
        | OpCall::Decide { request_id, .. } => Some(*request_id),
        _ => None,
    };
    let reply = handle_op(shared, id, call.op, channel).await;
    if let (Some(request_id), Some(v)) = (decided_request, &reply.ok) {
        let approved = v.get("approved").and_then(Value::as_bool).unwrap_or(false);
        let _ = shared.app_events.send(Event::Decided {
            request_id,
            approved,
        });
    }
    reply
}

/// Lock or unlock: the marker file first when locking fails closed (the door locks even if
/// the marker can't be written), and is removed before unlocking. A change is an owner ledger
/// entry (`Locked`/`Unlocked`); locking an already locked door records nothing.
async fn set_lock<S>(
    shared: &Arc<Shared<S>>,
    locked: bool,
    channel: requests::Channel,
) -> Result<Value, DoorError>
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let marker = shared.opts.home.join(LOCKED);
    let changed = shared.door.is_locked() != locked;
    if locked {
        shared.door.set_locked(true);
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&marker)
            .map_err(|e| DoorError::Config(format!("cannot persist the lock: {e}")))?;
    } else {
        match std::fs::remove_file(&marker) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(DoorError::Config(format!("cannot remove the lock: {e}"))),
        }
        shared.door.set_locked(false);
    }
    if changed {
        shared.door.record_lock(locked, channel).await?;
    }
    tracing::info!(locked, changed, "lock set");
    let _ = shared.app_events.send(Event::Lock { locked });
    Ok(json!({"locked": locked}))
}

/// Lock if no app is connected and the owner is away (idle time), slept, or locked the screen.
/// `at_start`: the first check, before anything is served (sleep can't be seen then).
async fn auto_lock_check<S>(
    shared: &Arc<Shared<S>>,
    sleep: &mut crate::presence::SleepWatch,
    at_start: bool,
) where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    use crate::presence;
    let slept = sleep.tick() && !at_start;
    let Some(p) = shared.opts.auto_lock.as_ref() else {
        return;
    };
    if shared.door.is_locked() || shared.apps.load(Ordering::SeqCst) > 0 {
        return;
    }
    let s = presence::AutoLock::load(&shared.opts.home);
    let away = s.auto_lock_minutes > 0 && {
        let idle = p
            .idle_secs()
            .unwrap_or_else(|| lock(&shared.last_owner).elapsed().as_secs());
        idle >= u64::from(s.auto_lock_minutes) * 60
    };
    let why = if slept && s.lock_on_sleep {
        "sleep"
    } else if s.lock_on_screen_lock && p.screen_locked() == Some(true) {
        "screen_lock"
    } else if away {
        "idle"
    } else {
        return;
    };
    match set_lock(shared, true, requests::Channel::System).await {
        Ok(_) => tracing::info!(why, "auto-locked (no app connected)"),
        Err(e) => tracing::error!(error = %e, "auto-lock failed"),
    }
}

async fn watch_presence<S>(shared: Arc<Shared<S>>)
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let mut sleep = crate::presence::SleepWatch::default();
    let mut shutdown = shared.shutdown.subscribe();
    let tick = shared
        .opts
        .auto_lock
        .as_ref()
        .map_or(Duration::from_secs(10), |p| p.tick());
    loop {
        tokio::select! {
            _ = tokio::time::sleep(tick) => {}
            _ = shutdown.changed() => return,
        }
        auto_lock_check(&shared, &mut sleep, false).await;
    }
}

async fn handle_op<S>(
    shared: &Arc<Shared<S>>,
    id: u64,
    op: OpCall,
    channel: requests::Channel,
) -> Reply
where
    S: AtomicStore + Clone + Send + Sync + 'static,
{
    let door = &shared.door;
    let r = match op {
        OpCall::Remember { content, labels } => {
            if content.trim().is_empty() || content.chars().count() > 65_536 || labels.is_empty() {
                return err(id, "invalid", "text (1–65536 chars) and at least one label");
            }
            door.owner_remember(content, labels)
                .await
                .map(|m| json!({"memory_id": m}))
        }
        OpCall::Forget { memory_id } => door.owner_forget(memory_id).await.map(|()| json!({})),
        OpCall::Grant {
            agent_id,
            labels,
            ops,
            ttl_secs,
            limits,
        } => door
            .owner_grant(OwnerGrant {
                agent_id,
                labels,
                ops,
                ttl_secs,
                limits,
            })
            .await
            .map(|(g, exp)| json!({"grant_id": g, "expires_at": exp})),
        OpCall::Revoke { grant_id } => door
            .owner_revoke(grant_id, channel)
            .await
            .map(|()| json!({})),
        OpCall::Approve {
            request_id,
            ttl_secs,
            labels,
        }
        | OpCall::Decide {
            request_id,
            decision: DecisionMsg::Allow { ttl_secs, labels },
        } => door
            .owner_decide(
                request_id,
                OwnerDecision::Approve { ttl_secs, labels },
                channel,
            )
            .await
            .and_then(|d| serde_json::to_value(d).map_err(|_| DoorError::Corrupt("decision"))),
        OpCall::Deny { request_id }
        | OpCall::Decide {
            request_id,
            decision: DecisionMsg::Deny,
        } => door
            .owner_decide(request_id, OwnerDecision::Deny, channel)
            .await
            .and_then(|d| serde_json::to_value(d).map_err(|_| DoorError::Corrupt("decision"))),
        OpCall::Decide {
            request_id,
            decision: DecisionMsg::AllowOnce { labels },
        } => return allow_once(shared, id, request_id, labels, channel).await,
        OpCall::Decide {
            request_id,
            decision: DecisionMsg::Always { labels },
        } => door
            .owner_decide(request_id, OwnerDecision::Always { labels }, channel)
            .await
            .and_then(|d| serde_json::to_value(d).map_err(|_| DoorError::Corrupt("decision"))),
        OpCall::QuickSetup { accept, counts } => {
            if accept.len() > 5000 {
                return err(id, "invalid", "at most 5000 facts per call");
            }
            door.owner_quick_setup(accept, counts, channel)
                .await
                .map(|n| json!({"accepted": n}))
        }
        OpCall::Replace {
            memory_id,
            old_id,
            labels,
        } => door
            .owner_replace(memory_id, old_id, labels)
            .await
            .map(|m| json!({"memory_id": m})),
        OpCall::Rerequest { request_id, labels } => door
            .owner_rerequest(request_id, labels, channel)
            .await
            .map(|r| match r {
                crate::door::Rerequest::Completed => json!({"completed": true}),
                crate::door::Rerequest::Replaced(id) => {
                    json!({"completed": false, "request_id": id})
                }
            }),
        OpCall::Corrections => door
            .owner_corrections()
            .await
            .and_then(|c| serde_json::to_value(c).map_err(|_| DoorError::Corrupt("corrections"))),
        OpCall::Import { items } => {
            if items.len() > 1000 {
                return err(id, "invalid", "at most 1000 candidates per call");
            }
            door.owner_import(items)
                .await
                .and_then(|o| serde_json::to_value(o).map_err(|_| DoorError::Corrupt("import")))
        }
        OpCall::Accept { memory_id, labels } => door
            .owner_accept(memory_id, labels)
            .await
            .map(|m| json!({"memory_id": m})),
        OpCall::Reject { memory_id } => door.owner_reject(memory_id).await.map(|()| json!({})),
        OpCall::ClearRejected => door
            .owner_clear_rejected()
            .await
            .map(|n| json!({"cleared": n})),
        OpCall::AttributionGet { origins } => door
            .owner_attribution_get(&origins)
            .await
            .map(|m| json!({"decisions": m})),
        OpCall::AttributionSet { decisions } => door
            .owner_attribution_set(
                decisions
                    .into_iter()
                    .map(|d| {
                        (
                            d.origin,
                            crate::attribution::Attribution {
                                tag: d.tag,
                                name: d.name,
                            },
                        )
                    })
                    .collect(),
            )
            .await
            .map(|n| json!({"saved": n})),
        OpCall::OwnerNamesGet => door.owner_names().await.map(|n| json!({"names": n})),
        OpCall::OwnerNamesSet { names } => door
            .set_owner_names(&names, channel)
            .await
            .map(|n| json!({"names": n})),
        OpCall::ClearAttribution => door
            .owner_clear_attribution()
            .await
            .map(|n| json!({"cleared": n})),
        OpCall::Relabel { memory_id, labels } => {
            if labels.is_empty() {
                return err(id, "invalid", "at least one label");
            }
            door.owner_relabel(memory_id, labels)
                .await
                .map(|m| json!({"memory_id": m}))
        }
        OpCall::SetRedaction { flagged, shown_in } => {
            let bad = flagged.len() > 256
                || flagged
                    .iter()
                    .any(|f| f.trim().is_empty() || f.chars().count() > 256);
            if bad {
                return err(
                    id,
                    "invalid",
                    "at most 256 non-empty strings of ≤ 256 chars",
                );
            }
            door.owner_set_redaction(flagged, shown_in)
                .await
                .map(|n| json!({"flagged": n}))
        }
        OpCall::Lock => set_lock(shared, true, channel).await,
        OpCall::Unlock => set_lock(shared, false, channel).await,
        OpCall::Pending => {
            let listed = {
                let v = door.vault().read().await;
                requests::pending_live(&v, &door.space(), door.clock.now_millis()).await
            };
            match listed {
                Ok(p) => {
                    let mut msgs: Vec<RequestMsg> = Vec::with_capacity(p.len());
                    for r in &p {
                        msgs.push(door.request_msg(r).await);
                    }
                    Ok(json!({"requests": msgs}))
                }
                Err(e) => Err(e),
            }
        }
        OpCall::Flush => door.flush().await.map(|h| json!({"ledger_seq": h.seq})),
        OpCall::Status => door.flush().await.map(|h| {
            json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": PROTOCOL,
                "uptime_secs": shared.started.elapsed().as_secs(),
                // This connection included.
                "connections": shared.active.load(Ordering::SeqCst),
                "idle_timeout_secs": shared.opts.idle.as_secs(),
                "ledger_seq": h.seq,
                "locked": door.is_locked(),
            })
        }),
        OpCall::Shutdown => {
            let _ = shared.shutdown.send(true);
            Ok(json!({}))
        }
    };
    match r {
        Ok(v) => ok(id, v),
        Err(e) => from_door(id, e),
    }
}
