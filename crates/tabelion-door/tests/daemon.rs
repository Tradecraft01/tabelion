//! The daemon over a real Unix socket, in process: roles, protocol versioning, owner and app
//! operations, MCP for doors, idle exit (ADR-0011, SPEC-06b §4).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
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
    let f = fixture_with(Arc::new(Fwd(Arc::clone(&notifier)))).await;
    let home = f.dir.path().to_path_buf();
    // A door.json that knows bob (the fixture's identity for agent "bob").
    let mut cfg = DoorConfig::default();
    let (_, key) = cfg.add_agent("bob").expect("add");
    cfg.agents[0].agent_id = f.bob.agent_id().expect("bob");
    cfg.save(&home.join("door.json")).expect("save");
    let door = Arc::clone(&f.door);
    let h = home.clone();
    let task = tokio::spawn(async move {
        run(door, &notifier, DaemonOptions { home: h, idle })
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
    assert_eq!(r["err"]["code"], "unsupported");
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
