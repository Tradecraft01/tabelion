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
    let out = e.ok(&["import", &fixture("chatgpt_export.zip"), "--conversations"]);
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
    let out = e.ok(&["review", "accept", &tea, "--labels", "preferences"]);
    assert!(out.contains("(preferences)"), "{out}");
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
        "--conversations",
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
        "--conversations",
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

/// SPEC-05b review: by default a v1 export gives only its memory section; conversations are
/// not read.
#[test]
fn v1_default_is_the_memory_section_only() {
    let e = Env::new();
    e.init();
    let out = e.ok(&["import", &fixture("chatgpt_export.zip")]);
    assert!(
        out.contains("Read a ChatGPT export: 3 saved memories.")
            && out.contains("Conversations were not read"),
        "{out}"
    );
    assert!(out.contains("3 candidate memories proposed"), "{out}");
    let r = e.ok(&["review", "list"]);
    assert!(r.contains("3 waiting"), "{r}");
    assert!(
        !r.contains("I prefer green tea"),
        "a conversation sentence: {r}"
    );
}

#[test]
fn claude_import_and_bad_files() {
    let e = Env::new();
    e.init();
    // v1 conversations are read only with --conversations (SPEC-05b review); a v1 Claude
    // export has no memory section, so by default nothing is read.
    let out = e.ok(&["import", &fixture("claude_conversations.json")]);
    assert!(
        out.contains("Read a Claude export: no saved memories.")
            && out.contains("Conversations were not read")
            && out.contains("nothing was added"),
        "{out}"
    );
    let out = e.ok(&[
        "import",
        &fixture("claude_conversations.json"),
        "--conversations",
    ]);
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
    e.ok(&[
        "import",
        &fixture("claude_conversations.json"),
        "--conversations",
    ]);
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

fn v2(p: &str) -> String {
    fixture(&format!("claude_v2/{p}"))
}

fn pending_texts(e: &Env) -> String {
    e.ok(&["review", "list"])
}

/// SPEC-05b acceptance through the CLI: memories first, conversations only when asked, the
/// mixed-person conversation held back or dropped, never in the owner's space.
#[test]
fn import_v2_memories_attribution_and_sensitivity() {
    let e = Env::new();
    e.init();
    // auto with no model answering: the heuristic, and no note about models (SPEC-09 §7b).
    let o = e
        .cmd()
        .args(["import", &v2("export/manifest.json")])
        .env("TABELION_OLLAMA_URL", "http://127.0.0.1:9")
        .output()
        .expect("run");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{out}\n{err}");
    assert!(
        out.contains("Read a Claude export: 8 parts (1 opened, 7 not read), 1 memories file."),
        "{out}"
    );
    assert!(out.contains("Conversations were not read"), "{out}");
    assert!(out.contains("Extractor: heuristic_v1."), "{out}");
    assert!(
        !err.contains("local model") && !out.contains("local model"),
        "a model is mentioned only when asked for: {out}\n{err}"
    );
    assert!(
        out.contains("19 candidate memories proposed")
            && out.contains("about Jordan, who has a job of their own"),
        "{out}"
    );
    assert!(
        out.contains("Sensitive: ") && out.contains("pii") && out.contains("health"),
        "{out}"
    );
    let r = pending_texts(&e);
    assert!(
        r.contains("import:claude:memories") && r.contains("19 waiting"),
        "{r}"
    );
    assert!(!r.contains("Secret Corp"));
    let by = e.ok(&["review", "list", "--by-label"]);
    let first = by.lines().nth(1).unwrap_or_default();
    assert!(
        first.starts_with("pii"),
        "most sensitive group first:\n{by}"
    );
    let penicillin = id_of(&r, "penicillin");
    assert!(e
        .ok(&["show", &penicillin])
        .contains("memories_v1/heuristic_v1"));

    // With conversations: the mixed-person one is held back (off a terminal).
    let out = e.ok(&[
        "import",
        &v2("export"),
        "--conversations",
        "--extractor",
        "heuristic",
    ]);
    assert!(out.contains("5 conversations"), "{out}");
    assert!(
        out.contains("held back") && out.contains("possibly more than one person"),
        "{out}"
    );
    assert!(out.contains("c0000004") && out.contains("nurse"), "{out}");
    assert!(
        out.contains("2 candidate memories proposed"),
        "the owner's two: {out}"
    );
    let r = pending_texts(&e);
    assert!(
        r.contains("I work at Acme Robotics") && r.contains("dark mode"),
        "{r}"
    );
    for absent in [
        "I'm a nurse",
        "tea to coffee",
        "Getxo",
        "uploading",
        "pirate",
        "tenant",
        "squats",
    ] {
        assert!(
            !r.contains(absent),
            "{absent} must not be in the owner's space:\n{r}"
        );
    }
    // Tagged as another person: dropped, named in the summary, still not in the space.
    let out = e.ok(&[
        "import",
        &v2("claude_v2_export.zip"),
        "--conversations",
        "--extractor",
        "heuristic",
        "--tag",
        "c0000004=other:Jordan",
        "--tag",
        "memories/7f3c1a2e-5b6d-4e8f-9a01-23456789abcd#about:jordan=other:Jordan",
    ]);
    assert!(
        out.contains("Not yours, so not imported: 4 about Jordan"),
        "{out}"
    );
    assert!(!out.contains("held back"), "{out}");
    let r = pending_texts(&e);
    assert!(
        !r.contains("I'm a nurse") && !r.contains("tea to coffee"),
        "{r}"
    );
    // The decision is remembered: importing again drops it without asking or holding back,
    // and the summary still names whose it is.
    let out = e.ok(&[
        "import",
        &v2("export"),
        "--conversations",
        "--extractor",
        "heuristic",
    ]);
    assert!(
        out.contains("Not yours, so not imported: 4 about Jordan")
            && !out.contains("held back")
            && out.contains("decided in an earlier import"),
        "{out}"
    );
    assert!(!pending_texts(&e).contains("I'm a nurse"));
    // Cleared: asked (held back) again.
    e.fails(&["review", "clear-attribution"], 1); // needs --yes off a TTY
    assert!(e
        .ok(&["review", "clear-attribution", "--yes"])
        .contains("Cleared 2 attribution"));
    let out = e.ok(&[
        "import",
        &v2("export"),
        "--conversations",
        "--extractor",
        "heuristic",
    ]);
    assert!(
        out.contains("held back") && !out.contains("Not yours"),
        "{out}"
    );
    e.fails(
        &[
            "import",
            &v2("export"),
            "--conversations",
            "--extractor",
            "heuristic",
            "--tag",
            "zzzz=me",
        ],
        2,
    );
    e.fails(&["import", &v2("export"), "--tag", "c0000004=boss"], 2);

    // Control: tagged as the owner, it is imported.
    let e2 = Env::new();
    e2.init();
    let out = e2.ok(&[
        "import",
        &v2("export"),
        "--conversations",
        "--extractor",
        "heuristic",
        "--tag",
        "c0000004=me",
    ]);
    // 25 less the partner's job in the memories file, which is asked about on its own.
    assert!(out.contains("24 candidate memories proposed"), "{out}");
    assert!(pending_texts(&e2).contains("tea to coffee"));
}

/// SPEC-05b §4: in review, `t` tags a proposal's whole conversation as someone else's and
/// rejects everything waiting from it.
#[test]
fn review_tags_a_conversation_as_someone_elses() {
    use std::io::Write as _;
    let e = Env::new();
    e.init();
    e.ok(&["import", &v2("export"), "--extractor", "heuristic"]);
    let mut child = e
        .cmd()
        .args(["review", "session"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"t o\nSam\ny")
        .expect("keys");
    let o = child.wait_with_output().expect("wait");
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("rejected: the conversation is Sam's"), "{out}");
    assert!(
        out.contains("rejected 19") && out.contains("0 still waiting"),
        "{out}"
    );
    assert!(e.ok(&["review", "list"]).contains("Nothing waiting"));
    // Remembered: a re-import (even after clearing rejections) drops the file as Sam's.
    e.ok(&["review", "clear-rejected", "--yes"]);
    let out = e.ok(&["import", &v2("export"), "--extractor", "heuristic"]);
    assert!(
        out.contains("Not yours, so not imported: 19 about Sam")
            && out.contains("0 candidate memories proposed"),
        "{out}"
    );
    // Bulk by group, non-interactive.
    e.ok(&["review", "clear-attribution", "--yes"]);
    e.ok(&["import", &v2("export"), "--extractor", "heuristic"]);
    e.fails(&["review", "reject-all", "--label", "pii"], 1);
    let out = e.ok(&["review", "reject-all", "--label", "pii", "--yes"]);
    assert!(out.starts_with("Rejected "), "{out}");
    assert!(!e
        .ok(&["review", "list", "--label", "pii"])
        .contains(" waiting."));
}

/// FRICTION 2026-11-10: a failed import says nothing of its own was added and how many older
/// candidates are waiting, instead of leaving them to look like this import's.
#[test]
fn a_failed_import_points_at_older_candidates() {
    let e = Env::new();
    e.init();
    e.ok(&["import", &v2("export"), "--extractor", "heuristic"]);
    let o = e
        .cmd()
        .args(["import", &v2("export"), "--extractor", "ollama"])
        .env("TABELION_OLLAMA_URL", "http://127.0.0.1:9")
        .output()
        .expect("run");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{out}\n{err}");
    assert!(
        out.contains("Nothing from this import was added. 19 older candidates are still waiting"),
        "{out}\n{err}"
    );
    assert!(err.contains("not reachable"), "{err}");
    assert!(!err.contains("zip:"), "not a zip problem: {err}");
}

/// A fake Ollama 0.6 on loopback: tags, version, and one fixed fact per generate request
/// (with Ollama's final token counts).
fn fake_ollama() -> String {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", l.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let mut got = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got);
                if let Some(h) = t.find("\r\n\r\n") {
                    let len: usize = t[..h]
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if got.len() >= h + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&got);
            let body = if req.starts_with("GET /api/tags") {
                json!({"models": [{"name": "llama3.2:latest"}]})
            } else if req.starts_with("GET /api/version") {
                json!({"version": "0.6.0"})
            } else {
                json!({"response": json!({"facts": [{"text": "Alex is vegetarian", "labels": ["health"]}]}).to_string(),
                       "done": true, "prompt_eval_count": 321, "eval_count": 24})
            }
            .to_string();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// `--verbose` reports per-request counts for comparing models (SPEC-08), never text.
#[test]
fn verbose_reports_token_counts_per_request() {
    let e = Env::new();
    e.init();
    let o = e
        .cmd()
        .args([
            "import",
            &v2("export"),
            "--extractor",
            "ollama",
            "--verbose",
        ])
        .env("TABELION_OLLAMA_URL", fake_ollama())
        .output()
        .expect("run");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{out}\n{err}");
    let lines: Vec<&str> = err.lines().filter(|l| l.starts_with("ollama ")).collect();
    assert_eq!(
        lines.len(),
        1,
        "the fixture's memories file (890 chars) is one chunk: {err}"
    );
    assert!(
        lines[0].contains("request 1/")
            && lines[0].contains("prompt 321 tokens, 24 tokens out (cap "),
        "{err}"
    );
    assert!(!err.contains("vegetarian"), "counts only, no text: {err}");
    assert!(
        out.contains("1 candidate memories proposed"),
        "merged, no duplicates: {out}"
    );
}

/// SPEC-08 §1, SPEC-09 §2: `--dry-run` lists every candidate under its triage group with its
/// labels and why, proposes nothing, writes no event and no ledger entry, and skips (and
/// counts) texts rejected before.
#[test]
fn dry_run_writes_nothing_and_counts_ignored_rejections() {
    let e = Env::new();
    e.init();
    let zip = v2("export/memories-000.zip");
    let ledger = ledger_now(&e);
    let out = e.ok(&["import", &zip, "--extractor", "heuristic", "--dry-run"]);
    assert!(out.contains("Alex is allergic to penicillin"), "{out}");
    assert!(
        out.contains("health←allergic"),
        "the term behind a label: {out}"
    );
    assert!(out.contains("pii←email"), "the detector behind pii: {out}");
    assert!(out.contains("Dry run: nothing was proposed"), "{out}");
    assert!(out.contains("Rejected before: 0"), "{out}");
    assert!(
        out.contains("→ protected label: health"),
        "why it is locked: {out}"
    );
    assert!(out.contains("Veto: rules."), "which veto ran: {out}");
    assert!(
        out.lines().any(|l| l.starts_with("locked ")
            && l.contains(", ready ")
            && l.contains(", ask ")
            && l.contains(", skipped ")),
        "the summary line: {out}"
    );
    assert!(e.ok(&["review", "list"]).contains("Nothing waiting"));
    assert_eq!(ledger_now(&e), ledger, "no ledger entry");

    // After a real import and one rejection: the rejected text is shown, counted and skipped;
    // everything else is an exact duplicate of a waiting proposal.
    e.ok(&["import", &zip, "--extractor", "heuristic"]);
    let id = id_of(&pending_texts(&e), "penicillin");
    e.ok(&["review", "reject", &id]);
    let waiting = pending_texts(&e);
    let ledger = ledger_now(&e);
    let out = e.ok(&["import", &zip, "--extractor", "heuristic", "--dry-run"]);
    assert!(out.contains("Alex is allergic to penicillin"), "{out}");
    assert!(out.contains("[rejected before: skipped]"), "{out}");
    assert!(out.contains("Rejected before: 1"), "{out}");
    assert!(out.contains("[duplicate of proposal "), "{out}");
    // Only the fact held back for attribution (about Jordan) is new: the veto locks it
    // ("hospital"), and a real import still asks about Jordan before proposing it.
    assert!(
        out.contains("locked 1, ready 0, ask 0, set aside 0, skipped 19"),
        "{out}"
    );
    assert!(out.contains("[asked about first: about Jordan"), "{out}");
    assert_eq!(pending_texts(&e), waiting);
    assert_eq!(ledger_now(&e), ledger, "no ledger entry");
}

/// The ledger as `ledger tail` shows it (or its "no ledger yet" refusal).
fn ledger_now(e: &Env) -> String {
    let o = e.out(&["ledger", "tail", "-n", "200"]);
    format!(
        "{:?}\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout)
    )
}

/// The synthetic memories fixture (SPEC-08) as a memories part zip in `dir`.
fn shape_zip(dir: &std::path::Path) -> String {
    fixture_zip(dir, "memories_shape_v1.json")
}

/// A memories fixture as `memories/shape.json` in a part zip in `dir`.
fn fixture_zip(dir: &std::path::Path, name: &str) -> String {
    use std::io::Write as _;
    let path = dir.join("memories-000.zip");
    let f = std::fs::File::create(&path).expect("create");
    let mut z = zip::ZipWriter::new(f);
    z.start_file(
        "memories/shape.json",
        zip::write::SimpleFileOptions::default(),
    )
    .expect("start");
    z.write_all(&std::fs::read(fixture(name)).expect("fixture"))
        .expect("write");
    z.finish().expect("finish");
    path.display().to_string()
}

/// SPEC-08 acceptance 3: in a memories file, facts about another person with a job of their
/// own (a shared account) go to the attribution path, never straight into the owner's space.
#[test]
fn another_persons_job_in_the_memories_file_is_asked_about() {
    let e = Env::new();
    e.init();
    let zip = shape_zip(&e.dir());
    let out = e.ok(&["import", &zip, "--extractor", "heuristic"]);
    assert!(
        out.contains("about Mikel, who has a job of their own"),
        "{out}"
    );
    assert!(
        out.contains("about Iñaki, who has a job of their own"),
        "{out}"
    );
    let r = pending_texts(&e);
    assert!(!r.contains("Mikel"), "held back, not proposed: {r}");
    let out = e.ok(&[
        "import",
        &zip,
        "--extractor",
        "heuristic",
        "--tag",
        "memories/shape#about:mikel=other:Mikel",
        "--tag",
        "memories/shape#about:inaki=me",
    ]);
    assert!(
        out.contains("Not yours, so not imported: 2 about Mikel"),
        "{out}"
    );
    let r = pending_texts(&e);
    assert!(!r.contains("Mikel") && r.contains("Iñaki works"), "{r}");
    // The grouping key's name never leaves the CLI as text (ADR-0018): not in the ledger, not in
    // the proposals' provenance (origin stays `memories/shape`), not in the daemon's log.
    let out = e.tmp.path().join("ledger.jsonl");
    e.ok(&["ledger", "export", "--out", &out.display().to_string()]);
    let ledger = std::fs::read_to_string(&out).expect("ledger");
    let log = std::fs::read_to_string(e.dir().join("daemon.log")).unwrap_or_default();
    for hay in [&ledger, &log] {
        let low = hay.to_lowercase();
        for name in ["mikel", "inaki", "iñaki", "#about", "about:"] {
            assert!(!low.contains(name), "{name}: {hay}");
        }
    }
    assert!(ledger.contains("attribution_set"), "{ledger}");
    let ina = r
        .lines()
        .find(|l| l.contains("Iñaki works"))
        .and_then(|l| l.split_whitespace().next())
        .expect("Iñaki's proposal");
    let show = e.ok(&["show", ina]);
    let origin = show
        .lines()
        .find(|l| l.trim_start().starts_with("origin"))
        .expect("origin line");
    assert!(origin.trim_end().ends_with("memories/shape"), "{show}");
}

/// SPEC-08 §5: a proposal that likely duplicates or conflicts with a memory is flagged with
/// that memory's id and listed last in its review group.
#[test]
fn likely_duplicates_and_conflicts_are_flagged_and_listed_last() {
    let e = Env::new();
    e.init();
    e.ok(&[
        "remember",
        "Nora goes to the gym four times a week",
        "--labels",
        "health",
    ]);
    let zip = shape_zip(&e.dir());
    let dry = e.ok(&["import", &zip, "--extractor", "heuristic", "--dry-run"]);
    assert!(dry.contains("[conflicts with accepted "), "{dry}");
    e.ok(&["import", &zip, "--extractor", "heuristic"]);
    let list = e.ok(&["review", "list", "--by-label"]);
    let health: Vec<&str> = list.lines().filter(|l| l.starts_with("health")).collect();
    let last = health.last().expect("health rows");
    assert!(
        last.contains("conflicts with") && last.contains("gym three times"),
        "{list}"
    );
    assert_eq!(
        health
            .iter()
            .filter(|l| l.contains("conflicts with"))
            .count(),
        1,
        "{list}"
    );
}

/// SPEC-08 review D, E: the document subject is treated as the owner (one line, never asked
/// about; --tag overrides), another named person with a job is asked about, every dropped line
/// is listed with its cause, and narrative is kept and marked.
#[test]
fn the_document_subject_is_you_and_every_drop_is_listed() {
    let e = Env::new();
    e.init();
    // A longer version of a short dated fact in the file is already accepted.
    e.ok(&[
        "remember",
        "Aitor joined the company in 2021 after five years at a consultancy in Bilbao",
        "--labels",
        "work",
    ]);
    let zip = fixture_zip(&e.dir(), "memories_shape_v2.json");
    let dry = e.ok(&["import", &zip, "--extractor", "heuristic", "--dry-run"]);
    assert!(dry.contains("Treating 'Aitor Zubia' as you"), "{dry}");
    // SPEC-08 review I: every sentence accounted for.
    assert!(
        dry.contains("30 sentences read, 30 accounted for."),
        "{dry}"
    );
    // SPEC-08 review M: a value in one fact and not the other is a likely duplicate.
    let short = dry
        .lines()
        .position(|l| l.trim_end().ends_with("Aitor joined the company in 2021"))
        .expect("short fact");
    let flags = dry.lines().nth(short + 1).unwrap_or_default();
    assert!(
        flags.contains("[likely duplicate of accepted") && !flags.contains("conflicts"),
        "{flags}"
    );
    let asked: Vec<&str> = dry
        .lines()
        .filter(|l| l.contains("[asked about first"))
        .collect();
    assert!(
        !asked.is_empty() && asked.iter().all(|l| l.contains("about Mikel")),
        "only the cousin is asked about: {dry}"
    );
    assert!(dry.contains("dropped before review"), "{dry}");
    assert!(
        dry.contains("[inside a kept sentence]  Mikel is Aitor's cousin"),
        "{dry}"
    );
    assert!(dry.contains("[narrative]"), "{dry}");
    let lines: Vec<&str> = dry.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("Sagrada Família on a trip"))
        .expect("Sagrada row");
    assert!(
        lines[at + 1].contains("travel") && !lines[at + 1].contains("family"),
        "a proper name gives no family label: {}",
        lines[at + 1]
    );
    // Overridden: not treated as you.
    let dry = e.ok(&[
        "import",
        &zip,
        "--extractor",
        "heuristic",
        "--dry-run",
        "--tag",
        "memories/shape=other:Aitor",
    ]);
    assert!(!dry.contains("Treating"), "{dry}");
    // A real import says it once, and proposes the subject's facts.
    let out = e.ok(&["import", &zip, "--extractor", "heuristic"]);
    assert_eq!(
        out.matches("Treating 'Aitor Zubia' as you").count(),
        1,
        "{out}"
    );
    assert!(pending_texts(&e).contains("Aitor drinks green tea"));
}

/// SPEC-09 §7: "Treating '<Name>' as you" stores the name, and a save by an agent that says
/// "<Name> …" is then the owner's (accepted), while another named person waits for review.
#[test]
fn the_imported_subject_becomes_the_owners_name_at_the_door() {
    let e = Env::new();
    e.init();
    let zip = fixture_zip(&e.dir(), "memories_shape_v2.json");
    let out = e.ok(&["import", &zip, "--extractor", "heuristic"]);
    assert!(
        out.contains("Saved 'Aitor Zubia' as one of your names"),
        "{out}"
    );
    assert!(e.ok(&["me"]).contains("'Aitor Zubia'"));
    // A second import adds nothing.
    let out = e.ok(&["import", &zip, "--extractor", "heuristic"]);
    assert!(!out.contains("Saved 'Aitor Zubia'"), "{out}");

    e.ok(&["agent", "add", "claude-desktop", "--print", "--save"]);
    let key = e
        .ok(&["agent", "rekey", "claude-desktop", "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key");
    let mut door = Client::spawn(e.cmd(), Some(("claude-desktop", &key)));
    let save = |door: &mut Client, t: &str| {
        door.call(
            "remember",
            serde_json::json!({"content": t, "provenance": {"derivation": "verbatim"}}),
        )["structuredContent"]["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        save(&mut door, "Aitor prefers aisle seats on long flights"),
        "accepted"
    );
    assert_eq!(
        save(&mut door, "I cook a vegetarian dinner on Fridays"),
        "accepted"
    );
    assert_eq!(
        save(&mut door, "Laura cooks pasta every Sunday evening"),
        "proposed",
        "another person's fact waits for the owner"
    );
    door.close();
    let list = e.ok(&["list"]);
    assert!(
        list.contains("Aitor cooks a vegetarian dinner on Fridays"),
        "normalised: {list}"
    );
}

/// SPEC-09 §3 (`--quick`, the wizard's engine): Locked and Ready are accepted with no
/// question, nothing sensitive is Ready, Ask and set-aside facts wait, the choice is one ledger
/// entry, and a fact repairing an older fact's subject replaces it (§7b.1).
#[test]
fn quick_setup_places_without_homework() {
    let e = Env::new();
    e.init();
    e.ok(&[
        "remember",
        "He works mostly in Python and dbt, and he reviews the team's pull requests every morning",
        "--labels",
        "work",
    ]);
    let zip = fixture_zip(&e.dir(), "memories_shape_v2.json");
    let out = e.ok(&[
        "import",
        &zip,
        "--extractor",
        "heuristic",
        "--quick",
        "--json",
    ]);
    let last = out.lines().last().expect("json line");
    let j: serde_json::Value = serde_json::from_str(last).expect("json");
    let q = &j["quick"];
    let n = |k: &str| q["counts"][k].as_u64().expect("count");
    assert_eq!(
        (n("locked"), n("ready"), n("ask"), n("set_aside")),
        (10, 9, 6, 4),
        "{last}"
    );
    assert!(n("ask") <= 6, "at most a handful of questions");
    assert_eq!(j["held"], 1, "Mikel's job waits for attribution");
    assert_eq!(j["treated_as_you"][0], "Aitor Zubia");
    let protected = |f: &serde_json::Value| {
        f["labels"]
            .as_array()
            .expect("labels")
            .iter()
            .any(|l| tabelion_core::vocabulary::is_protected(l.as_str().expect("label")))
    };
    for f in q["ready"].as_array().expect("ready") {
        assert!(!protected(f), "nothing sensitive is ready: {f}");
    }
    for f in q["locked"].as_array().expect("locked") {
        assert!(protected(f), "{f}");
    }
    let update = q["ask"]
        .as_array()
        .expect("ask")
        .iter()
        .find(|f| f["flag"] == "update")
        .expect("the promotion is asked about");
    assert_eq!(update["suggest"], "replace");
    assert!(update["other"]["id"].is_string());
    assert!(
        j["summary"]
            .as_str()
            .expect("summary")
            .contains("4 summaries of past chats set aside"),
        "{j}"
    );
    assert_eq!(q["replaced"], 1, "{last}");

    // Accepted: what Tabelion placed, and the repaired subject in place of "He …".
    let list = e.ok(&["list"]);
    assert!(list.contains("Aitor works mostly in Python"), "{list}");
    assert!(!list.contains("He works mostly in Python"), "{list}");
    assert!(list.contains("Aitor drinks green tea"), "{list}");
    let waiting = e.ok(&["review", "list"]);
    assert!(
        waiting.contains("promoted to Lead Data Engineer"),
        "{waiting}"
    );
    let ledger = ledger_now(&e);
    assert_eq!(ledger.matches("quick_setup").count(), 1, "{ledger}");

    // Again: nothing new; every fact is already held.
    let out = e.ok(&[
        "import",
        &zip,
        "--extractor",
        "heuristic",
        "--quick",
        "--json",
    ]);
    let j: serde_json::Value =
        serde_json::from_str(out.lines().last().expect("line")).expect("json");
    let c = &j["quick"]["counts"];
    assert_eq!(
        (c["locked"].as_u64(), c["ready"].as_u64(), c["ask"].as_u64()),
        (Some(0), Some(0), Some(0)),
        "{j}"
    );
    assert!(e.out(&["import", &zip, "--json"]).status.code() == Some(2));
}

/// The fixture folder `dir_name` zipped as `name` in `dir` (paths kept).
fn folder_zip(dir: &std::path::Path, dir_name: &str, name: &str) -> String {
    use std::io::Write as _;
    let root = std::path::PathBuf::from(fixture(dir_name));
    let path = dir.join(name);
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).expect("create"));
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).expect("dir") {
            let p = e.expect("entry").path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(&root).expect("rel").display().to_string();
            z.start_file(
                format!("memory-export/{rel}"),
                zip::write::SimpleFileOptions::default(),
            )
            .expect("start");
            z.write_all(&std::fs::read(&p).expect("read"))
                .expect("write");
        }
    }
    z.finish().expect("finish");
    path.display().to_string()
}

/// Owner's review of phase 1: Claude's Markdown memory export. Each bullet is one fact,
/// verbatim; summaries are not; path and title hint labels; protected detectors still run.
#[test]
fn claude_markdown_memory_export() {
    let e = Env::new();
    e.init();
    let zip = folder_zip(&e.dir(), "markdown_export", "memory-export.zip");
    let out = e.ok(&["import", &zip, "--dry-run"]);
    assert!(
        out.contains("Read a Claude memory export (Markdown): 7 files, 14 facts."),
        "{out}"
    );
    assert!(!out.contains("This summary is not a fact"), "{out}");
    assert!(!out.contains("Aitor's younger sister."), "{out}");
    let line = |needle: &str| -> String {
        let lines: Vec<&str> = out.lines().collect();
        let i = lines
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {out}"));
        format!("{}\n{}", lines[i], lines.get(i + 1).copied().unwrap_or(""))
    };
    for (bullet, label) in [
        ("Tiene una hipoteca con Kutxabank", "finance"),
        ("Ahorra el 20% de su sueldo", "finance"),
        ("Takes ibuprofen only when", "health"),
        ("Ane es la hermana pequeña de Aitor", "family"),
        ("Ane runs a bike workshop", "contact"),
        ("Owns the nightly ingestion jobs", "work"),
        ("Txori lets climbers book a slot", "projects"),
        ("El dominio se pagó con la cuenta", "pii"),
        ("Prefers short answers with the code first", "preferences"),
    ] {
        let l = line(bullet);
        assert!(l.contains(label), "{bullet} → {label}: {l}");
    }
    // Quick setup: nothing protected is ready.
    let out = e.ok(&["import", &zip, "--quick", "--json"]);
    let j: serde_json::Value =
        serde_json::from_str(out.lines().last().expect("line")).expect("json");
    for f in j["quick"]["ready"].as_array().expect("ready") {
        assert!(
            !f["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .any(|l| { tabelion_core::vocabulary::is_protected(l.as_str().expect("label")) }),
            "{f}"
        );
    }
    let c = &j["quick"]["counts"];
    let placed = ["locked", "ready", "ask", "set_aside"]
        .iter()
        .map(|k| c[k].as_u64().expect("n"))
        .sum::<u64>();
    assert_eq!(placed + c["skipped"].as_u64().expect("n"), 14, "{j}");
}

/// SPEC-09 §8b.4: `--quick --json` lists the sources it held back ("Whose is this?" in the
/// app); once decided, the next import places or drops them and lists none.
#[test]
fn quick_json_lists_sources_to_decide() {
    let e = Env::new();
    e.init();
    let zip = fixture_zip(&e.dir(), "memories_shape_v2.json");
    let run = |extra: &[&str]| -> serde_json::Value {
        let mut a = vec![
            "import",
            zip.as_str(),
            "--extractor",
            "heuristic",
            "--quick",
            "--json",
        ];
        a.extend_from_slice(extra);
        let out = e.ok(&a);
        serde_json::from_str(out.lines().last().expect("line")).expect("json")
    };
    let j = run(&[]);
    let w = j["whose"].as_array().expect("whose");
    assert_eq!(w.len(), 1, "{j}");
    assert_eq!(w[0]["origin"], "memories/shape#about:mikel");
    assert_eq!(w[0]["count"], 1);
    assert!(w[0]["facts"][0].as_str().expect("fact").contains("Mikel"));
    assert!(w[0]["reasons"][0].as_str().expect("why").contains("Mikel"));
    let j = run(&["--tag", "memories/shape#about:mikel=other:Mikel"]);
    assert_eq!(j["whose"].as_array().expect("whose").len(), 0, "{j}");
    assert_eq!(j["held"], 0);
}
