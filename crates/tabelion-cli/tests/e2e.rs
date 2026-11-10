//! End to end over real stdio, the way Claude Desktop and Cursor launch the door: newline-
//! delimited JSON-RPC to `tabelion door`, then the ledger is exported and verified.

mod common;

use std::process::Command;

use common::{Client as McpClient, PASS};
use serde_json::json;

fn tabelion(dir: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tabelion"));
    // Never touch the developer's real Keychain from tests; use the documented CI fallback.
    c.env("TABELION_PASSPHRASE", PASS)
        .env("TABELION_NO_KEYCHAIN", "1")
        .env("TABELION_NO_AUTO_LOCK", "1")
        .env("TABELION_IDLE_TIMEOUT", "3")
        .env("TABELION_APPROVAL_WAIT", "0")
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
    String::from_utf8(out.stdout).expect("utf8")
}

struct Client;

impl Client {
    fn spawn(dir: &std::path::Path, agent: Option<(&str, &str)>) -> McpClient {
        McpClient::spawn(tabelion(dir), agent)
    }
}

#[test]
fn claude_desktop_style_session_is_scoped_and_recorded() {
    let dir = tempfile::tempdir().expect("tmp");
    let d = dir.path();
    let init = run(d, &["init"]);
    assert!(init.contains("RECOVERY CODE"));
    let added = run(d, &["agent", "add", "claude-desktop"]);
    let key = added
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key line");
    // The printed client-config entry carries the agent key and nothing secret. (On Linux the
    // output also has a hint *about* TABELION_PASSPHRASE, outside the entry.)
    let start = added.find("{\n").expect("json entry");
    let entry: serde_json::Value = serde_json::Deserializer::from_str(&added[start..])
        .into_iter()
        .next()
        .expect("one json value")
        .expect("valid json");
    let env = &entry["mcpServers"]["tabelion"]["env"];
    assert_eq!(
        env.as_object()
            .map(|o| o.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["TABELION_AGENT_KEY".to_owned()]),
        "no passphrase in client config: {entry}"
    );
    assert!(!added.contains(PASS), "the passphrase is never printed");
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
    assert_eq!(
        report.entries, 9,
        "genesis + owner: 2 remembers (proposed+accepted each) and 1 grant + 3 agent calls"
    );
    assert!(
        !jsonl.contains("green tea"),
        "the ledger holds ids and hashes only"
    );
}

/// SPEC-07.2 acceptance over real stdio: "what's my dentist's email" from an agent with no
/// grant raises one request; the owner approves it from another process while the call
/// waits; the same call returns the email. The record shows denied, requested, issued,
/// searched, each with its label count.
#[test]
fn one_question_one_prompt_and_the_answer() {
    let dir = tempfile::tempdir().expect("tmp");
    let d = dir.path().to_path_buf();
    let wait = |c: &mut Command| {
        c.env("TABELION_APPROVAL_WAIT", "30");
    };
    let run_w = |args: &[&str]| {
        let mut c = tabelion(&d);
        wait(&mut c);
        let out = c.args(args).output().expect("run");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8")
    };
    run_w(&["init"]);
    let added = run_w(&["agent", "add", "claude-desktop"]);
    let key = added
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key line");
    run_w(&[
        "remember",
        "Dentist: Dr. Ruiz, dr.ruiz@clinic.es",
        "--labels",
        "contact",
    ]);
    run_w(&["remember", "Allergic to penicillin", "--labels", "health"]);

    // The owner, elsewhere: approve the one request as soon as it appears.
    let d2 = d.clone();
    let approver = std::thread::spawn(move || {
        for _ in 0..200 {
            let mut c = tabelion(&d2);
            c.env("TABELION_APPROVAL_WAIT", "30");
            let out = c.args(["requests"]).output().expect("run");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if let Some(row) = text.lines().find(|l| l.contains("claude-desktop")) {
                let id = row.split_whitespace().next().expect("id").to_owned();
                assert!(row.contains("contact") && !row.contains("health"), "{row}");
                let mut c = tabelion(&d2);
                c.env("TABELION_APPROVAL_WAIT", "30");
                let out = c.args(["approve", &id]).output().expect("approve");
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                return text
                    .lines()
                    .filter(|l| l.contains("claude-desktop"))
                    .count();
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no request appeared");
    });
    let mut cmd = tabelion(&d);
    wait(&mut cmd);
    let mut c = McpClient::spawn(cmd, Some(("claude-desktop", &key)));
    let r = c.call(
        "search_context",
        json!({"query": "what's my dentist's email"}),
    );
    c.close();
    assert_eq!(approver.join().expect("approver"), 1, "exactly one request");
    assert_eq!(r["isError"], false, "{r}");
    let content = r["structuredContent"]["results"][0]["content"]
        .as_str()
        .expect("content");
    assert!(
        content.contains("dr.ruiz@clinic.es"),
        "the email, not [email]: {content}"
    );

    let tail = run_w(&["ledger", "tail", "-n", "4"]);
    let rows: Vec<Vec<&str>> = tail
        .lines()
        .skip(1)
        .take(4)
        .map(|l| l.split_whitespace().collect())
        .collect();
    let ops: Vec<&str> = rows.iter().map(|r| r[r.len() - 3]).collect();
    assert_eq!(
        ops,
        [
            "access_denied",
            "grant_requested",
            "grant_issued",
            "context_searched"
        ],
        "{tail}"
    );
    assert!(
        rows.iter().all(|r| r[r.len() - 1] == "1"),
        "each names one label (contact): {tail}"
    );
}
