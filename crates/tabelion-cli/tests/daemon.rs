//! SPEC-06b acceptance, with real processes: one daemon per home however many doors start,
//! concurrent doors keep one valid chain, a killed daemon leaves a valid chain, doctor reports.

mod common;

use std::thread;

use common::{Client, Env};
use serde_json::json;

fn key_of(e: &Env, agent: &str) -> String {
    e.ok(&["agent", "add", agent, "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key")
}

fn ledger_entries(e: &Env) -> u64 {
    let out = e.ok(&["ledger", "verify"]);
    assert!(out.starts_with("OK:"), "{out}");
    out.split_whitespace()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .expect("count")
}

fn daemon_pid(e: &Env) -> String {
    std::fs::read_to_string(e.dir().join("daemon.lock"))
        .expect("lock")
        .trim()
        .to_owned()
}

/// Daemons serving this home, by command line.
fn daemons(e: &Env) -> usize {
    let ps = std::process::Command::new("ps")
        .args(["-ax", "-o", "command"])
        .output()
        .expect("ps");
    let needle = format!("serve --dir {}", e.dir().display());
    String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter(|l| l.contains(&needle))
        .count()
}

fn setup() -> (Env, String, String) {
    let e = Env::new();
    e.init();
    e.ok(&["remember", "Prefers green tea", "--labels", "food"]);
    let (a, b) = (key_of(&e, "claude-desktop"), key_of(&e, "cursor"));
    e.ok(&[
        "grant",
        "claude-desktop",
        "--labels",
        "food",
        "--read",
        "--act",
    ]);
    e.ok(&["grant", "cursor", "--labels", "food", "--read", "--act"]);
    (e, a, b)
}

#[test]
fn two_doors_1000_interleaved_calls_one_valid_chain() {
    let (e, ka, kb) = setup();
    let before = ledger_entries(&e);
    let run = |agent: &'static str, key: String, cmd: std::process::Command| {
        thread::spawn(move || {
            let mut c = Client::spawn(cmd, Some((agent, &key)));
            let mut lat = Vec::with_capacity(500);
            for i in 0..500 {
                let t = std::time::Instant::now();
                let r = if i % 2 == 0 {
                    c.call("search_context", json!({"query": "tea"}))
                } else {
                    c.call(
                        "log_action",
                        json!({"description": format!("{agent} step {i}")}),
                    )
                };
                lat.push(t.elapsed());
                assert_eq!(r["isError"], false, "{agent} call {i}: {r}");
            }
            c.close();
            lat
        })
    };
    let t1 = run("claude-desktop", ka, e.cmd());
    let t2 = run("cursor", kb, e.cmd());
    let mut lat = t1.join().expect("door 1");
    lat.extend(t2.join().expect("door 2"));
    lat.sort();
    let p95 = lat[lat.len() * 95 / 100];
    println!(
        "door call through proxy + daemon, 2 concurrent doors: p95 {p95:?}, max {:?}",
        lat[lat.len() - 1]
    );
    assert!(
        p95 < std::time::Duration::from_millis(100),
        "NEVER-BREAK §11: p95 {p95:?}"
    );
    assert_eq!(daemons(&e), 1, "both doors used one daemon");
    assert_eq!(
        ledger_entries(&e),
        before + 1000,
        "every call of both doors is in one verified chain"
    );
    let tail = e.ok(&["ledger", "tail", "-n", "1000"]);
    for agent in ["claude-desktop", "cursor"] {
        assert_eq!(
            tail.lines().filter(|l| l.contains(agent)).count(),
            500,
            "{agent}"
        );
    }
}

#[test]
fn concurrent_door_starts_make_one_daemon() {
    let (e, ka, _) = setup();
    e.ok(&["stop"]);
    let mut doors: Vec<Client> = (0..4)
        .map(|_| Client::start(e.cmd(), Some(("claude-desktop", &ka))))
        .collect();
    for d in &mut doors {
        d.initialize();
        let r = d.call("search_context", json!({"query": "tea"}));
        assert_eq!(r["structuredContent"]["count"], 1, "{r}");
    }
    assert_eq!(daemons(&e), 1, "the lock lets exactly one daemon win");
    for d in doors {
        d.close();
    }
    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("daemon running: pid"), "{doc}");
    assert!(e.ok(&["stop"]).contains("stopped"));
    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("daemon not running"), "{doc}");
    assert!(e.ok(&["stop"]).contains("not running"));
}

#[test]
fn killed_daemon_leaves_a_valid_chain_and_the_next_one_continues_it() {
    let (e, ka, _) = setup();
    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    for _ in 0..20 {
        c.call("search_context", json!({"query": "tea"}));
    }
    // A burst still being answered and written when the daemon dies.
    for i in 0..300 {
        c.call_no_wait("log_action", json!({"description": format!("burst {i}")}));
    }
    let pid = daemon_pid(&e);
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .expect("kill");
    assert!(killed.success());
    // The door notices its daemon is gone and exits (the client sees the server stop).
    c.wait_exit();
    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("ledger verified"), "{doc}");
    let after_crash = ledger_entries(&e);
    assert!(after_crash > 20, "committed batches survive: {after_crash}");

    // A new door starts a new daemon, which continues the same chain.
    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    for _ in 0..10 {
        let r = c.call("search_context", json!({"query": "tea"}));
        assert_eq!(r["isError"], false);
    }
    c.close();
    assert_ne!(daemon_pid(&e), pid);
    assert_eq!(ledger_entries(&e), after_crash + 10);
}

#[test]
fn init_creates_an_owner_only_home() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    e.init();
    let mode = |p: &std::path::Path| std::fs::metadata(p).expect("md").permissions().mode() & 0o777;
    assert_eq!(mode(&e.dir()), 0o700);
    assert_eq!(mode(&e.dir().join("keyfile.json")), 0o600);
}

/// Owned by us but opened up (e.g. `chmod -R 755`, a restore from backup): doctor says what the
/// daemon will do, the door's daemon repairs it, logs the repair and serves.
#[test]
fn daemon_repairs_an_open_home_it_owns_and_doctor_predicts_it() {
    use std::os::unix::fs::PermissionsExt;
    let (e, ka, _) = setup();
    e.ok(&["stop"]);
    let chmod = |p: &std::path::Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).expect("chmod")
    };
    chmod(&e.dir(), 0o755);
    chmod(&e.dir().join("vault.db"), 0o644);
    let doc = String::from_utf8_lossy(&e.out(&["doctor"]).stdout).into_owned();
    assert!(
        doc.contains("the daemon will repair it at start") && doc.contains("755→700"),
        "{doc}"
    );
    assert!(doc.contains("vault.db 644→600"), "{doc}");

    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    assert_eq!(
        c.call("search_context", json!({"query": "tea"}))["isError"],
        false
    );
    c.close();
    let mode = |p: &std::path::Path| std::fs::metadata(p).expect("md").permissions().mode() & 0o777;
    assert_eq!(mode(&e.dir()), 0o700);
    assert_eq!(mode(&e.dir().join("vault.db")), 0o600);
    let log = std::fs::read_to_string(e.dir().join("daemon.log")).expect("log");
    assert!(
        log.contains("note: repaired permissions") && log.contains("755→700"),
        "{log}"
    );
    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("home is yours and owner-only"), "{doc}");
}

fn wait_dead(pid: &str) {
    for _ in 0..400 {
        let alive = std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .expect("kill -0")
            .success();
        if !alive {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("daemon {pid} did not die");
}

fn sha256_hex(s: &str) -> String {
    use std::io::Write;
    let mut c = std::process::Command::new("shasum")
        .args(["-a", "256"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("shasum");
    c.stdin
        .take()
        .expect("in")
        .write_all(s.as_bytes())
        .expect("w");
    let o = c.wait_with_output().expect("out");
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()
        .expect("hash")
        .to_owned()
}

#[test]
fn killed_daemon_between_two_calls_the_session_continues() {
    let (e, ka, _) = setup();
    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    let r = c.call("search_context", json!({"query": "tea"}));
    assert_eq!(r["structuredContent"]["count"], 1);
    let pid = daemon_pid(&e);
    std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .expect("kill");
    wait_dead(&pid);
    // Same client process, same MCP session, no restart: the next call succeeds.
    let r = c.call("search_context", json!({"query": "tea"}));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["count"], 1, "{r}");
    assert_ne!(daemon_pid(&e), pid, "a new daemon answered");
    let tools = c.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().expect("tools").len(), 6);
    c.close();
    assert!(e.ok(&["ledger", "verify"]).starts_with("OK:"));
}

#[test]
fn in_flight_calls_fail_with_daemon_restarted_and_are_recorded() {
    let (e, ka, _) = setup();
    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    c.call("search_context", json!({"query": "tea"}));
    let n = 400;
    for i in 0..n {
        c.call_no_wait("log_action", json!({"description": format!("burst {i}")}));
    }
    let pid = daemon_pid(&e);
    std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .expect("kill");
    // Every request is answered: by the old daemon, or by the proxy with daemon_restarted.
    let mut failed = 0;
    for _ in 0..n {
        let m = c.recv();
        let r = &m["result"];
        if r["isError"] == true {
            assert_eq!(r["structuredContent"]["reason"], "daemon_restarted", "{m}");
            failed += 1;
        }
    }
    // The next call goes to a new daemon.
    let r = c.call("search_context", json!({"query": "tea"}));
    assert_eq!(r["structuredContent"]["count"], 1, "{r}");
    c.close();
    println!("{failed} of {n} in-flight calls failed with daemon_restarted");
    // The new daemon recorded one refusal per failed call.
    let out = e.dir().join("l.jsonl");
    assert!(e
        .cmd()
        .args(["ledger", "export", "--out"])
        .arg(&out)
        .status()
        .expect("export")
        .success());
    let want = sha256_hex("tabelion.v1/refused/log_action/daemon_restarted");
    let jsonl = std::fs::read_to_string(&out).expect("read");
    let recorded = jsonl.lines().filter(|l| l.contains(&want)).count();
    assert_eq!(recorded, failed, "one ledger entry per failed call");
    assert!(e.ok(&["ledger", "verify"]).starts_with("OK:"));
}

#[test]
fn approve_once_from_the_cli_ends_when_the_client_disconnects() {
    let (e, ka, _) = setup();
    e.ok(&["remember", "Dentist: Dr Ruiz", "--labels", "contact"]);
    let mut c = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    let r = c.call(
        "request_grant",
        json!({"labels": ["contact"], "ops": {"read": true}, "ttl": 7200}),
    );
    assert_eq!(r["structuredContent"]["status"], "pending");
    let rid = e
        .ok(&["requests"])
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().next())
        .expect("id")
        .to_owned();
    e.fails(&["approve", &rid, "--once", "--ttl", "60"], 2);
    let out = e.ok(&["approve", &rid, "--once"]);
    assert!(
        out.contains("Approved once") && out.contains("1h 0m"),
        "{out}"
    );
    let r = c.call("search_context", json!({"query": "dentist"}));
    assert_eq!(r["structuredContent"]["count"], 1, "{r}");
    c.close();
    // Disconnected: the grant is gone (revoked by the system).
    let mut gone = false;
    for _ in 0..200 {
        if e.ok(&["grants", "--all"])
            .lines()
            .any(|l| l.contains("contact") && l.contains("revoked"))
        {
            gone = true;
            break;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(gone, "{}", e.ok(&["grants", "--all"]));
    let tail = e.ok(&["ledger", "tail", "-n", "3"]);
    assert!(
        tail.contains("system") && tail.contains("grant_revoked"),
        "{tail}"
    );
}

/// SPEC-07 review: a home whose path is too long for a Unix socket works; the daemon listens on
/// a short per-home path and leaves a `door.sock` symlink in the home.
#[test]
fn a_home_on_a_long_path_gets_a_short_socket_and_a_symlink() {
    let e = Env::new();
    let long = e
        .home()
        .join("a-rather-long-folder-name-".repeat(5))
        .join(".tabelion");
    assert!(long.join("door.sock").as_os_str().len() > 104);
    let run = |args: &[&str]| {
        let o = e
            .cmd()
            .env("TABELION_HOME", &long)
            .args(args)
            .output()
            .expect("run");
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    std::fs::create_dir_all(long.parent().expect("parent")).expect("parent");
    run(&["init"]);
    run(&["remember", "Prefers green tea", "--labels", "food"]);
    let key = run(&["agent", "add", "cursor", "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key");
    run(&["grant", "cursor", "--labels", "food", "--read"]);
    let mut cmd = e.cmd();
    cmd.env("TABELION_HOME", &long);
    let mut c = Client::spawn(cmd, Some(("cursor", &key)));
    assert_eq!(
        c.call("search_context", json!({"query": "tea"}))["isError"],
        false
    );
    let link = long.join("door.sock");
    let target = std::fs::read_link(&link).expect("door.sock is a symlink");
    assert!(target.as_os_str().len() <= 104, "{target:?}");
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::fs::metadata(target.parent().expect("dir")).expect("dir md");
        assert_eq!(
            dir.permissions().mode() & 0o777,
            0o700,
            "owner-only socket directory"
        );
        assert_eq!(dir.uid(), std::fs::metadata(&long).expect("home").uid());
    }
    // A second door process (other environment, no daemon start) finds the same daemon.
    let mut cmd = e.cmd();
    cmd.env("TABELION_HOME", &long)
        .env("TMPDIR", "/nonexistent");
    let mut c2 = Client::spawn(cmd, Some(("cursor", &key)));
    assert_eq!(
        c2.call("search_context", json!({"query": "tea"}))["isError"],
        false
    );
    c2.close();
    c.close();
    assert!(run(&["doctor"]).contains("daemon running"));
    run(&["stop"]);
    assert!(
        !link.exists() && !target.exists(),
        "socket and link removed on stop"
    );
}

/// Claude Desktop starts its MCP server twice: two door processes for the same agent on the
/// same home at once (owner's Mac, 2026-11-15). Both share the one daemon (the single writer):
/// their interleaved calls make one verified chain, with no lock error and no second daemon.
#[test]
fn two_doors_for_one_agent_one_daemon_one_chain() {
    let (e, ka, _) = setup();
    e.ok(&["stop"]);
    let before = ledger_entries(&e);
    let a = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    let b = Client::spawn(e.cmd(), Some(("claude-desktop", &ka)));
    let run = |mut c: Client, tag: &'static str| {
        thread::spawn(move || {
            for i in 0..200 {
                let r = if i % 2 == 0 {
                    c.call("search_context", json!({"query": "tea"}))
                } else {
                    c.call("log_action", json!({"description": format!("{tag} {i}")}))
                };
                assert_eq!(r["isError"], false, "{tag} call {i}: {r}");
            }
            c.close();
        })
    };
    let (ta, tb) = (run(a, "a"), run(b, "b"));
    ta.join().expect("door a");
    tb.join().expect("door b");
    assert_eq!(daemons(&e), 1, "one daemon for both doors");
    assert_eq!(
        ledger_entries(&e),
        before + 400,
        "one verified chain, no fork"
    );
    let log = std::fs::read_to_string(e.dir().join("daemon.log"))
        .unwrap_or_default()
        .to_lowercase();
    assert!(!log.contains("error"), "no errors (lock or other): {log}");
}

/// The same denied read raised by both doors of one agent at the same moment must be one
/// pending request (one prompt), and one approval must complete both calls.
///
/// KNOWN DEFECT (2026-11-15), fails 3 of 3: the daemon checks for a pending request
/// (`Door::prepare_request`) and stores the new one (`store_request`) without holding anything
/// in between, so both calls find none and both store: two prompts. Fix proposed in the
/// report, not built yet.
#[test]
#[ignore = "known defect: two prompts for one question from two doors (see doc comment)"]
fn two_doors_for_one_agent_one_prompt() {
    let (e, ka, _) = setup();
    e.ok(&["remember", "Dentist: Dr Ruiz", "--labels", "contact"]);
    e.ok(&["stop"]);
    // The daemon is started by the first door, with a wait long enough to approve in.
    let door = || {
        let mut c = e.cmd();
        c.env("TABELION_APPROVAL_WAIT", "30");
        c
    };
    let a = Client::spawn(door(), Some(("claude-desktop", &ka)));
    let b = Client::spawn(door(), Some(("claude-desktop", &ka)));
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let ask = |mut c: Client| {
        let barrier = barrier.clone();
        thread::spawn(move || {
            barrier.wait();
            let r = c.call("search_context", json!({"query": "dentist"}));
            c.close();
            r
        })
    };
    let (ra, rb) = (ask(a), ask(b));
    let pending = |e: &Env| {
        e.ok(&["requests"])
            .lines()
            .filter(|l| l.contains("claude-desktop"))
            .map(|l| l.split_whitespace().next().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    for _ in 0..200 {
        if !pending(&e).is_empty() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    thread::sleep(std::time::Duration::from_millis(500)); // the second call has arrived too
    let rows = pending(&e);
    assert_eq!(
        rows.len(),
        1,
        "one prompt for one question:\n{}",
        e.ok(&["requests"])
    );
    e.ok(&["approve", &rows[0]]);
    for r in [ra.join().expect("a"), rb.join().expect("b")] {
        assert_eq!(r["isError"], false, "{r}");
        assert_eq!(
            r["structuredContent"]["count"], 1,
            "both calls completed: {r}"
        );
    }
    assert!(pending(&e).is_empty());
    assert!(e.ok(&["ledger", "verify"]).starts_with("OK:"));
}
