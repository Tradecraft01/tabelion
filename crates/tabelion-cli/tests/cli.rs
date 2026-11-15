//! SPEC-06 acceptance: every command driven through the real binary, in an isolated HOME.

mod common;

use common::{installed_agent, Client, Env};
use serde_json::{json, Value};

fn id_in_first_row(table: &str) -> String {
    table
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().next())
        .expect("first row id")
        .to_owned()
}

// ---- §3 help and errors ----

#[test]
fn help_goes_to_stdout_and_exits_zero() {
    let e = Env::new();
    for args in [
        &[][..],
        &["--help"],
        &["-h"],
        &["help"],
        &["grant", "--help"],
    ] {
        let o = e.out(args);
        assert_eq!(o.status.code(), Some(0), "{args:?}");
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(out.contains("tabelion init") && out.contains("tabelion doctor"));
        assert!(o.stderr.is_empty(), "{args:?}: nothing on stderr");
    }
}

#[test]
fn errors_are_one_actionable_line() {
    let e = Env::new();
    let err = e.fails(&["frobnicate"], 2);
    assert!(err.contains("unknown command") && err.contains("--help"));
    let err = e.fails(&["list", "--label", "food"], 2);
    assert!(err.contains("--label"), "typos are not ignored: {err}");
    let err = e.fails(&["list"], 1);
    assert!(err.contains("tabelion init"), "points at the fix: {err}");
    e.init();
    e.fails(&["init"], 1);
    let err = e.fails(&["remember", "no labels"], 2);
    assert!(err.contains("--labels"));
    let err = e.fails(&["remember", "two", "words", "--labels", "x"], 2);
    assert!(err.contains("quote"), "{err}");
    let err = e.fails(&["grant", "ghost", "--labels", "x", "--read"], 1);
    assert!(err.contains("tabelion agents"));
    e.fails(
        &["grant", "x", "--labels", "x", "--read", "--ttl", "soon"],
        2,
    );
    e.fails(&["grant", "x", "--labels", "x", "--read", "--ttl", "-5"], 2);
    e.fails(&["show", "zz"], 2);
    e.fails(&["ledger"], 2);
}

#[test]
fn init_refuses_a_short_passphrase_from_stdin() {
    let e = Env::new();
    let mut c = e.cmd();
    c.env_remove("TABELION_PASSPHRASE")
        .arg("init")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().expect("spawn");
    use std::io::Write;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"short\n")
        .expect("write");
    let o = child.wait_with_output().expect("wait");
    assert_eq!(o.status.code(), Some(1));
    assert!(!e.dir().join("keyfile.json").exists());
}

// ---- §1 visibility ----

#[test]
fn list_show_forget() {
    let e = Env::new();
    e.init();
    assert!(e.ok(&["list"]).contains("No memories yet"));
    e.ok(&[
        "remember",
        "Prefers green tea in the morning",
        "--labels",
        "food",
    ]);
    let long = "x".repeat(100);
    e.ok(&["remember", &long, "--labels", "food,notes"]);
    e.ok(&["remember", "Allergic to penicillin", "--labels", "health"]);

    let all = e.ok(&["list"]);
    assert!(all.starts_with("ID"), "{all}");
    assert_eq!(all.lines().count(), 4, "{all}");
    assert!(all.contains("manual") && all.contains("Prefers green tea"));
    assert!(
        all.contains(&format!("{}…", "x".repeat(59))) && !all.contains(&"x".repeat(61)),
        "text cut at 60 characters"
    );
    let food = e.ok(&["list", "--labels", "food"]);
    assert_eq!(food.lines().count(), 3);
    assert!(!food.contains("penicillin"));
    let both = e.ok(&["list", "--labels", "food,notes"]);
    assert_eq!(both.lines().count(), 2);
    assert!(e.ok(&["list", "--pending"]).contains("Nothing is waiting"));

    let health = e.ok(&["list", "--labels", "health"]);
    let id = id_in_first_row(&health);
    assert_eq!(id.len(), 8);
    let shown = e.ok(&["show", &id[..5]]);
    assert!(shown.contains("Allergic to penicillin") && shown.contains("accepted"));
    assert!(shown.contains("readable by") && shown.contains("no agent"));

    let err = e.fails(&["forget", &id], 1);
    assert!(err.contains("--yes"), "no silent destruction: {err}");
    assert!(e.ok(&["forget", &id, "--yes"]).contains("Forgotten"));
    assert!(!e.ok(&["list"]).contains("penicillin"));
    let shown = e.ok(&["show", &id]);
    assert!(shown.contains("forgotten") && !shown.contains("penicillin"));
    e.fails(&["forget", &id, "--yes"], 1);
}

#[test]
fn agents_grants_revoke() {
    let e = Env::new();
    e.init();
    assert!(e.ok(&["agents"]).contains("No agents yet"));
    e.ok(&["agent", "add", "cursor", "--print"]);
    e.ok(&["agent", "add", "claude-desktop", "--print"]);
    e.fails(&["agent", "add", "cursor"], 1);
    let g = e.ok(&[
        "grant", "cursor", "--labels", "food", "--read", "--ttl", "3600", "--count", "5",
    ]);
    assert!(
        g.contains("cursor may read memories labelled food for 1h 0m"),
        "{g}"
    );
    let agents = e.ok(&["agents"]);
    assert!(
        agents.contains("cursor") && agents.contains("read food (59m left)"),
        "{agents}"
    );
    assert!(agents.contains("claude-desktop") && agents.contains("none"));

    let grants = e.ok(&["grants"]);
    assert!(grants.contains("0/5"), "calls used/limit: {grants}");
    assert!(e
        .ok(&["grants", "--agent", "claude-desktop"])
        .contains("No live grants"));
    let gid = id_in_first_row(&grants);
    assert!(e.ok(&["revoke", &gid]).contains("revoked"));
    assert!(e.ok(&["grants"]).contains("No live grants"));
    assert!(e.ok(&["grants", "--all"]).contains("revoked"));
    e.fails(&["revoke", &gid], 1);
}

// ---- §1 requests, approve/deny, against a running door ----

#[test]
fn requests_are_decided_from_the_cli_while_the_door_runs() {
    let e = Env::new();
    e.init();
    e.ok(&["remember", "Dentist: Dr Ruiz", "--labels", "contact"]);
    std::fs::create_dir_all(e.home().join(".cursor")).expect("cursor dir");
    e.ok(&["agent", "add", "cursor", "--install", "cursor"]);
    let (name, key) = installed_agent(&e.cursor_config());
    let mut door = Client::spawn(e.cmd(), Some((&name, &key)));

    let r = door.call("search_context", json!({"query": "dentist"}));
    assert_eq!(r["structuredContent"]["reason"], "no_grant");
    // A hostile reason with terminal escapes and a newline.
    let req = json!({"labels": ["contact"], "ops": {"read": true}, "ttl": 600,
                     "reason": "find\x1b[2J your\ndentist"});
    let r = door.call("request_grant", req.clone());
    assert_eq!(r["structuredContent"]["status"], "pending", "{r}");

    let listed = e.ok(&["requests"]);
    assert!(
        listed.contains("cursor") && listed.contains("contact"),
        "{listed}"
    );
    assert!(listed.contains("10m") && listed.contains("\"find\u{fffd}[2J your dentist\""));
    let rid = id_in_first_row(&listed);
    e.fails(&["approve", &rid, "--ttl", "601"], 1);
    let ok = e.ok(&["approve", &rid, "--ttl", "120"]);
    assert!(ok.contains("Approved") && ok.contains("2m"), "{ok}");
    assert!(e.ok(&["requests"]).contains("No grant requests waiting"));

    // Same door process, no restart: the grant is live.
    let r = door.call("search_context", json!({"query": "dentist"}));
    assert_eq!(r["structuredContent"]["count"], 1, "{r}");

    door.call(
        "request_grant",
        json!({"labels": ["health"], "ops": {"read": true}, "ttl": 600}),
    );
    let rid = id_in_first_row(&e.ok(&["requests"]));
    assert!(e.ok(&["deny", &rid]).contains("Denied"));
    let all = e.ok(&["requests", "--all"]);
    assert!(all.contains("approved") && all.contains("denied"), "{all}");
    e.fails(&["deny", &rid], 1);

    // An agent's own proposals show up for review.
    let r = door.call(
        "remember",
        json!({"content": "Likes oolong", "labels": ["contact"], "provenance": {"derivation": "verbatim"}}),
    );
    assert_eq!(r["isError"], true, "read-only grant: {r}");
    door.close();
}

#[test]
fn pending_lists_agent_proposals_and_forget_requests() {
    let e = Env::new();
    e.init();
    e.ok(&["remember", "Prefers green tea", "--labels", "food"]);
    e.ok(&["agent", "add", "cursor", "--print"]);
    e.ok(&["grant", "cursor", "--labels", "food", "--read", "--write"]);
    let key = e
        .ok(&["agent", "rekey", "cursor", "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key");
    let tea = id_in_first_row(&e.ok(&["list"]));
    let mut door = Client::spawn(e.cmd(), Some(("cursor", &key)));
    // Inferred: triaged to Ask, so it waits for review (SPEC-09 §7).
    let r = door.call(
        "remember",
        json!({"content": "I drink oolong tea every afternoon", "labels": ["food"], "provenance": {"derivation": "inferred"}}),
    );
    assert_eq!(r["structuredContent"]["status"], "proposed", "{r}");
    // About someone else: kept for the owner, locked (owner's review of phase 1).
    let r = door.call(
        "remember",
        json!({"content": "Laura drinks oolong tea every afternoon", "labels": ["food"], "provenance": {"derivation": "verbatim"}}),
    );
    assert_eq!(r["structuredContent"]["status"], "proposed", "{r}");
    let full_tea = e.ok(&["show", &tea]);
    let full_tea = full_tea
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().last())
        .expect("full id")
        .to_owned();
    let r = door.call("forget", json!({"memory_id": full_tea}));
    assert_eq!(r["structuredContent"]["status"], "forget_proposed", "{r}");
    door.close();

    let p = e.ok(&["list", "--pending"]);
    assert!(
        p.contains("door:cursor") && p.contains("new") && p.contains("I drink oolong"),
        "{p}"
    );
    assert!(
        p.contains("forget?") && p.contains("Prefers green tea"),
        "{p}"
    );
    assert!(e.ok(&["list"]).contains("3 waiting for your review"));
    assert!(e.ok(&["show", &tea]).contains("requested by cursor"));
    e.ok(&["forget", &tea, "--yes"]);
    assert!(!e.ok(&["list", "--pending"]).contains("green tea"));
}

// ---- §2 client install, §5 doctor ----

const EXISTING: &str = r#"{
  "globalShortcut": "Alt+Space",
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/Users/me/Desktop"]
    }
  },
  "zzz": [1, 2, {"keep": true}]
}
"#;

#[test]
fn install_doctor_uninstall_round_trip() {
    let e = Env::new();
    e.init();
    let cfg = e.claude_config();
    std::fs::create_dir_all(cfg.parent().expect("dir")).expect("claude dir");
    std::fs::write(&cfg, EXISTING).expect("existing config");

    let out = e.ok(&[
        "agent",
        "add",
        "claude-desktop",
        "--install",
        "claude-desktop",
    ]);
    assert!(
        out.contains("Installed into Claude Desktop") && out.contains("added"),
        "{out}"
    );
    assert!(out.contains(".bak"), "backup announced: {out}");
    let (name, key) = installed_agent(&cfg);
    assert_eq!(name, "claude-desktop");
    assert!(!out.contains(&key), "the key is written, never printed");
    let bak = std::fs::read_to_string(cfg.with_extension("json.bak")).expect("backup");
    assert_eq!(bak, EXISTING, "backup is the original, byte for byte");
    let merged = std::fs::read_to_string(&cfg).expect("merged");
    let v: Value = serde_json::from_str(&merged).expect("valid json");
    assert_eq!(v["globalShortcut"], "Alt+Space");
    assert_eq!(v["mcpServers"]["filesystem"]["command"], "npx");
    assert_eq!(v["zzz"][2]["keep"], true);
    assert!(
        merged.find("globalShortcut") < merged.find("mcpServers")
            && merged.find("filesystem") < merged.find("\"tabelion\"")
            && merged.find("\"tabelion\"") < merged.find("zzz"),
        "key order kept: {merged}"
    );
    assert!(!merged.contains("TABELION_PASSPHRASE"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg).expect("meta").permissions().mode();
        assert_eq!(mode & 0o077, 0, "config holding a key is owner-only");
    }

    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("All checks passed"), "{doc}");
    assert!(doc.contains("Claude Desktop: runs this tabelion as agent claude-desktop"));
    assert!(e.ok(&["agents"]).contains("Claude Desktop"));

    // A working door from the installed entry.
    let mut door = Client::spawn(e.cmd(), Some((&name, &key)));
    door.call("search_context", json!({"query": "x"}));
    door.close();

    let out = e.ok(&["uninstall", "claude-desktop"]);
    assert!(out.contains("restored"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&cfg).expect("restored"),
        EXISTING,
        "uninstall restores the original"
    );
    assert!(!cfg.with_extension("json.bak").exists());
    assert!(e
        .ok(&["uninstall", "claude-desktop"])
        .contains("not installed"));
    assert!(e.ok(&["doctor"]).contains("All checks passed"));
}

#[test]
fn install_into_fresh_config_rekey_and_mismatch() {
    let e = Env::new();
    e.init();
    // Client not installed: refused, nothing registered.
    let err = e.fails(&["agent", "add", "cursor", "--install", "cursor"], 1);
    assert!(err.contains("Cursor not found"), "{err}");
    assert!(e.ok(&["agents"]).contains("No agents yet"));
    e.fails(&["agent", "add", "cursor", "--install", "vscode"], 2);
    e.fails(
        &["agent", "add", "cursor", "--install", "cursor", "--print"],
        2,
    );

    std::fs::create_dir_all(e.home().join(".cursor")).expect("dir");
    let out = e.ok(&["agent", "add", "cursor", "--install", "cursor"]);
    assert!(
        !out.contains("Backup"),
        "no previous file, no backup: {out}"
    );
    let (_, old_key) = installed_agent(&e.cursor_config());

    // --print shows the entry and writes nothing.
    let before = std::fs::read_to_string(e.cursor_config()).expect("cfg");
    let printed = e.ok(&["agent", "add", "other", "--print"]);
    assert!(printed.contains("\"mcpServers\"") && printed.contains("\"--agent\""));
    assert_eq!(
        std::fs::read_to_string(e.cursor_config()).expect("cfg"),
        before
    );

    // Rekey: the config gets the new key; the old one no longer identifies.
    let out = e.ok(&["agent", "rekey", "cursor", "--install", "cursor"]);
    assert!(
        out.contains("replaced") && out.contains("previous key no longer works"),
        "{out}"
    );
    let (_, new_key) = installed_agent(&e.cursor_config());
    assert_ne!(old_key, new_key);
    let mut door = Client::spawn(e.cmd(), Some(("cursor", &old_key)));
    let r = door.call("search_context", json!({"query": "x"}));
    assert_eq!(r["structuredContent"]["reason"], "unknown_agent");
    door.close();
    assert!(e.ok(&["doctor"]).contains("All checks passed"));

    // A config whose key no longer matches is reported, with the fix.
    let broken = before.replace(&old_key, &"0".repeat(64));
    std::fs::write(e.cursor_config(), broken).expect("write");
    let o = e.out(&["doctor"]);
    assert_eq!(o.status.code(), Some(1));
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(
        s.contains("FAIL") && s.contains("tabelion agent rekey cursor --install cursor"),
        "{s}"
    );
    assert!(!s.contains(&"0".repeat(64)), "keys are never printed");

    // Uninstall a file we created: it is removed.
    let out = e.ok(&["uninstall", "cursor"]);
    assert!(out.contains("only held the Tabelion entry"), "{out}");
    assert!(!e.cursor_config().exists());
}

#[test]
fn doctor_reports_path_and_unlock_problems() {
    let e = Env::new();
    e.init();
    let o = e
        .cmd()
        .env("PATH", "/usr/bin:/bin")
        .arg("doctor")
        .output()
        .expect("run");
    assert_eq!(o.status.code(), Some(1));
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(
        s.contains("FAIL") && s.contains("not on PATH") && s.contains("export PATH="),
        "{s}"
    );
    assert!(s.contains(">> ~/.zshrc"), "{s}");
    let o = e
        .cmd()
        .env_remove("TABELION_PASSPHRASE")
        .arg("doctor")
        .output()
        .expect("run");
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stdout).contains("cannot open your data"));
}

#[test]
fn init_warns_when_not_on_path() {
    let e = Env::new();
    let o = e
        .cmd()
        .env("PATH", "/usr/bin:/bin")
        .arg("init")
        .output()
        .expect("run");
    assert!(o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("not on PATH") && err.contains("export PATH="),
        "{err}"
    );
}

// ---- §4 ledger ----

#[test]
fn ledger_export_verify_tail() {
    let e = Env::new();
    e.init();
    e.fails(&["ledger", "tail"], 1);
    e.ok(&["remember", "Prefers green tea", "--labels", "food"]);
    e.ok(&["agent", "add", "cursor", "--print"]);
    let key = e
        .ok(&["agent", "rekey", "cursor", "--print"])
        .lines()
        .skip_while(|l| !l.starts_with("Agent key for"))
        .nth(1)
        .map(|l| l.trim().to_owned())
        .expect("key");
    e.ok(&["grant", "cursor", "--labels", "food", "--read"]);
    let mut door = Client::spawn(e.cmd(), Some(("cursor", &key)));
    door.call("search_context", json!({"query": "tea"}));
    door.call(
        "search_context",
        json!({"query": "x", "labels": ["health"]}),
    );
    door.close();

    let out = e.dir().join("export.jsonl");
    let o = e
        .cmd()
        .args(["ledger", "export", "--out"])
        .arg(&out)
        .output()
        .expect("export");
    assert!(o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    let pk = err
        .lines()
        .find_map(|l| l.strip_prefix("pubkey "))
        .expect("pubkey on stderr");
    let pkfile = std::fs::read_to_string(e.dir().join("export.jsonl.pubkey")).expect("pubkey file");
    assert_eq!(pkfile.trim(), pk);
    let jsonl = std::fs::read_to_string(&out).expect("jsonl");
    assert_eq!(
        jsonl.lines().count(),
        6,
        "genesis + owner remember (2) + owner grant + 2 agent calls"
    );
    assert!(!jsonl.contains("green tea"));

    let path = out.display().to_string();
    assert!(e.ok(&["ledger", "verify", &path]).contains("OK: 6 entries"));
    assert!(e
        .ok(&["ledger", "verify"])
        .contains("OK: 6 entries in the stored ledger"));
    // CBOR export verifies too (key from the device when there is no .pubkey file).
    let cbor = e.dir().join("export.tlc");
    e.cmd()
        .args(["ledger", "export", "--format", "cbor", "--out"])
        .arg(&cbor)
        .output()
        .expect("cbor");
    std::fs::remove_file(e.dir().join("export.tlc.pubkey")).expect("rm");
    assert!(e
        .ok(&["ledger", "verify", &cbor.display().to_string()])
        .contains("OK: 6 entries"));

    // Tamper with one byte of the second entry: exit 1, exact entry named.
    let tampered = jsonl.replacen("\"seq\":1,\"ts\":", "\"seq\":1,\"ts\":1", 1);
    assert_ne!(tampered, jsonl);
    std::fs::write(&out, tampered).expect("write");
    let o = e.out(&["ledger", "verify", &path]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stdout).contains("INVALID"));

    let owner = e.ok(&["ledger", "tail"]);
    assert!(
        owner.contains("owner")
            && owner.contains("memory_accepted")
            && owner.contains("grant_issued"),
        "owner actions are in the record: {owner}"
    );
    let tail = e.ok(&["ledger", "tail", "-n", "2"]);
    let rows: Vec<&str> = tail.lines().collect();
    assert!(rows[0].starts_with("SEQ"));
    assert_eq!(rows.len(), 4, "header + 2 rows + footer: {tail}");
    assert!(
        rows[1].contains("cursor") && rows[1].contains("context_searched"),
        "{tail}"
    );
    assert!(rows[2].contains("access_denied"), "{tail}");
    assert!(!tail.contains("green tea") && !tail.contains("food"));
    e.fails(&["ledger", "tail", "-n", "zero"], 2);
}

#[test]
fn uninstall_restores_a_config_that_had_no_mcp_servers_and_keeps_later_edits() {
    let e = Env::new();
    e.init();
    std::fs::create_dir_all(e.home().join(".cursor")).expect("dir");
    let original = "{\n  \"theme\": \"dark\"\n}\n";
    std::fs::write(e.cursor_config(), original).expect("w");
    e.ok(&["agent", "add", "cursor", "--install", "cursor"]);
    assert!(e.ok(&["uninstall", "cursor"]).contains("restored"));
    assert_eq!(
        std::fs::read_to_string(e.cursor_config()).expect("r"),
        original
    );

    // A change made after install is kept; only our entry goes.
    e.ok(&["agent", "rekey", "cursor", "--install", "cursor"]);
    let mut v: Value =
        serde_json::from_str(&std::fs::read_to_string(e.cursor_config()).expect("r")).expect("j");
    v["theme"] = json!("light");
    std::fs::write(
        e.cursor_config(),
        serde_json::to_string_pretty(&v).expect("s"),
    )
    .expect("w");
    assert!(e
        .ok(&["uninstall", "cursor"])
        .contains("everything else kept"));
    let after: Value =
        serde_json::from_str(&std::fs::read_to_string(e.cursor_config()).expect("r")).expect("j");
    assert_eq!(after, json!({"theme": "light"}));
}

// ---- SPEC-09 §7: silent write-back ----

/// The save question is answered once at connect time: `--save` issues the save grant
/// (write only, every canonical label, 10 years, 6 a minute); without a terminal or a flag the
/// agent cannot save; `agent save` allows it later.
#[test]
fn saving_is_decided_once_when_the_agent_is_connected() {
    let e = Env::new();
    e.init();
    let out = e.ok(&["agent", "add", "claude-desktop", "--print", "--save"]);
    assert!(
        out.contains("claude-desktop may save what it learns about you"),
        "{out}"
    );
    let g = e.ok(&["grants", "--agent", "claude-desktop"]);
    assert!(
        g.contains("write") && g.contains("credentials") && g.contains("work"),
        "{g}"
    );
    assert!(!g.contains("read"), "write only: {g}");

    let out = e.ok(&["agent", "add", "cursor"]);
    assert!(out.contains("cursor cannot save facts"), "{out}");
    assert!(!e.ok(&["grants", "--agent", "cursor"]).contains("write"));
    let out = e.ok(&["agent", "save", "cursor"]);
    assert!(
        out.contains("cursor may save what it learns about you"),
        "{out}"
    );
    assert!(e.ok(&["grants", "--agent", "cursor"]).contains("write"));
    e.fails(&["agent", "add", "x", "--save", "--no-save"], 2);
}

#[test]
fn me_shows_sets_and_clears_the_owners_names() {
    let e = Env::new();
    e.init();
    assert!(e.ok(&["me"]).contains("No names stored"));
    let out = e.ok(&["me", "set", "Iker Pascual", "  Iker "]);
    assert!(out.contains("Your names: 'Iker Pascual', 'Iker'."), "{out}");
    assert!(e.ok(&["me"]).contains("'Iker Pascual'"));
    assert!(e.ok(&["me", "clear"]).contains("No names stored"));
    e.fails(&["me", "set"], 2);
}

/// SPEC-09 §11: connecting shows the instruction that makes the client ask Tabelion first;
/// Claude Code gets it in ~/.claude/CLAUDE.md only with consent, between markers that
/// `uninstall` removes, leaving the owner's own rules.
#[test]
fn the_setup_instruction_is_shown_and_written_for_claude_code_with_consent() {
    let e = Env::new();
    e.init();
    for d in ["Library/Application Support/Claude", ".config/Claude"] {
        std::fs::create_dir_all(e.home().join(d)).expect("client dir");
    }
    let out = e.ok(&[
        "agent",
        "add",
        "desk",
        "--install",
        "claude-desktop",
        "--no-save",
    ]);
    assert!(
        out.contains("call Tabelion's search_context first") && out.contains("Settings → Profile"),
        "{out}"
    );
    let rules = e.home().join(".claude/CLAUDE.md");
    std::fs::create_dir_all(rules.parent().expect("dir")).expect("mkdir");
    std::fs::write(&rules, "# Mine\n\nBe brief.\n").expect("write");
    // Off a terminal and without --rule, nothing is written.
    let out = e.ok(&[
        "agent",
        "add",
        "code",
        "--install",
        "claude-code",
        "--no-save",
    ]);
    assert!(out.contains("Not written"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&rules).expect("r"),
        "# Mine\n\nBe brief.\n"
    );
    let cfg = std::fs::read_to_string(e.home().join(".claude.json")).expect("claude.json");
    assert!(cfg.contains("\"tabelion\""), "{cfg}");
    let out = e.ok(&[
        "agent",
        "rekey",
        "code",
        "--install",
        "claude-code",
        "--rule",
    ]);
    assert!(out.contains("Added to"), "{out}");
    let t = std::fs::read_to_string(&rules).expect("r");
    assert!(
        t.starts_with("# Mine\n\nBe brief.\n") && t.contains("tabelion:begin"),
        "{t}"
    );
    let out = e.ok(&["uninstall", "claude-code"]);
    assert!(out.contains("Removed Tabelion's instruction"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&rules).expect("r"),
        "# Mine\n\nBe brief.\n"
    );
}

/// SPEC-09 §8: the app's first run sets up through `init --json` (one JSON line with the
/// recovery code); `rule` and `destroy` (§8b) for the app's connect step and uninstall.
#[test]
fn init_json_rule_and_destroy() {
    let e = Env::new();
    let out = e.ok(&["init", "--json"]);
    let j: serde_json::Value = serde_json::from_str(out.trim()).expect("one json line");
    assert_eq!(j["passphrase"], true);
    assert_eq!(
        j["recovery_code"]
            .as_str()
            .expect("words")
            .split_whitespace()
            .count(),
        12
    );
    assert!(e.dir().join("keyfile.json").is_file());
    // --keychain-only needs the Keychain, which tests turn off.
    let other = Env::new();
    other.fails(&["init", "--keychain-only"], 1);
    assert!(!other.dir().join("keyfile.json").exists());

    let rules = e.home().join(".claude/CLAUDE.md");
    assert!(e.ok(&["rule", "add", "claude-code"]).contains("added"));
    assert!(std::fs::read_to_string(&rules)
        .expect("r")
        .contains("search_context"));
    assert!(e.ok(&["rule", "remove", "claude-code"]).contains("removed"));
    e.fails(&["rule", "add", "cursor"], 1);

    e.fails(&["destroy"], 2);
    e.fails(&["destroy", "--confirm", "yes"], 2);
    assert!(e.dir().exists(), "nothing erased without the word");
    assert!(e
        .ok(&["destroy", "--confirm", "destroy"])
        .contains("Erased"));
    assert!(!e.dir().exists());
}

/// A client entry written by another binary (a `cargo install`ed CLI, an app since moved) is
/// pointed at the installed app's CLI: only `command` changes; the key, args, the other servers
/// and the pre-install backup stay. An entry for another home is not touched.
#[test]
fn repoint_moves_entries_to_the_apps_cli_and_keeps_everything_else() {
    let e = Env::new();
    e.init();
    let cfg = e.claude_config();
    std::fs::create_dir_all(cfg.parent().expect("dir")).expect("claude dir");
    std::fs::write(&cfg, EXISTING).expect("existing config");
    e.ok(&[
        "agent",
        "add",
        "claude-desktop",
        "--install",
        "claude-desktop",
        "--no-save",
    ]);
    let before: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg).expect("cfg")).expect("json");
    let bak = std::fs::read_to_string(cfg.with_extension("json.bak")).expect("backup");

    let app_cli = e
        .tmp
        .path()
        .join("Applications/Tabelion.app/Contents/MacOS/tabelion");
    std::fs::create_dir_all(app_cli.parent().expect("dir")).expect("app dir");
    std::fs::copy(env!("CARGO_BIN_EXE_tabelion"), &app_cli).expect("app cli");
    let repoint = |json: bool| {
        let mut c = e.cmd();
        c.env("TABELION_DOOR_BIN", &app_cli).arg("repoint");
        if json {
            c.arg("--json");
        }
        let o = c.output().expect("run");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).expect("utf8")
    };
    let out: Value = serde_json::from_str(repoint(true).trim()).expect("json out");
    assert_eq!(out["changed"][0]["client"], "claude-desktop", "{out}");
    assert_eq!(out["failed"], json!([]));

    let after: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg).expect("cfg")).expect("json");
    let (b, a) = (
        &before["mcpServers"]["tabelion"],
        &after["mcpServers"]["tabelion"],
    );
    assert_eq!(a["command"], app_cli.display().to_string());
    assert_eq!(a["args"], b["args"], "args unchanged");
    assert_eq!(a["env"], b["env"], "agent key unchanged");
    assert_eq!(
        after["mcpServers"]["filesystem"],
        before["mcpServers"]["filesystem"]
    );
    assert_eq!(after["globalShortcut"], "Alt+Space");
    assert_eq!(
        std::fs::read_to_string(cfg.with_extension("json.bak")).expect("backup"),
        bak,
        "the original stays the backup"
    );
    assert!(repoint(false).contains("already launches"), "idempotent");

    // The repointed door works: the config's command, with the test environment.
    let (name, key) = installed_agent(&cfg);
    let base = e.cmd();
    let mut c = std::process::Command::new(a["command"].as_str().expect("command"));
    c.env_clear().stdin(std::process::Stdio::null());
    for (k, v) in base.get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    let mut door = Client::spawn(c, Some((&name, &key)));
    door.call("search_context", json!({"query": "x"}));
    door.close();

    // Uninstall still restores the original.
    assert!(e.ok(&["uninstall", "claude-desktop"]).contains("restored"));
    assert_eq!(std::fs::read_to_string(&cfg).expect("restored"), EXISTING);

    // An entry for another home is not ours to change.
    let cursor = e.cursor_config();
    std::fs::create_dir_all(cursor.parent().expect("dir")).expect("cursor dir");
    let other = r#"{"mcpServers": {"tabelion": {"command": "/x/tabelion", "args": ["door", "--dir", "/elsewhere", "--agent", "a"]}}}"#;
    std::fs::write(&cursor, other).expect("w");
    repoint(true);
    assert_eq!(std::fs::read_to_string(&cursor).expect("r"), other);
}

/// doctor says when Tabelion is started at login by something besides its LaunchAgent (the
/// app leaves `login-twin` when that happens), from files only.
#[test]
fn doctor_reports_a_second_login_item() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let e = Env::new();
    e.init();
    assert!(e.ok(&["doctor"]).contains("start at login: off"));
    let agents = e.home().join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).expect("dir");
    std::fs::write(agents.join("org.tabelion.desktop.plist"), "<plist/>").expect("plist");
    let doc = e.ok(&["doctor"]);
    assert!(doc.contains("start at login: on"), "{doc}");
    std::fs::write(e.dir().join("login-twin"), "1").expect("marker");
    let doc = e.ok(&["doctor"]);
    assert!(
        doc.contains("also in macOS Login Items") && doc.contains("All checks passed"),
        "a warning, not a failure: {doc}"
    );
}
