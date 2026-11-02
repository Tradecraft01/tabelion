//! End to end over real stdio, the way Claude Desktop and Cursor launch the door: newline-
//! delimited JSON-RPC to `tabelion door`, then the ledger is exported and verified.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

const PASS: &str = "correct horse battery staple";

fn tabelion(dir: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tabelion"));
    // Never touch the developer's real Keychain from tests; use the documented CI fallback.
    c.env("TABELION_PASSPHRASE", PASS)
        .env("TABELION_NO_KEYCHAIN", "1")
        .arg("--dir")
        .arg(dir);
    c
}

fn run(dir: &std::path::Path, args: &[&str]) -> String {
    let out = tabelion(dir).args(args).output().expect("run");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let unlocks = args[0] != "agent";
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).contains("warning: using TABELION_PASSPHRASE"),
        unlocks,
        "the env fallback warns exactly when it is used"
    );
    String::from_utf8(out.stdout).expect("utf8")
}

struct Client {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Client {
    fn spawn(dir: &std::path::Path, agent: Option<(&str, &str)>) -> Self {
        let mut c = tabelion(dir);
        c.arg("door");
        if let Some((name, key)) = agent {
            c.args(["--agent", name]).env("TABELION_AGENT_KEY", key);
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn door");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        let mut me = Self {
            child,
            out,
            next: 1,
        };
        let init = me.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "e2e", "version": "0"}
            }),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "tabelion.v1",
            "{init}"
        );
        me.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        me
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{msg}").expect("write");
        stdin.flush().expect("flush");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(
                self.out.read_line(&mut line).expect("read") > 0,
                "door closed stdout"
            );
            let msg: Value = serde_json::from_str(&line).expect("json-rpc line");
            if msg["id"] == id {
                return msg;
            }
        }
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        r["result"].clone()
    }

    fn close(mut self) {
        drop(self.child.stdin.take());
        let status = self.child.wait().expect("wait");
        assert!(status.success(), "door exit {status}");
    }
}

#[test]
fn claude_desktop_style_session_is_scoped_and_recorded() {
    let dir = tempfile::tempdir().expect("tmp");
    let d = dir.path();
    let init = run(d, &["init"]);
    assert!(init.contains("Recovery code"));
    let added = run(d, &["agent", "add", "claude-desktop"]);
    let key = added
        .lines()
        .find_map(|l| l.strip_prefix("Key (shown once): "))
        .expect("key line")
        .to_owned();
    assert!(added.contains("\"mcpServers\""));
    assert!(
        !added.contains("TABELION_PASSPHRASE") && !added.contains(PASS),
        "no passphrase in client config"
    );
    run(d, &["remember", "Prefers green tea", "--labels", "food"]);
    run(
        d,
        &["remember", "Allergic to penicillin", "--labels", "health"],
    );
    run(
        d,
        &[
            "grant",
            "claude-desktop",
            "--labels",
            "food",
            "--read",
            "--ttl",
            "3600",
        ],
    );

    let mut c = Client::spawn(d, Some(("claude-desktop", &key)));
    let tools = c.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().expect("tools").len(), 6);
    let r = c.call("search_context", json!({"query": ""}));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["count"], 1);
    assert_eq!(
        r["structuredContent"]["results"][0]["content"],
        "Prefers green tea"
    );
    let r = c.call(
        "search_context",
        json!({"query": "penicillin", "labels": ["health"]}),
    );
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["reason"], "label_not_granted");
    c.close();

    // Wrong key: unidentified, so only request_grant works.
    let mut c = Client::spawn(d, Some(("claude-desktop", "wrong")));
    let r = c.call("search_context", json!({"query": "tea"}));
    assert_eq!(r["structuredContent"]["reason"], "unknown_agent");
    c.close();

    // The ledger survives the processes and verifies independently.
    let out = tabelion(d)
        .args(["ledger", "export"])
        .output()
        .expect("export");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let pk = stderr
        .lines()
        .find_map(|l| l.strip_prefix("pubkey "))
        .expect("pubkey");
    let pk = tabelion_ledger::hex::decode_array::<32>(pk).expect("hex");
    let jsonl = String::from_utf8(out.stdout).expect("utf8");
    let report = tabelion_ledger::verify_jsonl(&jsonl, &[pk]);
    assert!(report.ok, "{report:?}");
    assert_eq!(report.entries, 4, "genesis + 3 calls");
    assert!(
        !jsonl.contains("green tea"),
        "the ledger holds ids and hashes only"
    );
}
