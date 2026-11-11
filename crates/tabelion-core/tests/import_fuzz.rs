//! Stable, in-repo mutation fuzzing of the SPEC-05 parsers (cargo-fuzz targets in `fuzz/`
//! need nightly). Seeds: the synthetic fixtures. Mutations: bit flips, byte replacement,
//! truncation, insertion of JSON tokens and random bytes, chunk duplication and deletion,
//! plus pure noise. The parsers and extraction must return (Ok or Err), never panic or hang.
//!
//! Default: 20,000 inputs per parser. SPEC-05 acceptance (1,000,000 per parser):
//! `TABELION_FUZZ_ITERS=1000000 cargo test --release -p tabelion-core --test import_fuzz`

use tabelion_core::import::{chatgpt, claude, extract, KeywordLabeler, Source};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

const TOKENS: &[&[u8]] = &[
    b"{",
    b"}",
    b"[",
    b"]",
    b",",
    b":",
    b"\"",
    b"null",
    b"true",
    b"-1e999",
    b"1e308",
    b"\"mapping\"",
    b"\"current_node\"",
    b"\"parent\"",
    b"\"parts\"",
    b"\"chat_messages\"",
    b"\"sender\"",
    b"\"human\"",
    b"\"content\"",
    b"\"text\"",
    b"\"created_at\"",
    b"\"2024-13-99T99:99:99Z\"",
    b"\\u0000",
    b"\\ud800",
    b"\xff",
    b"\xc3",
    b"```",
    b"I am ",
    b"My x is ",
    b"I prefer ",
    b".",
    b"?",
    b"\n",
];

fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    if rng.below(20) == 0 {
        let n = rng.below(512);
        return (0..n).map(|_| rng.next() as u8).collect();
    }
    let mut d = seed.to_vec();
    for _ in 0..1 + rng.below(8) {
        let len = d.len();
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len);
                d[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                d[i] = rng.next() as u8;
            }
            2 => d.truncate(rng.below(len + 1)),
            3 => {
                let i = rng.below(len + 1);
                let t = TOKENS[rng.below(TOKENS.len())];
                d.splice(i..i, t.iter().copied());
            }
            4 if len > 0 => {
                let a = rng.below(len);
                let b = (a + rng.below(256)).min(len);
                let chunk = d[a..b].to_vec();
                let at = rng.below(d.len() + 1);
                d.splice(at..at, chunk);
            }
            5 if len > 0 => {
                let a = rng.below(len);
                let b = (a + rng.below(64)).min(len);
                d.drain(a..b);
            }
            _ => {
                let i = rng.below(len + 1);
                let n = rng.below(16);
                let junk: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
                d.splice(i..i, junk);
            }
        }
    }
    d
}

fn iters() -> usize {
    std::env::var("TABELION_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000)
}

fn seed(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/import")
            .join(name),
    )
    .expect("fixture")
}

fn run(name: &str, seed_files: &[&str], f: impl Fn(&[u8]) -> usize) {
    let seeds: Vec<Vec<u8>> = seed_files.iter().map(|s| seed(s)).collect();
    let mut rng = Rng(0x7ab3_11e0_5eed_0001 ^ name.len() as u64);
    let (n, t) = (iters(), std::time::Instant::now());
    let mut ok = 0;
    for _ in 0..n {
        let s = &seeds[rng.below(seeds.len())];
        let input = mutate(&mut rng, s);
        ok += f(&input);
    }
    println!(
        "{name}: {n} inputs, {ok} parsed, no panic, {:?}",
        t.elapsed()
    );
}

#[test]
fn fuzz_chatgpt_parser() {
    run(
        "chatgpt",
        &["chatgpt_conversations.json", "claude_conversations.json"],
        |d| {
            let _ = chatgpt::parse_memories(d);
            match chatgpt::parse(d) {
                Ok(cs) => {
                    for c in &cs {
                        let _ = extract(c, Source::ChatGpt, &KeywordLabeler);
                    }
                    1
                }
                Err(_) => 0,
            }
        },
    );
}

#[test]
fn fuzz_claude_parser() {
    run(
        "claude",
        &["claude_conversations.json", "chatgpt_conversations.json"],
        |d| match claude::parse(d) {
            Ok(cs) => {
                for c in &cs {
                    let _ = extract(c, Source::Claude, &KeywordLabeler);
                }
                1
            }
            Err(_) => 0,
        },
    );
}

#[test]
fn fuzz_zip_container() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("e.zip");
    let seeds = [seed("chatgpt_export.zip"), seed("claude_export.zip")];
    let mut rng = Rng(42);
    let n = (iters() / 20).max(500);
    for _ in 0..n {
        let s = &seeds[rng.below(2)];
        std::fs::write(&p, mutate(&mut rng, s)).expect("w");
        let _ = tabelion_core::import::read_export(&p, None, |src, c| {
            let _ = extract(&c, src, &KeywordLabeler);
            Ok(())
        });
    }
    println!("zip: {n} inputs, no panic");
}

/// SPEC-05b: manifests, single conversations, memories prose (split, labelled, attributed).
#[test]
fn fuzz_v2_parsers_and_extractors() {
    use tabelion_core::import::attribution::{detect, Group};
    use tabelion_core::import::extract2::{Extractor, HeuristicExtractor};
    use tabelion_core::import::sensitivity::SensitiveLabeler;
    use tabelion_core::import::Labeler;
    run(
        "v2",
        &[
            "claude_v2/export/manifest.json",
            "claude_v2/expected_memories.json",
            "claude_conversations.json",
            "memories_shape_v1.json",
            "memories_shape_v2.json",
        ],
        |d| {
            let _ = tabelion_core::import::v2::manifest_parts(d);
            let text = String::from_utf8_lossy(d);
            let facts = HeuristicExtractor.split_memories(&text).unwrap_or_default();
            // SPEC-08 §2: the gate never panics on any text.
            let doc = tabelion_core::import::gate::Doc::new(&text);
            for f in &facts {
                let _ = SensitiveLabeler.suggest(&f.text);
                let _ = doc.admit(&f.text);
                let _ = tabelion_core::import::gate::well_formed(&f.text, Some(&f.text));
            }
            let _ = detect(&[Group {
                origin: "memories/x".into(),
                is_memories: true,
                facts: facts.iter().map(|f| f.text.as_str()).collect(),
            }]);
            match claude::parse_one(d) {
                Ok(c) => {
                    let _ = HeuristicExtractor.conversation_facts(&c);
                    1
                }
                Err(_) => 0,
            }
        },
    );
}

/// SPEC-05b: mutated part zips and nested-zip containers through `read_any`.
#[test]
fn fuzz_v2_zips() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("e.zip");
    let seeds = [
        seed("claude_v2/export/memories-000.zip"),
        seed("claude_v2/export/conversations-000.zip"),
        seed("claude_v2/export/conversations-001.zip"),
        seed("claude_v2/claude_v2_export.zip"),
    ];
    let mut rng = Rng(4242);
    let n = (iters() / 20).max(500);
    for _ in 0..n {
        let s = &seeds[rng.below(seeds.len())];
        std::fs::write(&p, mutate(&mut rng, s)).expect("w");
        let _ = tabelion_core::import::read_any(&p, None, true, |_, _, _| Ok(()), |_| Ok(()));
    }
    println!("v2 zips: {n} inputs, no panic");
}
