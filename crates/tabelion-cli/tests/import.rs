//! SPEC-05 through the CLI: import → review → accept / reject / accept-all, with an agent
//! that sees only what the owner accepted.

mod common;

use common::{Client, Env};
use serde_json::json;

fn fixture(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tabelion-core/tests/fixtures/import")
        .join(name)
        .display()
        .to_string()
}

fn id_of(review: &str, needle: &str) -> String {
    review
        .lines()
        .find(|l| l.contains(needle))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_else(|| panic!("{needle} not in:\n{review}"))
        .to_owned()
}

#[test]
fn import_review_and_what_agents_see() {
    let e = Env::new();
    e.init();
    let out = e.ok(&["import", &fixture("chatgpt_export.zip")]);
    assert!(
        out.contains("ChatGPT export: 3 conversations, 5 of your messages, 3 saved memories"),
        "{out}"
    );
    assert!(
        out.contains(
            "8 candidate memories proposed (0 already known, 0 rejected before, 0 repeated"
        ),
        "{out}"
    );
    assert!(!out.contains("dentist"), "the summary shows no content");

    let r = e.ok(&["review"]);
    assert!(r.contains("8 waiting"), "{r}");
    assert!(
        r.contains("import:chatgpt") && r.contains("health") && r.contains("0.8"),
        "{r}"
    );
    assert!(e.ok(&["review", "--label", "family"]).contains("1 waiting"));
    assert!(e.ok(&["list", "--pending"]).contains("import:chatgpt"));

    // An agent with a read grant on everything relevant sees nothing yet.
    let key = e
        .ok(&["agent", "add", "cursor", "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key");
    e.ok(&[
        "grant",
        "cursor",
        "--labels",
        "health,preferences,food,family,work,contact",
        "--read",
    ]);
    let mut c = Client::spawn(e.cmd(), Some(("cursor", &key)));
    let r = c.call("search_context", json!({"query": ""}));
    assert_eq!(
        r["structuredContent"]["count"], 0,
        "nothing before review: {r}"
    );

    // Accept one as proposed, one with other labels; reject one.
    let dentist = id_of(&e.ok(&["review"]), "dentist");
    assert!(e.ok(&["review", "accept", &dentist]).contains("(health)"));
    let tea = id_of(&e.ok(&["review"]), "I prefer green tea");
    let out = e.ok(&["review", "accept", &tea, "--labels", "food,preferences"]);
    assert!(out.contains("(food,preferences)"), "{out}");
    let new_tea = out.split_whitespace().nth(1).expect("id").to_owned();
    let shown = e.ok(&["show", &new_tea]);
    assert!(
        shown.contains("replaces") && shown.contains(&tea[..8]),
        "{shown}"
    );
    let springfield = id_of(&e.ok(&["review"]), "Springfield");
    assert!(e
        .ok(&["review", "reject", &springfield])
        .contains("destroyed"));
    e.fails(&["review", "reject", &springfield], 1);
    e.fails(&["review", "accept-all"], 2);
    e.fails(&["review", "accept-all", "--label", "work"], 1); // needs --yes off a TTY
    assert!(e
        .ok(&["review", "accept-all", "--label", "work", "--yes"])
        .contains("Accepted 2 proposals labelled work"));

    let r = c.call("search_context", json!({"query": ""}));
    assert_eq!(
        r["structuredContent"]["count"], 4,
        "only accepted memories: {r}"
    );
    let texts = r["structuredContent"]["results"].to_string();
    assert!(
        texts.contains("Dr Example")
            && !texts.contains("Springfield")
            && !texts.contains("vegetarian")
    );
    c.close();

    // Accepted memories carry their provenance.
    let shown = e.ok(&["show", &dentist]);
    assert!(
        shown.contains("import:chatgpt · derivation extract_v1")
            && shown.contains("origin")
            && shown.contains("a1b2c3d4-0000-4000-8000-000000000001"),
        "{shown}"
    );
    assert!(e.ok(&["review"]).contains("3 waiting"));
    // Importing again proposes nothing accepted, waiting or rejected.
    let out = e.ok(&[
        "import",
        &fixture("chatgpt_conversations.json"),
        "--from",
        "chatgpt",
    ]);
    assert!(
        out.contains("0 candidate memories proposed") && out.contains("1 rejected before"),
        "{out}"
    );
    assert!(
        e.ok(&["review"]).contains("3 waiting"),
        "the rejected one stays out"
    );
    e.fails(&["review", "clear-rejected"], 1); // needs --yes off a TTY
    assert!(e
        .ok(&["review", "clear-rejected", "--yes"])
        .contains("Cleared 1"));
    let out = e.ok(&[
        "import",
        &fixture("chatgpt_conversations.json"),
        "--from",
        "chatgpt",
    ]);
    assert!(out.contains("1 candidate memories proposed"), "{out}");
    assert!(e.ok(&["review"]).contains("4 waiting"));
    // The record: owner entries, no text.
    let tail = e.ok(&["ledger", "tail", "-n", "40"]);
    assert!(
        tail.contains("memory_proposed")
            && tail.contains("memory_accepted")
            && tail.contains("memory_forgotten")
    );
    assert!(!tail.contains("dentist"));
}

#[test]
fn claude_import_and_bad_files() {
    let e = Env::new();
    e.init();
    let out = e.ok(&["import", &fixture("claude_conversations.json")]);
    assert!(
        out.contains("Claude export: 2 conversations") && out.contains("5 candidate"),
        "{out}"
    );
    e.fails(&["import", "/nonexistent/x.zip"], 1);
    let junk = e.dir().join("junk.json");
    std::fs::write(&junk, "{\"x\": 1}").expect("w");
    let err = e.fails(&["import", &junk.display().to_string()], 1);
    assert!(err.contains("--from chatgpt|claude"), "{err}");
    e.fails(
        &[
            "import",
            &fixture("claude_conversations.json"),
            "--from",
            "gemini",
        ],
        2,
    );
    e.fails(&["review", "frobnicate"], 2);
}

/// FRICTION-LOG 2026-11-05: one session decides a batch with one key each and one unlock.
#[test]
fn review_session_decides_a_batch_with_one_unlock() {
    use std::io::Write as _;
    let e = Env::new();
    e.init();
    e.ok(&["import", &fixture("claude_conversations.json")]);
    assert!(e.ok(&["review", "list"]).contains("5 waiting"));
    let mut child = e
        .cmd()
        .args(["review", "session"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    // accept, reject, relabel to `food`, skip, then an unknown key (help) and quit.
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"a r l\nfood\ns x q")
        .expect("keys");
    let o = child.wait_with_output().expect("wait");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{out}\n{err}");
    assert!(out.contains("5 waiting for review"), "{out}");
    assert!(out.contains("[1/5]") && out.contains("[5/5]") && out.contains("skip · q quit"));
    assert!(
        out.contains("Accepted 1, relabelled 1, rejected 1, skipped 1; 2 still waiting."),
        "{out}"
    );
    // One unlock in this process (the env fallback warns once per unlock; the owner
    // connection reuses the running daemon).
    assert!(
        err.matches("using TABELION_PASSPHRASE").count() <= 2,
        "one unlock for the batch, not one per item: {err}"
    );
    assert!(e.ok(&["review", "list"]).contains("2 waiting"));
    let listed = e.ok(&["list", "--labels", "food"]);
    assert!(
        listed.lines().count() >= 2,
        "relabelled one is food: {listed}"
    );
    // Off a terminal, bare `review` is still the table.
    assert!(e.ok(&["review"]).contains("2 waiting"));
    e.fails(&["review", "session", "extra"], 2);
}
