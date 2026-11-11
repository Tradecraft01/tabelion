//! SPEC-08 review: a memories file's "about another person" group is keyed
//! `memories/<id>#about:<name>`. The name in that key reaches the door only to be hashed
//! (ADR-0018): it is never in the ledger, in the attribution KeyStore record's name or value
//! (sealed), or in anything the door traces. Its own test binary: it installs a global
//! subscriber that captures every span and event field.

mod common;

use std::fmt::Write as _;
use std::sync::Mutex;

use common::*;
use tabelion_core::KeyStore;
use tabelion_door::attribution::{self, Attribution, AttributionTag, NS_ATTRIBUTION};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

static CAPTURED: Mutex<String> = Mutex::new(String::new());

struct Capture;

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={v:?}", f.name());
    }
}

fn capture(meta: &Metadata<'_>, visit: impl FnOnce(&mut Fields<'_>)) {
    let mut c = CAPTURED.lock().expect("lock");
    let _ = write!(c, "\n{} {}:", meta.target(), meta.name());
    visit(&mut Fields(&mut c));
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, a: &Attributes<'_>) -> Id {
        capture(a.metadata(), |f| a.record(f));
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, r: &Record<'_>) {
        let mut c = CAPTURED.lock().expect("lock");
        r.record(&mut Fields(&mut c));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, e: &Event<'_>) {
        capture(e.metadata(), |f| e.record(f));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Every way `name` could show up in bytes we can read: as written, folded, hex.
fn leaks(hay: &str, name: &str) -> bool {
    let low = hay.to_lowercase();
    low.contains(&name.to_lowercase()) || low.contains(&hex_of(name.to_lowercase().as_bytes()))
}

#[tokio::test]
async fn about_names_are_hashed_never_stored_logged_or_ledgered() {
    tracing::subscriber::set_global_default(Capture).expect("subscriber");
    tracing::info!(probe = 7, "capture is live");
    assert!(CAPTURED.lock().expect("lock").contains("probe=7"));
    let f = fixture().await;
    let origins = [
        "memories/m-1#about:zuriñe".to_owned(),
        "memories/m-1#about:mikelandoni".to_owned(),
    ];
    let other = Attribution {
        tag: AttributionTag::Other,
        name: None,
    };
    let me = Attribution {
        tag: AttributionTag::Me,
        name: None,
    };
    f.door
        .owner_attribution_set(vec![
            (origins[0].clone(), other.clone()),
            (origins[1].clone(), me.clone()),
        ])
        .await
        .expect("set");
    let got = f.door.owner_attribution_get(&origins).await.expect("get");
    assert_eq!(got.len(), 2, "decisions found again by their key");

    // KeyStore: record names are `<space>/<origin hash>`; values are sealed.
    {
        let v = f.door.vault().read().await;
        let raw = v.store().kv_list(NS_ATTRIBUTION, "").await.expect("list");
        let names: Vec<&String> = raw.iter().map(|(k, _)| k).collect();
        for o in &origins {
            let want = format!("{}/{}", f.door.space(), attribution::origin_hash(o));
            assert!(names.contains(&&want), "{names:?}");
        }
        for (k, val) in &raw {
            let text = String::from_utf8_lossy(val);
            for name in ["zuriñe", "zurine", "mikelandoni", "#about", "about:"] {
                assert!(!leaks(k, name) && !leaks(&text, name), "{name} in {k}");
            }
        }
    }

    // Ledger: one AttributionSet per decision, its content hash the origin digest.
    let entries = chain(&f).await;
    let set: Vec<_> = entries
        .entries()
        .iter()
        .filter(|e| e.op == tabelion_ledger::Op::AttributionSet)
        .collect();
    assert_eq!(set.len(), 2);
    for (e, o) in set.iter().zip(&origins) {
        assert_eq!(e.content_hash, attribution::origin_digest(o));
    }
    let all: Vec<_> = entries.entries().to_vec();
    let jsonl = tabelion_ledger::to_jsonl(&all);
    let csv = tabelion_ledger::to_csv(&all);
    let cbor = String::from_utf8_lossy(&tabelion_ledger::encode_chain(&all)).into_owned();
    for name in ["zuriñe", "zurine", "mikelandoni", "#about", "about:"] {
        assert!(
            !leaks(&jsonl, name) && !leaks(&csv, name) && !leaks(&cbor, name),
            "{name}"
        );
    }

    f.door.owner_clear_attribution().await.expect("clear");

    // Tracing: whatever the door traced while doing all that.
    let traced = CAPTURED.lock().expect("lock").clone();
    for name in ["zuriñe", "zurine", "mikelandoni", "#about", "about:"] {
        assert!(!leaks(&traced, name), "{name} traced:{traced}");
    }
}
