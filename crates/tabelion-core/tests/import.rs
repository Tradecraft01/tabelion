//! SPEC-05 acceptance (core): synthetic exports → expected candidates; nothing searchable
//! until accepted; provenance on every accepted memory; 50 MB parses within budget.

mod common;

use std::path::PathBuf;

use common::*;
use tabelion_core::import::{self, extract, extract_memories, Candidate, KeywordLabeler, Source};
use tabelion_core::*;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/import")
        .join(name)
}

fn candidates(path: &str, source: Option<Source>) -> (Source, Vec<Candidate>, import::Stats) {
    let mut out = Vec::new();
    let (src, memories, stats) = import::read_export(&fixture(path), source, |src, c| {
        out.extend(extract(&c, src, &KeywordLabeler));
        Ok(())
    })
    .expect("read export");
    out.extend(extract_memories(&memories, src, &KeywordLabeler));
    (src, out, stats)
}

fn texts(c: &[Candidate]) -> Vec<&str> {
    c.iter().map(|c| c.text.as_str()).collect()
}

#[test]
fn chatgpt_export_gives_the_expected_candidates() {
    let (src, c, stats) = candidates("chatgpt_export.zip", None);
    assert_eq!(src, Source::ChatGpt, "detected");
    assert_eq!((stats.conversations, stats.memory_entries), (3, 3));
    assert_eq!(
        texts(&c),
        [
            "I prefer green tea in the morning",
            "My dentist is Dr Example at the example clinic",
            "I work at Example Corp as a designer",
            "We live in Springfield",
            "I am vegetarian",
            "Prefers green tea in the morning",
            "Has a daughter named Sam",
            "Works at Example Corp as a designer"
        ],
        "active branch only (the edited-away \"I prefer coffee\" is not there), no code, no questions"
    );
    assert_eq!(
        (c[0].provenance_source(), c[0].origin_ref()),
        (
            "import:chatgpt".to_owned(),
            "a1b2c3d4-0000-4000-8000-000000000001".to_owned()
        )
    );
    assert_eq!(c[0].message_ts, 1_714_557_601_000);
    assert!(c[..5].iter().all(|c| (0.3..=0.7).contains(&c.confidence)));
    assert!(c[5..]
        .iter()
        .all(|c| c.confidence == 0.8 && c.conversation_id == "memory"));
    let labels = |i: usize| {
        c[i].labels
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(1), ["health"]);
    assert_eq!(labels(2), ["work"]);
    assert_eq!(labels(6), ["family"]);
    // The bare conversations.json gives the same conversation candidates (no memory section).
    let (_, plain, _) = candidates("chatgpt_conversations.json", None);
    assert_eq!(texts(&plain), texts(&c[..5]));
}

#[test]
fn claude_export_gives_the_expected_candidates() {
    let (src, c, stats) = candidates("claude_export.zip", None);
    assert_eq!(src, Source::Claude);
    assert_eq!((stats.conversations, stats.user_messages), (2, 4));
    assert_eq!(
        texts(&c),
        [
            "My partner is called Jordan",
            "I prefer window seats when I fly",
            "I live in Springfield",
            "I am allergic to penicillin",
            "My email is alex@example.com"
        ]
    );
    assert_eq!(
        (c[2].provenance_source(), c[2].origin_ref()),
        (
            "import:claude".to_owned(),
            "d1b2c3d4-0000-4000-8000-000000000004".to_owned()
        )
    );
    assert_eq!(c[0].message_ts, 1_717_232_401_000);
    let (_, plain, _) = candidates("claude_conversations.json", None);
    assert_eq!(texts(&plain), texts(&c));
}

#[test]
fn wrong_source_and_junk_are_explicit_errors() {
    let r = import::read_export(
        &fixture("claude_export.zip"),
        Some(Source::ChatGpt),
        |_, _| Ok(()),
    );
    // Claude conversations parse as ChatGPT ones with no messages (unknown fields ignored)…
    let (_, _, stats) = r.expect("tolerant");
    assert_eq!(stats.user_messages, 0);
    let dir = tempfile::tempdir().expect("tmp");
    let junk = dir.path().join("x.json");
    std::fs::write(&junk, b"{\"hello\": 1}").expect("w");
    assert!(matches!(
        import::read_export(&junk, None, |_, _| Ok(())),
        Err(import::ImportError::Unknown)
    ));
    assert!(matches!(
        import::read_export(&junk, Some(Source::Claude), |_, _| Ok(())),
        Err(import::ImportError::Malformed { .. })
    ));
    let zip = dir.path().join("x.zip");
    std::fs::write(&zip, b"PK\x03\x04garbage").expect("w");
    assert!(matches!(
        import::read_export(&zip, None, |_, _| Ok(())),
        Err(import::ImportError::Zip(_))
    ));
    // Error messages never quote export content.
    let secret = dir.path().join("s.json");
    std::fs::write(&secret, br#"[{"mapping": "SECRET-TEXT"}]"#).expect("w");
    let e = import::read_export(&secret, Some(Source::ChatGpt), |_, _| Ok(())).expect_err("bad");
    assert!(!e.to_string().contains("SECRET"), "{e}");
}

#[tokio::test]
async fn nothing_is_searchable_until_accepted_and_provenance_stays() {
    let (_, c, _) = candidates("claude_export.zip", None);
    let mut v = new_vault().await;
    let sp = v.personal_space();
    let mut ids = Vec::new();
    for cand in &c {
        ids.push(
            v.propose_memory(
                &sp,
                NewMemory {
                    memory_type: MemoryType::Fact,
                    content: cand.text.clone(),
                    labels: cand.labels.clone(),
                    provenance: Provenance {
                        source: cand.provenance_source(),
                        origin_ref: Some(cand.origin_ref()),
                        actor: import::extract::ACTOR.into(),
                        ts: cand.message_ts,
                        derivation: import::extract::DERIVATION.into(),
                        supersedes: None,
                    },
                    confidence: cand.confidence,
                },
            )
            .await
            .expect("propose"),
        );
    }
    assert!(v
        .search(&sp, &[], "penicillin", 10)
        .await
        .expect("q")
        .is_empty());
    assert!(
        v.search(&sp, &[], "", 10).await.expect("q").is_empty(),
        "no proposal is searchable"
    );
    v.accept_memory(&sp, ids[3]).await.expect("accept");
    let hits = v.search(&sp, &[], "penicillin", 10).await.expect("q");
    assert_eq!(hits.len(), 1);
    let m = hits[0];
    assert_eq!(
        (
            m.provenance.source.as_str(),
            m.provenance.origin_ref.as_deref()
        ),
        (
            "import:claude",
            Some("e1b2c3d4-0000-4000-8000-000000000005")
        )
    );
    assert_eq!(
        (
            m.provenance.actor.as_str(),
            m.provenance.derivation.as_str()
        ),
        ("owner-import", "extract_v1")
    );
    assert_eq!(m.provenance.ts, 1_717_318_801_000);
}

/// SPEC-05 §6: a 50 MB export parses (and extracts) in under 10 s. Asserted in release
/// builds; debug builds print the time.
#[test]
fn fifty_megabytes_within_budget() {
    let mut json = String::from("[");
    let mut i = 0u64;
    while json.len() < 50 << 20 {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            r#"{{"id":"conv-{i}","title":"t{i}","create_time":1714557600.0,"current_node":"n3","mapping":{{
              "n1":{{"message":{{"author":{{"role":"user"}},"content":{{"content_type":"text","parts":["I prefer tea number {i}. Can you plan my week? Here is a long note about the garden, the bikes and the rest of the day, written to make this message look like a real one."]}}}},"parent":null}},
              "n2":{{"message":{{"author":{{"role":"assistant"}},"content":{{"parts":["Sure, here is a plan with several steps and plenty of words to fill the export like a real assistant answer would."]}}}},"parent":"n1"}},
              "n3":{{"message":{{"author":{{"role":"user"}},"content":{{"parts":["My bike number {i} is red."]}}}},"parent":"n2"}}}}}}"#
        ));
        i += 1;
    }
    json.push(']');
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("conversations.json");
    std::fs::write(&path, &json).expect("w");
    drop(json);
    let t = std::time::Instant::now();
    let mut n = 0usize;
    let (_, _, stats) = import::read_export(&path, None, |src, c| {
        n += extract(&c, src, &KeywordLabeler).len();
        Ok(())
    })
    .expect("parse");
    let took = t.elapsed();
    println!(
        "50 MB: {} conversations, {n} candidates in {took:?}",
        stats.conversations
    );
    assert_eq!(n, stats.conversations * 2);
    if !cfg!(debug_assertions) {
        assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    }
}
