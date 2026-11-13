//! SPEC-07 acceptance, headless: a real daemon (in process, on a real socket), a real agent
//! speaking MCP over its door connection, and the app's own link, session and views. What the
//! Tauri shell adds on top is drawing and buttons that call exactly these functions.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tabelion_core::{MemoryType, NewMemory, Provenance, Setup, SqliteStore, Vault};
use tabelion_desktop::link::{owner_call, Link, LinkEvent};
use tabelion_desktop::session::Session;
use tabelion_desktop::views;
use tabelion_door::ipc::SOCKET;
use tabelion_door::{AppNotifier, DaemonOptions, Door, DoorConfig, DoorOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

const PASS: &str = "correct horse battery";
const SECRET: &str = "Ana's phone is 600 123 456";

struct Home {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    key: String,
}

/// `tabelion init` + `agent add claude-desktop` + one `contact` memory, then a daemon.
async fn home_with_daemon() -> Home {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join(".tabelion");
    std::fs::create_dir_all(&dir).expect("dir");
    let setup = Setup::with_passphrase(PASS.as_bytes()).expect("setup");
    let store =
        SqliteStore::open_with_master(dir.join("vault.db"), &setup.master_key).expect("store");
    let mut v = Vault::init(store, &setup).await.expect("init");
    std::fs::write(
        dir.join("keyfile.json"),
        setup.key_file.to_json().expect("kf"),
    )
    .expect("write kf");
    let sp = v.personal_space();
    let id = v
        .propose_memory(
            &sp,
            NewMemory {
                memory_type: MemoryType::Fact,
                content: SECRET.into(),
                labels: vec![tabelion_core::Label::new("contact").expect("l")],
                provenance: Provenance {
                    source: "manual".into(),
                    actor: v.owner().to_string(),
                    ts: 1,
                    derivation: "verbatim".into(),
                    origin_ref: None,
                    supersedes: None,
                },
                confidence: 1.0,
            },
        )
        .await
        .expect("propose");
    v.accept_memory(&sp, id).await.expect("accept");
    let mut cfg = DoorConfig::default();
    let (_, key) = cfg.add_agent("claude-desktop").expect("agent");
    cfg.save(&dir.join("door.json")).expect("save");
    start_daemon(&dir, v).await;
    Home {
        _tmp: tmp,
        dir,
        key,
    }
}

async fn start_daemon(dir: &Path, v: Vault<SqliteStore>) {
    let notifier = Arc::new(AppNotifier::default());
    let door = Door::open(
        v,
        DoorOptions {
            approver: Arc::clone(&notifier) as Arc<dyn tabelion_door::Approver>,
            ..DoorOptions::default()
        },
    )
    .await
    .expect("door");
    let home = dir.to_path_buf();
    tokio::spawn(async move {
        tabelion_door::daemon::run(
            door,
            &notifier,
            DaemonOptions {
                home,
                idle: Duration::from_secs(600),
                auto_lock: None,
            },
        )
        .await
    });
    for _ in 0..400 {
        if UnixStream::connect(dir.join(SOCKET)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("daemon did not start");
}

/// Claude Desktop's door: MCP over the socket with its agent identity.
struct Agent {
    r: BufReader<tokio::net::unix::OwnedReadHalf>,
    w: tokio::net::unix::OwnedWriteHalf,
    next: u64,
}

impl Agent {
    async fn connect(h: &Home) -> Self {
        let s = UnixStream::connect(h.dir.join(SOCKET))
            .await
            .expect("connect");
        let (r, w) = s.into_split();
        let mut a = Self {
            r: BufReader::new(r),
            w,
            next: 1,
        };
        a.send(json!({"v": 1, "hello": {"role": "door", "agent": "claude-desktop", "key": h.key}}))
            .await;
        assert!(a.recv().await["welcome"].is_object());
        a.send(
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-desktop", "version": "0"}}}),
        )
        .await;
        a.recv().await;
        a.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        a
    }
    async fn send(&mut self, v: Value) {
        self.w
            .write_all(format!("{v}\n").as_bytes())
            .await
            .expect("write");
    }
    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), self.r.read_line(&mut line))
            .await
            .expect("timely")
            .expect("read");
        serde_json::from_str(&line).expect("json")
    }
    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": args}}))
            .await;
        loop {
            let m = self.recv().await;
            if m["id"] == id {
                return m["result"]["structuredContent"].clone();
            }
        }
    }
}

/// One owner op on a connection that says hello as the CLI does (no `client`).
async fn cli_call(home: &Path, op: Value) -> Value {
    let s = UnixStream::connect(tabelion_door::ipc::connect_path(home))
        .await
        .expect("connect");
    let (r, mut w) = s.into_split();
    let mut r = BufReader::new(r);
    let mut line = String::new();
    for msg in [json!({"v": 1, "hello": {"role": "owner"}}), op] {
        w.write_all(format!("{msg}\n").as_bytes())
            .await
            .expect("write");
        line.clear();
        r.read_line(&mut line).await.expect("read");
    }
    serde_json::from_str(&line).expect("json")
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<LinkEvent>) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("event in time")
        .expect("link alive")
}

async fn record_of(
    h: &Home,
    s: &Session,
) -> (views::RecordView, Vec<tabelion_ledger::LedgerEntry>) {
    owner_call(&h.dir, json!({"op": "flush"}))
        .await
        .expect("flush");
    let v = s.reader().await.expect("reader");
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    let pk = tabelion_ledger::Signer::public_key(v.signer());
    let chain = tabelion_door::load_chain(v.store(), &views::space(&cfg, &v), &[pk])
        .await
        .expect("verified")
        .expect("chain");
    let entries = chain.entries().to_vec();
    (
        views::record(&entries, &cfg, tabelion_desktop::now_ms(), 0),
        entries,
    )
}

fn unlocked(h: &Home) -> Session {
    let mut s = Session::new(&h.dir).expect("session");
    s.with_passphrase(PASS).expect("unlock");
    s
}

/// Day-2 scenario: Claude Desktop requests `contact` → the prompt has it within 1 s → Allow
/// 10 min → the next search succeeds → the record shows all of it, with no memory text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn day_two_request_prompt_allow_search_record() {
    let h = home_with_daemon().await;
    let s = unlocked(&h);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let link = Link::start(h.dir.clone(), tx);
    assert_eq!(
        next_event(&mut rx).await,
        LinkEvent::Up {
            locked: false,
            pending: vec![]
        }
    );
    let mut agent = Agent::connect(&h).await;
    assert_eq!(
        agent
            .tool("search_context", json!({"query": "phone"}))
            .await["reason"],
        "no_grant"
    );
    let asked = Instant::now();
    let r = agent
        .tool(
            "request_grant",
            json!({"labels": ["contact"], "ops": {"read": true}, "ttl": 600,
                   "reason": "to text Ana"}),
        )
        .await;
    assert_eq!(r["status"], "pending", "{r}");
    let LinkEvent::Request(req) = next_event(&mut rx).await else {
        panic!("expected a request")
    };
    let shown_after = asked.elapsed();
    eprintln!("request → app event: {shown_after:?}");
    assert!(
        shown_after < Duration::from_secs(1),
        "prompt after {shown_after:?}"
    );
    assert_eq!(req.agent, "claude-desktop");
    assert_eq!(req.labels[0].as_str(), "contact");
    assert_eq!(
        (req.ttl_secs, req.reason.as_deref()),
        (600, Some("to text Ana"))
    );

    let d = link
        .call(json!({"op": "decide", "request_id": req.request_id,
                     "decision": {"allow": {"ttl_secs": 600}}}))
        .await
        .expect("decide");
    assert_eq!(d["approved"], true, "{d}");
    assert_eq!(
        next_event(&mut rx).await,
        LinkEvent::Decided {
            request_id: req.request_id,
            approved: true
        }
    );
    let r = agent
        .tool("search_context", json!({"query": "phone"}))
        .await;
    assert_eq!(r["count"], 1, "{r}");

    let (rec, _) = record_of(&h, &s).await;
    assert_eq!(rec.agents, 1);
    assert_eq!(rec.week.reads, 1);
    assert_eq!(
        (
            rec.week.refused,
            rec.week.denied_by_you,
            rec.week.unanswered
        ),
        (1, 0, 0),
        "refused automatically: no permission yet"
    );
    assert_eq!(rec.week.requests, 1);
    assert!(rec.week.settings >= 1, "the owner's approval is an entry");
    let row = rec
        .rows
        .iter()
        .find(|r| r.actor == "claude-desktop")
        .expect("agent row");
    assert_eq!((row.counts.reads, row.counts.refused), (1, 1));
    // No memory text anywhere in the record view or its entries; entries say it in words.
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    let (_, entries) = record_of(&h, &s).await;
    let v = s.reader().await.expect("reader");
    let st = v.state(&views::space(&cfg, &v));
    let detail = views::entries(&entries, &cfg, st, &row.actor_key, &row.day, 0);
    assert_eq!(
        detail.len() as u64,
        row.counts.reads + row.counts.refused + row.counts.requests
    );
    let said: Vec<&str> = detail.iter().map(|e| e.text.as_str()).collect();
    assert!(
        said.contains(&"Refused automatically: no permission yet")
            && said.contains(&"Searched: 1 memory shown")
            && said.contains(&"Asked for access"),
        "{said:?}"
    );
    let mine = rec
        .rows
        .iter()
        .find(|r| r.actor == "You")
        .expect("owner row");
    let owner_detail = views::entries(&entries, &cfg, st, &mine.actor_key, &mine.day, 0);
    assert!(
        owner_detail
            .iter()
            .any(|e| e.text == "Allowed claude-desktop to read contact for 10 minutes"),
        "{:?}",
        owner_detail.iter().map(|e| &e.text).collect::<Vec<_>>()
    );
    drop(v);
    let all = serde_json::to_string(&(&rec, &detail, &owner_detail)).expect("json");
    for needle in ["Ana", "600 123", "phone", "to text"] {
        assert!(!all.contains(needle), "record leaks {needle:?}");
    }
    // The decision is in Requests, newest first.
    let v = s.reader().await.expect("reader");
    let dec = views::decided(&v, &cfg, &entries, 10)
        .await
        .expect("decided");
    assert!(dec[0].approved && dec[0].request_id == req.request_id && !dec[0].once);
    assert_eq!(
        (dec[0].by, dec[0].kind),
        (Some("app"), "request"),
        "decided in the app"
    );
}

/// App closed: the request stays pending, the CLI's approve works, and the app on relaunch
/// shows it as decided.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_closed_request_stays_pending_cli_approves_relaunch_shows_decided() {
    let h = home_with_daemon().await;
    let mut agent = Agent::connect(&h).await;
    let r = agent
        .tool(
            "request_grant",
            json!({"labels": ["contact"], "ops": {"read": true}, "ttl": 600}),
        )
        .await;
    let rid = r["request_id"].clone();
    let p = owner_call(&h.dir, json!({"op": "pending"}))
        .await
        .expect("pending");
    assert_eq!(p["requests"][0]["request_id"], rid);

    // A relaunched app sees it waiting.
    {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _link = Link::start(h.dir.clone(), tx);
        let LinkEvent::Up { pending, .. } = next_event(&mut rx).await else {
            panic!("up")
        };
        assert_eq!(
            serde_json::to_value(pending[0].request_id).expect("id"),
            rid
        );
    }
    // App closed again; `tabelion approve` is this owner op, on the CLI's connection.
    let r = cli_call(&h.dir, json!({"id": 1, "op": "approve", "request_id": rid})).await;
    assert!(r["ok"].is_object(), "{r}");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _link = Link::start(h.dir.clone(), tx);
    let LinkEvent::Up { pending, .. } = next_event(&mut rx).await else {
        panic!("up")
    };
    assert!(pending.is_empty());
    let s = unlocked(&h);
    let v = s.reader().await.expect("reader");
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    let dec = views::decided(&v, &cfg, &[], 10).await.expect("decided");
    assert_eq!(serde_json::to_value(dec[0].request_id).expect("id"), rid);
    assert!(dec[0].approved);
    assert_eq!(dec[0].by, Some("cli"), "`tabelion approve` is the CLI");
    assert_eq!(
        agent
            .tool("search_context", json!({"query": "phone"}))
            .await["count"],
        1
    );
}

/// Lock from the app: door calls fail closed (`locked`) and are recorded as such; the CLI's
/// lock reaches the app too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lock_fails_door_calls_closed_and_records_them() {
    let h = home_with_daemon().await;
    let s = unlocked(&h);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let link = Link::start(h.dir.clone(), tx);
    next_event(&mut rx).await;
    let mut agent = Agent::connect(&h).await;
    let (before, _) = record_of(&h, &s).await;

    link.call(json!({"op": "lock"})).await.expect("lock");
    assert_eq!(next_event(&mut rx).await, LinkEvent::Lock(true));
    for (tool, args) in [
        ("search_context", json!({"query": "phone"})),
        (
            "request_grant",
            json!({"labels": ["contact"], "ops": {"read": true}, "ttl": 60}),
        ),
    ] {
        assert_eq!(
            agent.tool(tool, args).await,
            json!({"error": "access_denied", "reason": "locked"})
        );
    }
    let (after, _) = record_of(&h, &s).await;
    assert_eq!(after.week.refused, before.week.refused + 2);
    assert_eq!(
        after.week.requests, before.week.requests,
        "no request while locked"
    );

    // `tabelion unlock` from a terminal: the app hears it.
    owner_call(&h.dir, json!({"op": "unlock"}))
        .await
        .expect("unlock");
    assert_eq!(next_event(&mut rx).await, LinkEvent::Lock(false));
    assert_eq!(
        agent
            .tool("search_context", json!({"query": "phone"}))
            .await["reason"],
        "no_grant"
    );
    // A relaunched app learns the lock state on connect.
    owner_call(&h.dir, json!({"op": "lock"}))
        .await
        .expect("lock");
    let (tx, mut rx2) = mpsc::unbounded_channel();
    let _l2 = Link::start(h.dir.clone(), tx);
    assert!(matches!(
        next_event(&mut rx2).await,
        LinkEvent::Up { locked: true, .. }
    ));
}

/// Context and Agents screens: what an agent can read, review queue, relabel, revoke.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn context_and_agents_screens() {
    let h = home_with_daemon().await;
    let s = unlocked(&h);
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    let agent_id = cfg.agents[0].agent_id;
    let g = owner_call(
        &h.dir,
        json!({"op": "grant", "agent_id": agent_id, "labels": ["contact"],
               "ops": {"read": true, "write": true, "act": false}, "ttl_secs": 3600}),
    )
    .await
    .expect("grant");
    let mut agent = Agent::connect(&h).await;
    let r = agent
        .tool(
            "remember",
            // Inferred: triaged to Ask, so it waits for review (SPEC-09 §7).
            json!({"content": "I live in Getxo near the beach", "labels": ["contact"], "provenance": {"derivation": "inferred"}}),
        )
        .await;
    assert_eq!(r["status"], "proposed", "{r}");

    let now = tabelion_desktop::now_ms();
    let v = s.reader().await.expect("reader");
    let c = views::context(&v, &cfg, None, now).expect("context");
    assert_eq!(c.memories.len(), 1);
    assert_eq!(c.memories[0].readable_by, vec!["claude-desktop".to_owned()]);
    assert_eq!(c.labels[0].label.as_str(), "contact");
    assert_eq!(c.review.len(), 1);
    assert_eq!(c.review[0].actor, "claude-desktop");
    assert_eq!(
        c.review[0].saved_by.as_deref(),
        Some("claude-desktop"),
        "saved by <agent>"
    );
    assert!(c.review[0].ts.is_some());
    assert!(c.memories[0].saved_by.is_none(), "added by the owner");
    drop(v);
    // Shared for the first time (SPEC-09 §4): the phone number, once the agent reads it.
    let (_, entries) = record_of(&h, &s).await;
    let v = s.reader().await.expect("reader");
    assert!(views::first_shared(&entries, &v, &cfg, now)
        .expect("first")
        .is_empty());
    drop(v);
    let r = agent
        .tool("search_context", json!({"query": "phone"}))
        .await;
    assert_eq!(r["count"], 1, "{r}");
    let (_, entries) = record_of(&h, &s).await;
    let v = s.reader().await.expect("reader");
    let first = views::first_shared(&entries, &v, &cfg, tabelion_desktop::now_ms()).expect("first");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].memory.content, SECRET);
    assert_eq!(first[0].agent, "claude-desktop");
    let week_later = tabelion_desktop::now_ms() + views::FIRST_SHARED_MS + 1;
    assert!(views::first_shared(&entries, &v, &cfg, week_later)
        .expect("first")
        .is_empty());
    // Contact details per label (ADR-0020): `contact` by default; protected labels never offered.
    let shown = views::shown_in(&v, &cfg).expect("shown_in");
    assert_eq!(shown.shown, ["contact"]);
    assert!(
        shown.choices.contains(&"work".to_owned()) && shown.choices.contains(&"contact".to_owned())
    );
    assert!(!shown.choices.iter().any(|c| c == "health" || c == "pii"));
    let a = views::agents(&v, &cfg, now).await.expect("agents");
    assert_eq!(a[0].grants.len(), 1);
    assert_eq!(a[0].grants[0].id, g["grant_id"].as_str().expect("gid"));
    assert!(a[0].expired.is_empty());
    // An hour later it has run out: listed as expired, no longer live (SPEC-07.1).
    let later = views::agents(&v, &cfg, now + 3_700_000)
        .await
        .expect("agents");
    assert!(later[0].grants.is_empty());
    assert_eq!(later[0].expired.len(), 1);
    // Past the 30-day window it is no longer listed.
    let much_later = views::agents(&v, &cfg, now + 3_700_000 + views::EXPIRED_SHOWN_MS)
        .await
        .expect("agents");
    assert!(much_later[0].expired.is_empty());
    drop(v);

    // Accept the proposal with another label; relabel the original; revoke.
    let original = c.memories[0].id.clone();
    owner_call(
        &h.dir,
        json!({"op": "accept", "memory_id": c.review[0].id, "labels": ["contact", "chat"]}),
    )
    .await
    .expect("accept");
    let r = owner_call(
        &h.dir,
        json!({"op": "relabel", "memory_id": c.memories[0].id, "labels": ["family"]}),
    )
    .await
    .expect("relabel");
    owner_call(&h.dir, json!({"op": "revoke", "grant_id": g["grant_id"]}))
        .await
        .expect("revoke");
    let v = s.reader().await.expect("reader");
    let c = views::context(&v, &cfg, Some("family"), now).expect("context");
    assert_eq!(c.memories.len(), 1);
    assert_eq!(c.memories[0].id, r["memory_id"].as_str().expect("id"));
    assert_eq!(c.memories[0].supersedes.as_deref(), Some(original.as_str()));
    assert!(c.memories[0].readable_by.is_empty(), "grant revoked");
    assert!(c.review.is_empty());
    let all = views::context(&v, &cfg, None, now).expect("context");
    assert_eq!(all.memories.len(), 2);
    assert!(views::agents(&v, &cfg, now).await.expect("agents")[0]
        .grants
        .is_empty());
    // Revoked is not "expired".
    assert!(views::agents(&v, &cfg, now + 3_700_000)
        .await
        .expect("agents")[0]
        .expired
        .is_empty());
}

/// The inbox (SPEC-09 §7b.1): a proposal close to an accepted memory shows it and how
/// ("update": default replace); replacing it supersedes the old one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_inbox_offers_replace_for_an_update() {
    let h = home_with_daemon().await;
    let s = unlocked(&h);
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    let old = owner_call(
        &h.dir,
        json!({"op": "remember", "content": "Aitor joined Hiru Labs in 2021", "labels": ["work"]}),
    )
    .await
    .expect("remember");
    let out = owner_call(
        &h.dir,
        json!({"op": "import", "items": [{
            "content": "Aitor joined Hiru Labs in 2021 as lead designer",
            "labels": ["work"], "source": "import:claude:memories",
            "origin_ref": "memories/m1", "ts": 0, "confidence": 0.8}]}),
    )
    .await
    .expect("import");
    let new = out["item_ids"][0].as_str().expect("id").to_owned();
    let v = s.reader().await.expect("reader");
    let c = views::context(&v, &cfg, None, tabelion_desktop::now_ms()).expect("context");
    let item = c.review.iter().find(|m| m.id == new).expect("in the inbox");
    let other = item.other.as_ref().expect("close to the old one");
    assert_eq!(other.kind, "update");
    assert_eq!(other.id, old["memory_id"].as_str().expect("id"));
    assert_eq!(other.content, "Aitor joined Hiru Labs in 2021");
    assert!(item.ts.is_none(), "a memories file has no date: never 1970");
    drop(v);
    owner_call(
        &h.dir,
        json!({"op": "replace", "memory_id": new, "old_id": other.id}),
    )
    .await
    .expect("replace");
    let v = s.reader().await.expect("reader");
    let c = views::context(&v, &cfg, Some("work"), tabelion_desktop::now_ms()).expect("context");
    assert_eq!(c.memories.len(), 1);
    assert_eq!(
        c.memories[0].content,
        "Aitor joined Hiru Labs in 2021 as lead designer"
    );
    assert_eq!(c.memories[0].supersedes.as_deref(), Some(other.id.as_str()));
    assert!(c.review.is_empty());
}

/// Owner's review of phase 1: what an agent saved today and Tabelion locked is one quiet line
/// on the Record (no prompt); a harmless save is not in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sensitive_facts_saved_today_are_listed_quietly() {
    let h = home_with_daemon().await;
    let s = unlocked(&h);
    let cfg = tabelion_desktop::home::door_config(&h.dir).expect("cfg");
    owner_call(
        &h.dir,
        json!({"op": "grant", "agent_id": cfg.agents[0].agent_id,
               "labels": tabelion_core::vocabulary::CANONICAL,
               "ops": {"read": false, "write": true, "act": false}, "ttl_secs": 3600}),
    )
    .await
    .expect("save grant");
    let mut agent = Agent::connect(&h).await;
    for t in [
        "I have been seeing a psychologist for anxiety since 2024",
        "I drink oolong tea every afternoon",
    ] {
        let r = agent
            .tool(
                "remember",
                json!({"content": t, "provenance": {"derivation": "verbatim"}}),
            )
            .await;
        assert_eq!(r["status"], "accepted", "{r}");
    }
    owner_call(&h.dir, json!({"op": "flush"}))
        .await
        .expect("flush");
    let v = s.reader().await.expect("reader");
    let now = tabelion_desktop::now_ms();
    let today = views::saved_locked_today(&v, &cfg, now, 0).expect("today");
    assert_eq!(today.len(), 1, "{today:?}");
    assert!(today[0].content.contains("psychologist"));
    assert_eq!(today[0].saved_by.as_deref(), Some("claude-desktop"));
    let tomorrow = views::saved_locked_today(&v, &cfg, now + 2 * 86_400_000, 0).expect("t");
    assert!(tomorrow.is_empty());
}
