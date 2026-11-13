//! SPEC-09 "Fixtures and CI": the triage golden on `memories_shape_v2`. Every candidate the
//! heuristic extractor gives has an expected group (`locked`, `ready`, `ask`, or `skipped` for
//! a likely duplicate earlier in the file), with the rule veto, the document subject treated as
//! the owner and other named people with a job asked about first, as `import --dry-run` does.
//! No golden fact is sensitive and Ready. The golden was read line by line before it was
//! frozen; regenerate it only on purpose:
//! `TABELION_BLESS=1 cargo test -p tabelion-core --test triage_golden` (then review the diff).

use std::collections::BTreeMap;

use serde_json::{json, Value};
use tabelion_core::import::attribution::memories_others;
use tabelion_core::import::extract2::{memory_candidates_counted, Drops, HeuristicExtractor};
use tabelion_core::import::gate::Doc;
use tabelion_core::import::sensitivity::SensitiveLabeler;
use tabelion_core::import::triage::{place, RuleVeto};
use tabelion_core::import::v2::MemoryFile;
use tabelion_core::import::{normalize, Likely, LikelyIndex};

const RAW: &str = include_str!("fixtures/import/memories_shape_v2.json");
const GOLDEN: &str = "tests/fixtures/import/memories_shape_v2.triage.json";

fn groups() -> BTreeMap<String, String> {
    let v: Value = serde_json::from_str(RAW).expect("fixture");
    let prose = v["conversations_memory"]
        .as_str()
        .expect("prose")
        .to_owned();
    let owner: Vec<String> = Doc::new(&prose)
        .document_subject()
        .map(str::to_owned)
        .into_iter()
        .collect();
    assert_eq!(owner, ["Aitor Zubia"]);
    let file = MemoryFile {
        id: "shape".into(),
        prose,
    };
    let mut drops = Drops::default();
    let cands =
        memory_candidates_counted(&file, &HeuristicExtractor, &SensitiveLabeler, &mut drops)
            .expect("extract");
    let texts: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
    let others = memories_others(&texts);
    let mut earlier: LikelyIndex<usize> = LikelyIndex::new();
    let mut seen = std::collections::HashSet::new();
    let mut out = BTreeMap::new();
    for (i, c) in cands.iter().enumerate() {
        let exact = !seen.insert(normalize(&c.text));
        let likely = earlier.first_then_push(i, &c.text);
        let skip = exact || matches!(likely, Some((Likely::Duplicate, _)));
        let conflict = matches!(likely, Some((Likely::Conflict, _)));
        let asked = others[i]
            .as_ref()
            .map(|n| format!("about {n}, who has a job of their own"));
        let g = place(c, skip, conflict, asked.as_deref(), &RuleVeto, &owner)
            .map_or("skipped", |p| p.group.as_str());
        out.insert(c.text.clone(), g.to_owned());
    }
    out
}

#[test]
fn memories_shape_v2_triage_matches_the_golden() {
    let got = groups();
    if std::env::var_os("TABELION_BLESS").is_some() {
        let v = json!({
            "_note": "SPEC-09 §1: expected triage group per candidate of memories_shape_v2.json (heuristic extractor, rule veto). Reviewed by hand; see tests/triage_golden.rs.",
            "groups": got,
        });
        std::fs::write(
            GOLDEN,
            serde_json::to_string_pretty(&v).expect("json") + "\n",
        )
        .expect("write golden");
    }
    let golden: Value =
        serde_json::from_str(&std::fs::read_to_string(GOLDEN).expect("golden")).expect("json");
    let want: BTreeMap<String, String> =
        serde_json::from_value(golden["groups"].clone()).expect("groups");
    let diff: Vec<String> = want
        .keys()
        .chain(got.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|k| want.get(*k) != got.get(*k))
        .map(|k| format!("{k:?}: want {:?}, got {:?}", want.get(k), got.get(k)))
        .collect();
    assert!(
        diff.is_empty(),
        "triage differs from the golden:\n{}",
        diff.join("\n")
    );
    // The facts of the golden file (memories_shape_v2.golden.json) with a protected label are
    // never Ready.
    let facts: Value = serde_json::from_str(include_str!(
        "fixtures/import/memories_shape_v2.golden.json"
    ))
    .expect("golden facts");
    for f in facts["facts"].as_array().expect("facts") {
        let protected = f["labels"]
            .as_array()
            .expect("labels")
            .iter()
            .any(|l| tabelion_core::vocabulary::is_protected(l.as_str().expect("label")));
        if protected {
            let t = f["text"].as_str().expect("text");
            assert_ne!(got.get(t).map(String::as_str), Some("ready"), "{t}");
        }
    }
    let n = |g: &str| got.values().filter(|x| *x == g).count();
    println!(
        "locked {}, ready {}, ask {}, skipped {}",
        n("locked"),
        n("ready"),
        n("ask"),
        n("skipped")
    );
}
