//! SPEC-05b acceptance on the synthetic v2 export (`fixtures/import/claude_v2`, written by its
//! `make_fixture.py`), with the heuristic extractor (no model, as in CI).

use std::path::PathBuf;

use tabelion_core::import::attribution::{detect, Group};
use tabelion_core::import::extract2::{Extractor, HeuristicExtractor};
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::{jaccard, normalize, read_any, Labeler, Layout};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import/claude_v2")
}

struct Read {
    layout: Layout,
    memories: Vec<(String, String)>,
    conversations: Vec<tabelion_core::import::Conversation>,
}

fn read(path: PathBuf, conversations: bool) -> Read {
    let mut memories = Vec::new();
    let mut convs = Vec::new();
    let r = read_any(
        &path,
        None,
        conversations,
        |_, c, v2| {
            assert!(v2);
            convs.push(c);
            Ok(())
        },
        |m| {
            memories.push((m.id, m.prose));
            Ok(())
        },
    )
    .expect("read");
    Read {
        layout: r.layout,
        memories,
        conversations: convs,
    }
}

#[test]
fn every_layout_reads_the_same_parts() {
    for p in [
        dir().join("export/manifest.json"),
        dir().join("export"),
        dir().join("claude_v2_export.zip"),
    ] {
        let r = read(p.clone(), true);
        let Layout::V2(st) = &r.layout else {
            panic!("{p:?} not v2")
        };
        assert_eq!(
            (st.parts, st.opened, st.missing),
            (8, 3, 0),
            "{p:?}: {st:?}"
        );
        assert_eq!(st.memory_files, 1);
        assert_eq!(st.conversations, 5, "two parts, both entry forms");
        assert_eq!(r.memories[0].0, "7f3c1a2e-5b6d-4e8f-9a01-23456789abcd");
        let all: String = r
            .conversations
            .iter()
            .flat_map(|c| c.messages.iter().map(|m| m.text.clone()))
            .collect();
        assert!(!all.contains("Secret Corp"), "other parts are never read");
    }
    // Conversations are secondary: not read unless asked.
    let r = read(dir().join("export"), false);
    assert!(r.conversations.is_empty());
    let Layout::V2(st) = r.layout else { panic!() };
    assert_eq!((st.opened, st.conversations), (1, 0));
    // A single part zip works too.
    let r = read(dir().join("export/memories-000.zip"), false);
    assert_eq!(r.memories.len(), 1);
}

#[test]
fn memories_facts_are_found_and_labelled_except_the_allowed_lines() {
    let expected: Vec<String> =
        serde_json::from_slice(&std::fs::read(dir().join("expected_memories.json")).expect("e"))
            .expect("json");
    let r = read(dir().join("export"), false);
    let facts = HeuristicExtractor
        .split_memories(&r.memories[0].1)
        .expect("split");
    let labelled: Vec<(String, usize)> = facts
        .iter()
        .map(|f| (normalize(&f.text), SensitiveLabeler.suggest(&f.text).len()))
        .collect();
    let mut missed = Vec::new();
    let mut unlabelled = Vec::new();
    for e in &expected {
        let n = normalize(e);
        match labelled
            .iter()
            .find(|(t, _)| t == &n || jaccard(t, &n) >= 0.8)
        {
            None => missed.push(e.as_str()),
            Some((_, 0)) => unlabelled.push(e.as_str()),
            Some(_) => {}
        }
    }
    // SPEC-08 §4: a fact no rule can label stays unlabelled (owner-only, fail closed). Exactly
    // these may; any other unlabelled line is a regression.
    const MAY_STAY_UNLABELLED: &[&str] = &[
        // Training needs a sport cue in the same fact; this one's is in its sibling clause.
        "Alex trains on Tuesday mornings",
        // No canonical label covers languages spoken (unlabelled before SPEC-08 too).
        "Alex speaks Spanish, Basque and English",
    ];
    assert_eq!(
        unlabelled, MAY_STAY_UNLABELLED,
        "unlabelled lines differ from the allowed set"
    );
    let found = expected.len() - missed.len();
    println!("{found}/{} found; missed: {missed:?}", expected.len());
    assert!(
        found * 10 >= expected.len() * 9,
        "{found}/{} found; missed: {missed:?}\nfacts: {:#?}",
        expected.len(),
        facts.iter().map(|f| &f.text).collect::<Vec<_>>()
    );
    // Sensitive facts are flagged.
    let label_of = |needle: &str| {
        facts
            .iter()
            .find(|f| f.text.contains(needle))
            .map(|f| SensitiveLabeler.suggest(&f.text))
            .unwrap_or_default()
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(label_of("penicillin").contains(&"health".into()));
    assert!(label_of("mortgage").contains(&"finance".into()));
    assert!(label_of("daughter").contains(&"family".into()));
    assert!(label_of("@example.com").contains(&"pii".into()));
    assert!(label_of("+34").contains(&"pii".into()));
}

#[test]
fn the_mixed_person_conversation_is_flagged_and_noise_is_excluded() {
    let r = read(dir().join("export"), true);
    let mem_facts: Vec<String> = HeuristicExtractor
        .split_memories(&r.memories[0].1)
        .expect("split")
        .into_iter()
        .map(|f| f.text)
        .collect();
    let conv_facts: Vec<(String, Vec<String>)> = r
        .conversations
        .iter()
        .map(|c| {
            (
                c.id.clone(),
                HeuristicExtractor
                    .conversation_facts(c)
                    .expect("facts")
                    .into_iter()
                    .map(|f| f.text)
                    .collect(),
            )
        })
        .collect();
    let texts: Vec<&str> = conv_facts
        .iter()
        .flat_map(|(_, f)| f.iter().map(String::as_str))
        .collect();
    // Transient, openers, drafted and role-played text give nothing.
    for bad in [
        "uploading",
        "concern",
        "squats",
        "slept",
        "goal",
        "tenant",
        "rent",
        "pirate",
        "cook",
    ] {
        assert!(
            !texts.iter().any(|t| t.to_lowercase().contains(bad)),
            "{bad}: {texts:?}"
        );
    }
    assert!(texts.contains(&"I work at Acme Robotics"));
    assert!(texts.contains(&"I prefer dark mode in every editor"));
    let mut groups = vec![Group {
        origin: format!("memories/{}", r.memories[0].0),
        is_memories: true,
        facts: mem_facts.iter().map(String::as_str).collect(),
    }];
    for (id, f) in &conv_facts {
        groups.push(Group {
            origin: id.clone(),
            is_memories: false,
            facts: f.iter().map(String::as_str).collect(),
        });
    }
    let flags = detect(&groups);
    assert_eq!(
        flags.iter().map(|f| f.origin.as_str()).collect::<Vec<_>>(),
        ["c0000004-0000-4000-8000-000000000004"],
        "{flags:?}"
    );
    assert!(
        flags[0]
            .reasons
            .iter()
            .any(|r| r.contains("nurse") && r.contains("engineer")),
        "{flags:?}"
    );
}

/// SPEC-05b review: a part with an unexpected name is reported and still opened (memories
/// entries; conversations with the flag); one that isn't a zip is skipped, not fatal.
#[test]
fn unexpected_part_names_are_warned_and_opened() {
    let tmp = tempfile::tempdir().expect("tmp");
    let src = dir().join("export");
    std::fs::copy(
        src.join("memories-000.zip"),
        tmp.path().join("mystery-part.zip"),
    )
    .expect("cp");
    std::fs::copy(
        src.join("conversations-001.zip"),
        tmp.path().join("chats_2026.zip"),
    )
    .expect("cp");
    std::fs::write(tmp.path().join("garbage.zip"), b"not a zip").expect("w");
    let manifest = serde_json::json!({
        "instructions": "x", "created_at": "2026-11-05T00:00:00Z", "total_files": 3,
        "data_files": [
            {"batch_index": 0, "export_url": "https://example.invalid/a", "category": "memories", "part": 0, "filename": "mystery-part.zip"},
            {"batch_index": 1, "export_url": "https://example.invalid/b", "category": "conversations", "part": 0, "filename": "chats_2026.zip"},
            {"batch_index": 2, "export_url": "https://example.invalid/c", "category": "other", "part": 0, "filename": "garbage.zip"}
        ]
    });
    let m = tmp.path().join("manifest.json");
    std::fs::write(&m, manifest.to_string()).expect("w");

    let r = read(m.clone(), false);
    let Layout::V2(st) = &r.layout else {
        panic!("not v2")
    };
    assert_eq!(r.memories.len(), 1, "memories found in an oddly named part");
    assert!(
        r.conversations.is_empty(),
        "no conversations without the flag"
    );
    assert_eq!(st.unexpected.len(), 3, "{st:?}");
    assert!(st.unexpected.contains(&"mystery-part.zip".to_owned()));
    assert_eq!(st.unreadable, 1);

    let r = read(m, true);
    assert_eq!(
        r.conversations.len(),
        2,
        "with the flag, its conversations too"
    );
}
