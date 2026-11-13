//! The daemon over a real Unix socket, in process: roles, protocol versioning, owner and app
//! operations, MCP for doors, idle exit (ADR-0011, SPEC-06b §4).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use tabelion_core::Grant;
use tabelion_door::ipc::SOCKET;
use tabelion_door::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

struct Peer {
    r: BufReader<tokio::net::unix::OwnedReadHalf>,
    w: tokio::net::unix::OwnedWriteHalf,
}

impl Peer {
    async fn connect(home: &std::path::Path, hello: Value) -> (Self, Value) {
        let s = UnixStream::connect(home.join(SOCKET))
            .await
            .expect("connect");
        let (r, w) = s.into_split();
        let mut p = Self {
            r: BufReader::new(r),
            w,
        };
        p.send(hello).await;
        let first = p.recv().await.expect("server hello");
        (p, first)
    }
    async fn send(&mut self, v: Value) {
        self.w
            .write_all(format!("{v}\n").as_bytes())
            .await
            .expect("write");
    }
    async fn recv(&mut self) -> Option<Value> {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), self.r.read_line(&mut line))
            .await
            .expect("timely")
            .expect("read");
        (n > 0).then(|| serde_json::from_str(&line).expect("json"))
    }
    async fn call(&mut self, id: u64, op: Value) -> Value {
        let mut m = op;
        m["id"] = json!(id);
        self.send(m).await;
        let r = self.recv().await.expect("reply");
        assert_eq!(r["id"], id);
        r
    }
}

async fn start(
    idle: Duration,
) -> (
    Fixture,
    std::path::PathBuf,
    tokio::task::JoinHandle<Stopped>,
    String,
) {
    start_waiting(idle, None).await
}

/// [`start`] with blocking approval (ADR-0019).
async fn start_waiting(
    idle: Duration,
    wait: Option<Duration>,
) -> (
    Fixture,
    std::path::PathBuf,
    tokio::task::JoinHandle<Stopped>,
    String,
) {
    let notifier = Arc::new(AppNotifier::default());
    struct Fwd(Arc<AppNotifier>);
    impl Approver for Fwd {
        fn decide(&self, r: &GrantRequest) -> Decision {
            self.0.decide(r)
        }
        fn pending(&self, r: &GrantRequest) {
            self.0.pending(r)
        }
    }
    let f = fixture_waiting(Arc::new(Fwd(Arc::clone(&notifier))), wait).await;
    let home = f.dir.path().to_path_buf();
    // A door.json that knows bob (the fixture's identity for agent "bob").
    let mut cfg = DoorConfig::default();
    let (_, key) = cfg.add_agent("bob").expect("add");
    cfg.agents[0].agent_id = f.bob.agent_id().expect("bob");
    cfg.save(&home.join("door.json")).expect("save");
    let door = Arc::clone(&f.door);
    let h = home.clone();
    let task = tokio::spawn(async move {
        run(
            door,
            &notifier,
            DaemonOptions {
                home: h,
                idle,
                auto_lock: None,
            },
        )
        .await
        .expect("daemon")
    });
    for _ in 0..100 {
        if home.join(SOCKET).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (f, home, task, key)
}

use tabelion_door::daemon::run;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roles_versions_and_owner_ops() {
    let (f, home, task, _) = start(Duration::from_secs(60)).await;
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.join(SOCKET))
            .expect("m")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let (_, r) = Peer::connect(&home, json!({"v": 2, "hello": {"role": "owner"}})).await;
    assert_eq!(r["error"]["code"], "unsupported_version", "{r}");
    let (_, r) = Peer::connect(&home, json!({"hello": "hi"})).await;
    assert_eq!(r["error"]["code"], "bad_hello");

    let (mut owner, r) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    assert_eq!(r["welcome"]["pid"], std::process::id());
    let st = owner.call(1, json!({"op": "status"})).await;
    assert_eq!(st["ok"]["protocol"], 1);
    assert!(st["ok"]["connections"].as_u64().expect("n") >= 1);
    let r = owner
        .call(
            2,
            json!({"op": "remember", "content": "Likes oolong", "labels": ["food"]}),
        )
        .await;
    let mid = r["ok"]["memory_id"].as_str().expect("id").to_owned();
    let r = owner
        .call(3, json!({"op": "forget", "memory_id": mid}))
        .await;
    assert!(r["ok"].is_object(), "{r}");
    let r = owner
        .call(4, json!({"op": "forget", "memory_id": mid}))
        .await;
    assert_eq!(r["err"]["code"], "not_found", "{r}");
    let r = owner.call(5, json!({"op": "drop_tables"})).await;
    assert_eq!(r["err"]["code"], "invalid");
    let r = owner
        .call(
            6,
            json!({"op": "remember", "content": " ", "labels": ["food"]}),
        )
        .await;
    assert_eq!(r["err"]["code"], "invalid");

    // App: hears a persisted request, may decide it, may not do owner-only ops.
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let r = app
        .call(
            1,
            json!({"op": "remember", "content": "x", "labels": ["food"]}),
        )
        .await;
    assert_eq!(r["err"]["code"], "not_allowed");
    let resp = call(
        &f,
        &f.bob,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600, "reason": "triage"}),
    )
    .await;
    let ev = app.recv().await.expect("event");
    assert_eq!(ev["event"], "request");
    assert_eq!(ev["request"]["agent"], "bob");
    assert_eq!(ev["request"]["request_id"], resp.body["request_id"]);
    let rid = ev["request"]["request_id"].clone();
    let r = app.call(2, json!({"op": "pending"})).await;
    assert_eq!(r["ok"]["requests"].as_array().expect("list").len(), 1);
    let r = app
        .call(
            3,
            json!({"op": "decide", "request_id": rid, "decision": {"allow_once": {}}}),
        )
        .await;
    // This request came from an in-process call, not a door connection: nothing to bind to.
    assert_eq!(r["err"]["code"], "invalid");
    let r = app
        .call(
            4,
            json!({"op": "decide", "request_id": rid, "decision": {"allow": {"ttl_secs": 120}}}),
        )
        .await;
    assert_eq!(r["ok"]["approved"], true, "{r}");
    let r = call(&f, &f.bob, "search_context", json!({"query": "penicillin"})).await;
    assert_eq!(ids_in(&r), vec![f.health.to_string()]);

    let r = owner.call(7, json!({"op": "shutdown"})).await;
    assert!(r["ok"].is_object());
    assert_eq!(task.await.expect("join"), Stopped::Requested);
    assert!(!home.join(SOCKET).exists(), "socket removed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn door_role_speaks_mcp_with_the_identity_from_door_json() {
    let (f, home, task, key) = start(Duration::from_millis(300)).await;
    for (hello, expect_known) in [
        (
            json!({"v": 1, "hello": {"role": "door", "agent": "bob", "key": key}}),
            true,
        ),
        (
            json!({"v": 1, "hello": {"role": "door", "agent": "bob", "key": "wrong"}}),
            false,
        ),
    ] {
        let (mut p, r) = Peer::connect(&home, hello).await;
        assert!(r["welcome"].is_object());
        p.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}))
            .await;
        let init = p.recv().await.expect("init");
        assert_eq!(init["result"]["serverInfo"]["name"], "tabelion.v1");
        p.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        p.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "search_context", "arguments": {"query": "x"}}}))
            .await;
        let r = p.recv().await.expect("call");
        let reason = &r["result"]["structuredContent"]["reason"];
        // bob has no grant: identified → no_grant; wrong key → unknown_agent.
        assert_eq!(
            reason,
            if expect_known {
                "no_grant"
            } else {
                "unknown_agent"
            },
            "{r}"
        );
    }
    // Both peers dropped: the daemon exits after the idle timeout and flushes.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("idle exit")
            .expect("join"),
        Stopped::Idle
    );
    let c = chain(&f).await;
    assert!(
        c.entries()
            .iter()
            .filter(|e| e.op == tabelion_ledger::Op::AccessDenied)
            .count()
            >= 2
    );
}

// ---- ADR-0012: "allow once" (session grants) and reconnect bookkeeping ----

async fn mcp(home: &std::path::Path, key: &str, resumed: Value) -> Peer {
    let (mut p, r) = Peer::connect(
        home,
        json!({"v": 1, "hello": {"role": "door", "agent": "bob", "key": key, "resumed": resumed}}),
    )
    .await;
    assert!(r["welcome"].is_object(), "{r}");
    p.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}))
        .await;
    p.recv().await.expect("init");
    p.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;
    p
}

/// `request_grant` for `labels` (read, 10 min); its request id.
async fn ask(door: &mut Peer, labels: Value, id: u64) -> Value {
    tool(
        door,
        id,
        "request_grant",
        json!({"labels": labels, "ops": {"read": true}, "ttl": 600}),
    )
    .await["request_id"]
        .clone()
}

async fn tool(p: &mut Peer, id: u64, name: &str, args: Value) -> Value {
    p.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": name, "arguments": args}}))
        .await;
    loop {
        let m = p.recv().await.expect("reply");
        if m["id"] == id {
            return m["result"]["structuredContent"].clone();
        }
    }
}

async fn session_grants(f: &Fixture) -> Vec<Grant> {
    let v = f.door.vault().read().await;
    v.state(&f.door.space())
        .expect("s")
        .grants
        .values()
        .filter(|g| g.scope == tabelion_core::GrantScope::Session)
        .cloned()
        .collect()
}

fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_millis() as i64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allow_once_ends_when_the_connection_closes() {
    let (f, home, task, key) = start(Duration::from_secs(60)).await;
    f.clock.set(wall_ms());
    let mut door = mcp(&home, &key, json!([])).await;
    let r = tool(
        &mut door,
        1,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    let rid = r["request_id"].clone();
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let d = app
        .call(
            1,
            json!({"op": "decide", "request_id": rid, "decision": {"allow_once": {}}}),
        )
        .await;
    assert_eq!(d["ok"]["scope"], "session", "{d}");
    let g = session_grants(&f).await;
    assert_eq!((g.len(), g[0].ttl_secs), (1, 600));
    let r = tool(
        &mut door,
        2,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(r["count"], 1, "{r}");

    drop(door);
    let mut revoked = false;
    for _ in 0..200 {
        if session_grants(&f).await[0].status == tabelion_core::projection::GrantStatus::Revoked {
            revoked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(revoked, "disconnect ends the session grant");
    let c = chain(&f).await;
    assert!(c
        .entries()
        .iter()
        .any(|e| e.op == tabelion_ledger::Op::GrantRevoked
            && e.actor.kind == tabelion_ledger::ActorKind::System));
    let mut again = mcp(&home, &key, json!([])).await;
    let r = tool(
        &mut again,
        1,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(
        r["reason"], "no_grant",
        "a new connection does not inherit it"
    );
    drop(again);
    let mut owner = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}}))
        .await
        .0;
    owner.call(9, json!({"op": "shutdown"})).await;
    task.await.expect("join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allow_once_ends_after_an_hour_even_while_connected() {
    let (f, home, task, key) = start(Duration::from_secs(60)).await;
    f.clock.set(wall_ms());
    let mut door = mcp(&home, &key, json!([])).await;
    let r = tool(
        &mut door,
        1,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 7200}),
    )
    .await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    app.call(
        1,
        json!({"op": "decide", "request_id": r["request_id"], "decision": {"allow_once": {}}}),
    )
    .await;
    assert_eq!(
        session_grants(&f).await[0].ttl_secs,
        3600,
        "capped at one hour"
    );
    let r = tool(
        &mut door,
        2,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(r["count"], 1);
    f.clock.advance(3_601_000);
    let r = tool(
        &mut door,
        3,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(
        r["reason"], "grant_expired",
        "expired after 3600 s, connection still open"
    );
    drop(door);
    let mut owner = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}}))
        .await
        .0;
    owner.call(9, json!({"op": "shutdown"})).await;
    task.await.expect("join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allow_once_needs_the_requesting_connection_and_resumed_calls_are_recorded() {
    let (f, home, task, key) = start(Duration::from_secs(60)).await;
    let mut door = mcp(&home, &key, json!([])).await;
    let r = tool(
        &mut door,
        1,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    drop(door);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let d = app
        .call(
            1,
            json!({"op": "decide", "request_id": r["request_id"], "decision": {"allow_once": {}}}),
        )
        .await;
    assert_eq!(d["err"]["code"], "invalid", "{d}");
    let p = app.call(2, json!({"op": "pending"})).await;
    assert_eq!(
        p["ok"]["requests"].as_array().expect("l").len(),
        1,
        "still pending"
    );

    // A proxy reconnecting after a daemon loss reports the calls it failed.
    let door = mcp(&home, &key, json!(["search_context", "no_such_tool"])).await;
    drop(door);
    let c = chain(&f).await;
    let restarted = |t: &str| {
        libsodium_rs::crypto_hash::sha256::hash(
            format!("tabelion.v1/refused/{t}/daemon_restarted").as_bytes(),
        )
    };
    for t in ["search_context", "unknown"] {
        assert!(
            c.entries()
                .iter()
                .any(|e| e.op == tabelion_ledger::Op::AccessDenied
                    && e.content_hash == restarted(t)
                    && e.actor.id == *f.bob.agent_id().expect("bob").as_bytes()),
            "{t}"
        );
    }
    let mut owner = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}}))
        .await
        .0;
    owner.call(9, json!({"op": "shutdown"})).await;
    task.await.expect("join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_start_revokes_session_grants_left_by_a_previous_run() {
    let f = fixture().await;
    let r = f
        .door
        .call_session(
            &f.bob,
            Some(uuid::Uuid::new_v4()),
            "request_grant",
            args(json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600})),
        )
        .await;
    let rid: uuid::Uuid = r.body["request_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("id");
    f.door
        .owner_decide(rid, OwnerDecision::Once { labels: None }, Channel::App)
        .await
        .expect("once");
    assert_eq!(
        session_grants(&f).await[0].status,
        tabelion_core::projection::GrantStatus::Active
    );
    let home = f.dir.path().to_path_buf();
    DoorConfig::default()
        .save(&home.join("door.json"))
        .expect("cfg");
    let door = Arc::clone(&f.door);
    let notifier = AppNotifier::default();
    let h = home.clone();
    let task = tokio::spawn(async move {
        run(
            door,
            &notifier,
            DaemonOptions {
                home: h,
                idle: Duration::from_millis(200),
                auto_lock: None,
            },
        )
        .await
    });
    task.await.expect("join").expect("run");
    assert_eq!(
        session_grants(&f).await[0].status,
        tabelion_core::projection::GrantStatus::Revoked
    );
}

// ---- SPEC-07 / ADR-0014: lock, app events, relabel, redaction policy ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lock_fails_closed_is_recorded_persists_and_is_pushed_to_apps() {
    let (f, home, task, key) = start(Duration::from_secs(60)).await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    let bob = f.bob.agent_id().expect("bob");
    let g = owner
        .call(
            1,
            json!({"op": "grant", "agent_id": bob, "labels": ["health"],
                   "ops": {"read": true, "write": false, "act": false}, "ttl_secs": 600}),
        )
        .await;
    assert!(g["ok"]["grant_id"].is_string(), "{g}");
    let mut door = mcp(&home, &key, json!([])).await;
    let r = tool(
        &mut door,
        1,
        "search_context",
        json!({"query": "penicillin"}),
    )
    .await;
    assert_eq!(r["count"], 1, "{r}");
    let before = chain(&f).await.len();

    // The app may lock; it hears the change.
    let r = app.call(1, json!({"op": "lock"})).await;
    assert_eq!(r["ok"]["locked"], true, "{r}");
    assert_eq!(
        app.recv().await.expect("event"),
        json!({"event": "lock", "locked": true})
    );
    assert!(home.join(tabelion_door::daemon::LOCKED).exists());
    let st = owner.call(2, json!({"op": "status"})).await;
    assert_eq!(st["ok"]["locked"], true);

    // Every tool, identified or not, valid or not, is refused `locked`, with no data.
    for (i, (name, args)) in [
        ("search_context", json!({"query": "penicillin"})),
        ("get_context_pack", json!({"task": "t", "max_tokens": 100})),
        (
            "request_grant",
            json!({"labels": ["food"], "ops": {"read": true}, "ttl": 60}),
        ),
        ("search_context", json!({"bogus": 1})),
        ("no_such_tool", json!({})),
    ]
    .into_iter()
    .enumerate()
    {
        let r = tool(&mut door, 10 + i as u64, name, args).await;
        assert_eq!(
            r,
            json!({"error": "access_denied", "reason": "locked"}),
            "{name}"
        );
    }
    let c = chain(&f).await;
    let new: Vec<_> = c.entries().iter().skip(before).collect();
    // The switch is the owner's entry; then one entry per refused call.
    assert_eq!(new.len(), 6, "lock + one entry per refused call");
    assert_eq!(new[0].op, tabelion_ledger::Op::Locked);
    assert_eq!(new[0].actor.kind, tabelion_ledger::ActorKind::Member);
    assert_eq!(
        new[0].via(),
        Some(tabelion_ledger::Via::App),
        "locked in the app (ADR-0018)"
    );
    let locked_hash =
        libsodium_rs::crypto_hash::sha256::hash(b"tabelion.v1/refused/search_context/locked");
    assert!(new[1..]
        .iter()
        .all(|e| e.op == tabelion_ledger::Op::AccessDenied));
    assert_eq!(new[1].content_hash, locked_hash);
    // Locking again changes nothing and records nothing.
    app.call(9, json!({"op": "lock"})).await;
    let _ = app.recv().await;
    assert_eq!(chain(&f).await.len(), c.len());
    assert!(
        f.door.pending_requests().is_empty(),
        "no request while locked"
    );

    // Unlock: served again; the app hears it; the marker is gone.
    let r = app.call(2, json!({"op": "unlock"})).await;
    assert_eq!(r["ok"]["locked"], false);
    assert_eq!(
        app.recv().await.expect("event"),
        json!({"event": "lock", "locked": false})
    );
    assert!(!home.join(tabelion_door::daemon::LOCKED).exists());
    let c = chain(&f).await;
    let last = c.entries().last().expect("entry");
    assert_eq!(
        (last.op, last.actor.kind),
        (
            tabelion_ledger::Op::Unlocked,
            tabelion_ledger::ActorKind::Member
        )
    );
    assert_eq!(
        tool(
            &mut door,
            20,
            "search_context",
            json!({"query": "penicillin"})
        )
        .await["count"],
        1
    );
    assert_eq!(last.via(), Some(tabelion_ledger::Via::App));
    // The app role still can't do owner things.
    let r = app
        .call(3, json!({"op": "forget", "memory_id": f.tea}))
        .await;
    assert_eq!(r["err"]["code"], "not_allowed");
    // The CLI's owner connection is marked cli; the app's owner connections say so.
    owner.call(30, json!({"op": "lock"})).await;
    let (mut app_owner, _) = Peer::connect(
        &home,
        json!({"v": 1, "hello": {"role": "owner", "client": "app"}}),
    )
    .await;
    app_owner.call(31, json!({"op": "unlock"})).await;
    let c = chain(&f).await;
    let tail: Vec<_> = c
        .entries()
        .iter()
        .filter(|e| {
            matches!(
                e.op,
                tabelion_ledger::Op::Locked | tabelion_ledger::Op::Unlocked
            )
        })
        .rev()
        .take(2)
        .map(|e| (e.op, e.via()))
        .collect();
    assert_eq!(
        tail,
        vec![
            (
                tabelion_ledger::Op::Unlocked,
                Some(tabelion_ledger::Via::App)
            ),
            (tabelion_ledger::Op::Locked, Some(tabelion_ledger::Via::Cli)),
        ]
    );
    drop((door, app, owner, app_owner));
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daemon_started_on_a_locked_home_starts_locked() {
    let notifier = Arc::new(AppNotifier::default());
    let f = fixture().await;
    let home = f.dir.path().to_path_buf();
    DoorConfig::default()
        .save(&home.join("door.json"))
        .expect("save");
    std::fs::write(home.join(tabelion_door::daemon::LOCKED), "").expect("marker");
    let door = Arc::clone(&f.door);
    let h = home.clone();
    tokio::spawn(async move {
        run(
            door,
            &notifier,
            DaemonOptions {
                home: h,
                idle: Duration::from_secs(60),
                auto_lock: None,
            },
        )
        .await
    });
    for _ in 0..200 {
        if home.join(SOCKET).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(f.door.is_locked());
    let r = f.door.call(&f.alice, "search_context", None).await;
    assert_eq!(r.body["reason"], "locked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decisions_are_pushed_to_apps_whoever_makes_them() {
    let (f, home, _task, key) = start(Duration::from_secs(60)).await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    let mut door = mcp(&home, &key, json!([])).await;
    // The CLI approves one: the app hears it.
    let r0 = ask(&mut door, json!(["health"]), 0).await;
    assert_eq!(app.recv().await.expect("request")["event"], "request");
    owner
        .call(1, json!({"op": "approve", "request_id": r0}))
        .await;
    assert_eq!(
        app.recv().await.expect("decided"),
        json!({"event": "decided", "request_id": r0, "approved": true})
    );
    // The app denies the next.
    let r1 = ask(&mut door, json!(["food"]), 1).await;
    assert_eq!(app.recv().await.expect("request")["event"], "request");
    app.call(
        7,
        json!({"op": "decide", "request_id": r1, "decision": "deny"}),
    )
    .await;
    // Reply and event may come in either order.
    let ev = app.recv().await.expect("decided");
    assert_eq!(
        ev,
        json!({"event": "decided", "request_id": r1, "approved": false})
    );
    // SPEC-07.2 §4: asking again for the same is the same request (no new prompt); asking for
    // something else supersedes it, and the app's prompt for the old one closes.
    let r2 = ask(&mut door, json!(["contact"]), 2).await;
    assert_eq!(app.recv().await.expect("request")["event"], "request");
    assert_eq!(
        ask(&mut door, json!(["contact"]), 3).await,
        r2,
        "same terms: same request"
    );
    let r3 = ask(&mut door, json!(["work"]), 4).await;
    assert_ne!(r3, r2);
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(app.recv().await.expect("event"));
    }
    assert!(
        seen.contains(&json!({"event": "decided", "request_id": r2, "approved": false})),
        "{seen:?}"
    );
    let p = owner.call(9, json!({"op": "pending"})).await;
    let waiting: Vec<Value> = p["ok"]["requests"]
        .as_array()
        .expect("list")
        .iter()
        .map(|r| r["request_id"].clone())
        .collect();
    assert_eq!(waiting, vec![r3.clone()], "only the newest is pending");
    let c = chain(&f).await;
    assert!(c
        .entries()
        .iter()
        .any(|e| e.op == tabelion_ledger::Op::RequestSuperseded
            && e.actor.kind == tabelion_ledger::ActorKind::System));
    let _ = f;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relabel_keeps_lineage_and_redaction_policy_is_set_by_the_owner() {
    let (f, home, _task, _) = start(Duration::from_secs(60)).await;
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    let r = owner
        .call(
            1,
            json!({"op": "relabel", "memory_id": f.tea, "labels": ["food", "morning"]}),
        )
        .await;
    let new: tabelion_core::MemoryId =
        serde_json::from_value(r["ok"]["memory_id"].clone()).expect("id {r}");
    assert_ne!(new, f.tea);
    {
        let v = f.door.vault().read().await;
        let st = v.state(&f.door.space()).expect("s");
        assert!(st.memories[&f.tea].status.is_gone());
        let m = &st.memories[&new];
        assert_eq!(m.provenance.supersedes, Some(f.tea));
        assert_eq!(
            m.content.as_deref(),
            Some("Prefers green tea in the morning")
        );
        assert_eq!(m.labels.len(), 2);
    }
    let r = owner
        .call(
            2,
            json!({"op": "relabel", "memory_id": f.tea, "labels": ["food"]}),
        )
        .await;
    assert_eq!(
        r["err"]["code"], "not_found",
        "a gone memory can't be relabelled: {r}"
    );

    let before = chain(&f).await.len();
    let r = owner
        .call(
            3,
            json!({"op": "set_redaction", "flagged": ["Acme Corp", " Acme Corp ", "Project X"]}),
        )
        .await;
    assert_eq!(r["ok"]["flagged"], 2, "{r}");
    {
        let v = f.door.vault().read().await;
        let st = v.state(&f.door.space()).expect("s");
        let p = &st.space.as_ref().expect("space").policies["redaction"];
        assert_eq!(p["flagged"], json!(["Acme Corp", "Project X"]));
    }
    let c = chain(&f).await;
    let e = &c.entries()[before];
    assert_eq!(e.op, tabelion_ledger::Op::PolicySet);
    assert_eq!(e.actor.kind, tabelion_ledger::ActorKind::Member);
    let r = owner
        .call(4, json!({"op": "set_redaction", "flagged": ["  "]}))
        .await;
    assert_eq!(r["err"]["code"], "invalid");
}

/// SPEC-07 review: "allow once" may narrow the labels; the grant carries the narrowed set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allow_once_with_narrowed_labels() {
    let (f, home, _task, key) = start(Duration::from_secs(60)).await;
    f.clock.set(wall_ms());
    let mut door = mcp(&home, &key, json!([])).await;
    let ask = json!({"labels": ["food", "health"], "ops": {"read": true}, "ttl": 600});
    let rid = tool(&mut door, 1, "request_grant", ask.clone()).await["request_id"].clone();
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    // Widening is refused.
    let r = app
        .call(
            1,
            json!({"op": "decide", "request_id": rid,
                   "decision": {"allow_once": {"labels": ["contact"]}}}),
        )
        .await;
    assert_eq!(r["err"]["code"], "invalid", "{r}");
    let d = app
        .call(
            2,
            json!({"op": "decide", "request_id": rid,
                   "decision": {"allow_once": {"labels": ["health"]}}}),
        )
        .await;
    assert_eq!(d["ok"]["scope"], "session", "{d}");
    assert_eq!(d["ok"]["labels"], json!(["health"]));
    let g = session_grants(&f).await;
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].labels, vec![l("health")]);
    // Served within the narrowed set only.
    assert_eq!(
        tool(
            &mut door,
            2,
            "search_context",
            json!({"query": "penicillin"})
        )
        .await["count"],
        1
    );
    let r = tool(
        &mut door,
        3,
        "search_context",
        json!({"query": "tea", "labels": ["food"]}),
    )
    .await;
    assert_eq!(r["reason"], "label_not_granted", "{r}");
    // The ledger entry hashes the narrowed terms.
    let c = chain(&f).await;
    let e = c
        .entries()
        .iter()
        .rev()
        .find(|e| e.op == tabelion_ledger::Op::GrantIssued)
        .expect("issued");
    let want = libsodium_rs::crypto_hash::sha256::hash(
        &serde_json::to_vec(
            &json!({"labels": ["health"], "ops": {"read": true, "write": false, "act": false},
            "ttl": 600, "limits": tabelion_core::Limits::default(), "scope": "session"}),
        )
        .expect("json"),
    );
    assert_eq!(e.content_hash, want);
}

// ---- SPEC-07 review: the daemon auto-locks while no app is connected ----

struct FakePresence {
    idle: std::sync::atomic::AtomicU64,
    screen: std::sync::atomic::AtomicBool,
}

impl tabelion_door::presence::Presence for FakePresence {
    fn idle_secs(&self) -> Option<u64> {
        Some(self.idle.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn screen_locked(&self) -> Option<bool> {
        Some(self.screen.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn tick(&self) -> Duration {
        Duration::from_millis(30)
    }
}

async fn start_with_presence(p: Arc<FakePresence>) -> (Fixture, std::path::PathBuf) {
    let notifier = Arc::new(AppNotifier::default());
    let f = fixture().await;
    let home = f.dir.path().to_path_buf();
    DoorConfig::default()
        .save(&home.join("door.json"))
        .expect("save");
    let door = Arc::clone(&f.door);
    let h = home.clone();
    tokio::spawn(async move {
        run(
            door,
            &notifier,
            DaemonOptions {
                home: h,
                idle: Duration::from_secs(60),
                auto_lock: Some(p as Arc<dyn tabelion_door::presence::Presence>),
            },
        )
        .await
    });
    for _ in 0..200 {
        if home.join(SOCKET).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (f, home)
}

async fn until_locked(f: &Fixture) -> bool {
    for _ in 0..100 {
        if f.door.is_locked() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_started_while_the_owner_is_away_locks_before_serving() {
    let p = Arc::new(FakePresence {
        idle: (2 * 3600).into(),
        screen: false.into(),
    });
    let (f, home) = start_with_presence(p).await;
    assert!(f.door.is_locked(), "locked before the socket was up");
    assert!(home.join(tabelion_door::daemon::LOCKED).exists());
    let c = chain(&f).await;
    let e = c.entries().last().expect("entry");
    assert_eq!(
        (e.op, e.actor.kind),
        (
            tabelion_ledger::Op::Locked,
            tabelion_ledger::ActorKind::System
        ),
        "the daemon's own lock is the system's, not the owner's"
    );
    assert_eq!(e.via(), None, "no channel on Tabelion's own entries");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_locks_on_screen_lock_only_while_no_app_is_connected() {
    let p = Arc::new(FakePresence {
        idle: 0.into(),
        screen: false.into(),
    });
    let (f, home) = start_with_presence(Arc::clone(&p)).await;
    assert!(!f.door.is_locked());
    // An app is connected: it decides; the daemon does nothing.
    let (app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    p.screen.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !f.door.is_locked(),
        "app connected: the daemon leaves it to the app"
    );
    // App closed: the daemon locks on the screen lock.
    drop(app);
    assert!(until_locked(&f).await, "locked after the app closed");
    // Idle settings come from app.json: 0 = never; screen lock off.
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    owner.call(1, json!({"op": "unlock"})).await;
    std::fs::write(
        home.join("app.json"),
        r#"{"auto_lock_minutes": 0, "lock_on_screen_lock": false}"#,
    )
    .expect("settings");
    p.idle.store(10 * 3600, std::sync::atomic::Ordering::SeqCst);
    drop(owner);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!f.door.is_locked(), "settings turn auto-lock off");
}

/// SPEC-07.2 acceptance at the door: "what's my dentist's email" from an agent with no grant
/// raises one prompt, the call waits, and on allow the same call returns the email (contact
/// details are shown inside `contact`). Recorded: denied (naming the request), requested,
/// issued, searched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_read_asks_the_owner_and_completes_on_allow() {
    let (f, home, _task, key) =
        start_waiting(Duration::from_secs(60), Some(Duration::from_secs(10))).await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let before = chain(&f).await.len();
    let mut door = mcp(&home, &key, json!([])).await;
    let call = tokio::spawn(async move {
        let r = tool(
            &mut door,
            1,
            "search_context",
            json!({"query": "dentist email"}),
        )
        .await;
        (r, door)
    });
    let ev = app.recv().await.expect("one prompt");
    assert_eq!(ev["event"], "request");
    let req = &ev["request"];
    assert_eq!(
        req["labels"],
        json!(["contact"]),
        "the matching memory's labels: {ev}"
    );
    assert_eq!(req["reason"], "bob wants to read contact");
    let rid = req["request_id"].clone();
    app.call(
        2,
        json!({"op": "decide", "request_id": rid, "decision": {"allow": {"ttl_secs": 600}}}),
    )
    .await;
    let (r, mut door) = call.await.expect("call");
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(
        r["results"][0]["content"],
        "Dentist: dr.ruiz@clinic.es, +34 612 345 678"
    );
    let c = chain(&f).await;
    let ops: Vec<_> = c.entries()[before..].iter().map(|e| e.op).collect();
    use tabelion_ledger::Op;
    assert_eq!(
        ops,
        [
            Op::AccessDenied,
            Op::GrantRequested,
            Op::GrantIssued,
            Op::ContextSearched
        ],
        "denied, requested, issued, searched"
    );
    let rid_bytes = *uuid::Uuid::parse_str(rid.as_str().expect("rid"))
        .expect("uuid")
        .as_bytes();
    assert_eq!(
        c.entries()[before].objects(),
        [rid_bytes],
        "the denial names the request"
    );

    // Deny: the call is refused with owner_denied, no hint.
    let call = tokio::spawn(async move {
        let r = tool(
            &mut door,
            3,
            "search_context",
            // bob now holds `contact`: a label-less search would be served (empty) within that
            // scope, not refused; asking for `health` is refused, so the owner is asked.
            json!({"query": "penicillin", "labels": ["health"], "reason": "Checking allergies before a prescription"}),
        )
        .await;
        (r, door)
    });
    // Skip the first decision's event; the next prompt follows.
    let ev = loop {
        let ev = app.recv().await.expect("prompt");
        if ev["event"] == "request" {
            break ev;
        }
    };
    assert_eq!(ev["request"]["labels"], json!(["health"]));
    assert_eq!(
        ev["request"]["reason"],
        "Checking allergies before a prescription"
    );
    app.call(
        4,
        json!({"op": "decide", "request_id": ev["request"]["request_id"], "decision": "deny"}),
    )
    .await;
    let (r, _door) = call.await.expect("call");
    assert_eq!(
        r,
        json!({"error": "access_denied", "reason": "owner_denied"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_away_leaves_the_request_pending() {
    let (_f, home, _task, key) =
        start_waiting(Duration::from_secs(60), Some(Duration::from_millis(400))).await;
    let mut door = mcp(&home, &key, json!([])).await;
    // ADR-0025: not an error; pending, serving nothing, with the fixed hint.
    door.send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "search_context", "arguments": {"query": "", "labels": ["health"]}}}))
        .await;
    let m = loop {
        let m = door.recv().await.expect("reply");
        if m["id"] == 1 {
            break m;
        }
    };
    assert_eq!(m["result"]["isError"], false, "{m}");
    let r = m["result"]["structuredContent"].clone();
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    let p = owner.call(2, json!({"op": "pending"})).await;
    assert_eq!(p["ok"]["requests"][0]["labels"], json!(["health"]), "{p}");
    assert_eq!(
        r,
        json!({"status": "pending", "reason": "owner_away",
               "request_id": p["ok"]["requests"][0]["request_id"],
               "hint": tabelion_door::policy::OWNER_AWAY_HINT,
               "results": [], "count": 0})
    );
    assert!(tabelion_door::policy::OWNER_AWAY_HINT.contains("Do not call request_grant"));
    // request_grant waits the same way and says it is still pending.
    let r = tool(
        &mut door,
        3,
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    )
    .await;
    assert_eq!(r["status"], "pending");
    assert_eq!(
        r["request_id"], p["ok"]["requests"][0]["request_id"],
        "same request reused"
    );
    assert_eq!(r["hint"], tabelion_door::policy::OWNER_AWAY_HINT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_labels_are_refused_with_the_vocabulary() {
    let (_f, home, _task, key) =
        start_waiting(Duration::from_secs(60), Some(Duration::from_millis(400))).await;
    let mut door = mcp(&home, &key, json!([])).await;
    for (id, name, args) in [
        (
            1,
            "request_grant",
            json!({"labels": ["contacts", "family"], "ops": {"read": true}, "ttl": 600}),
        ),
        (
            2,
            "search_context",
            json!({"query": "", "labels": ["contacts"]}),
        ),
    ] {
        let r = tool(&mut door, id, name, args).await;
        assert_eq!(r["reason"], "unknown_label", "{r}");
        let hint = r["hint"].as_str().expect("hint");
        assert!(
            hint.starts_with("Unknown label(s): contacts.")
                && hint.contains("work, projects, preferences")
                && hint.contains("contacts → contact"),
            "{hint}"
        );
    }
}

/// ADR-0021: an agent holding `contact` searches "penicillin" without labels. Nothing in its
/// scope matches, but a `health` memory does: the owner is asked instead of an empty answer.
/// A search that matches nothing anywhere is still answered empty, at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_scoped_search_with_matches_outside_asks_the_owner() {
    let (f, home, _task, key) =
        start_waiting(Duration::from_secs(60), Some(Duration::from_secs(10))).await;
    let (mut owner, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "owner"}})).await;
    let bob = f.bob.agent_id().expect("bob");
    owner
        .call(
            1,
            json!({"op": "grant", "agent_id": bob, "labels": ["contact"],
                   "ops": {"read": true, "write": false, "act": false}, "ttl_secs": 600}),
        )
        .await;
    let (mut app, _) = Peer::connect(&home, json!({"v": 1, "hello": {"role": "app"}})).await;
    let mut door = mcp(&home, &key, json!([])).await;
    let r = tool(&mut door, 1, "search_context", json!({"query": "xyzzy"})).await;
    assert_eq!(
        r["count"], 0,
        "nothing matches anywhere: empty, no prompt: {r}"
    );
    let call = tokio::spawn(async move {
        let r = tool(
            &mut door,
            2,
            "search_context",
            json!({"query": "penicillin"}),
        )
        .await;
        (r, door)
    });
    let ev = loop {
        let ev = app.recv().await.expect("prompt");
        if ev["event"] == "request" {
            break ev;
        }
    };
    assert_eq!(ev["request"]["labels"], json!(["health"]), "{ev}");
    app.call(
        2,
        json!({"op": "decide", "request_id": ev["request"]["request_id"], "decision": {"allow": {"ttl_secs": 600}}}),
    )
    .await;
    let (r, mut door) = call.await.expect("call");
    assert_eq!(r["results"][0]["content"], "Allergic to penicillin", "{r}");
    // Denied the next time: owner_denied, as for any refusal.
    let call = tokio::spawn(async move {
        tool(&mut door, 3, "search_context", json!({"query": "surgery"})).await
    });
    let ev = loop {
        let ev = app.recv().await.expect("prompt");
        if ev["event"] == "request" {
            break ev;
        }
    };
    app.call(
        3,
        json!({"op": "decide", "request_id": ev["request"]["request_id"], "decision": "deny"}),
    )
    .await;
    assert_eq!(
        call.await.expect("call"),
        json!({"error": "access_denied", "reason": "owner_denied"})
    );
}
