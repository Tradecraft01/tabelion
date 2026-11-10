//! Shared `Store` conformance suite. Every backend must pass it (NEVER-BREAK §6).
//! SQLite runs it; Postgres runs the same cases marked `#[ignore]` until implemented.

use tabelion_core::event::{EventPayload, MemoryAccepted, PolicySet};
use tabelion_core::projection::IndexOp;
use tabelion_core::*;

fn pk() -> SealingKey {
    SealingKey::new([9u8; 32]).expect("key")
}

fn ev(space: &SpaceId, seq: u64) -> Event {
    let p = if seq.is_multiple_of(2) {
        EventPayload::MemoryAccepted(MemoryAccepted {
            memory_id: MemoryId::new(),
        })
    } else {
        EventPayload::PolicySet(PolicySet {
            name: "p".into(),
            value: serde_json::json!(seq),
        })
    };
    Event::seal(space, seq, seq as i64 * 10, &p, &pk()).expect("seal")
}

fn evs(space: &SpaceId, from: u64, to: u64) -> Vec<Event> {
    (from..=to).map(|s| ev(space, s)).collect()
}

fn l(s: &str) -> Label {
    Label::new(s).expect("label")
}

fn up(id: MemoryId, labels: &[&str], text: &str) -> IndexOp {
    IndexOp::Upsert {
        memory_id: id,
        labels: labels.iter().map(|s| l(s)).collect(),
        text: text.into(),
    }
}

mod cases {
    use super::*;

    pub async fn empty_store<S: Store>(s: S) {
        let sp = SpaceId::new();
        assert!(s.spaces().await.expect("spaces").is_empty());
        assert_eq!(s.head(&sp).await.expect("head"), 0);
        assert!(s.read_from(&sp, 1).await.expect("read").is_empty());
        assert!(s.load_snapshot(&sp).await.expect("snap").is_none());
        assert_eq!(s.index_seq(&sp).await.expect("iseq"), 0);
        assert!(s.search(&sp, &[], "", 10).await.expect("search").is_empty());
    }

    pub async fn append_and_read<S: Store>(mut s: S) {
        let sp = SpaceId::new();
        let batch = evs(&sp, 1, 5);
        assert_eq!(s.append(&sp, &batch).await.expect("append"), 5);
        assert_eq!(s.head(&sp).await.expect("head"), 5);
        assert_eq!(s.read_from(&sp, 1).await.expect("read"), batch);
        assert_eq!(
            s.read_from(&sp, 4).await.expect("read"),
            batch[3..].to_vec()
        );
        assert!(s.read_from(&sp, 6).await.expect("read").is_empty());
        assert_eq!(s.append(&sp, &evs(&sp, 6, 6)).await.expect("append"), 6);
        assert_eq!(s.spaces().await.expect("spaces"), vec![sp]);
    }

    pub async fn seq_is_per_space<S: Store>(mut s: S) {
        let a = SpaceId::new();
        let b = SpaceId::new();
        s.append(&a, &evs(&a, 1, 3)).await.expect("a");
        s.append(&b, &evs(&b, 1, 2)).await.expect("b");
        assert_eq!(s.head(&a).await.expect("ha"), 3);
        assert_eq!(s.head(&b).await.expect("hb"), 2);
        assert_eq!(s.read_from(&b, 1).await.expect("rb").len(), 2);
        let mut want = vec![a, b];
        want.sort();
        assert_eq!(s.spaces().await.expect("spaces"), want);
    }

    pub async fn rejects_bad_appends<S: Store>(mut s: S) {
        let sp = SpaceId::new();
        assert_eq!(s.append(&sp, &[]).await, Err(StoreError::EmptyAppend));
        assert_eq!(
            s.append(&sp, &evs(&sp, 2, 2)).await,
            Err(StoreError::SeqConflict {
                expected: 1,
                got: 2
            })
        );
        s.append(&sp, &evs(&sp, 1, 2)).await.expect("append");
        assert_eq!(
            s.append(&sp, &evs(&sp, 2, 2)).await,
            Err(StoreError::SeqConflict {
                expected: 3,
                got: 2
            })
        );
        let mut gap = evs(&sp, 3, 3);
        gap.push(ev(&sp, 5));
        assert_eq!(s.append(&sp, &gap).await, Err(StoreError::NonContiguous));
        assert_eq!(
            s.head(&sp).await.expect("head"),
            2,
            "rejected batches leave no trace"
        );
    }

    /// ADR-0011: events and KeyStore records commit together; a rejected append writes no
    /// record either.
    pub async fn append_with_kv_is_atomic<S: AtomicStore>(mut s: S) {
        let sp = SpaceId::new();
        let put = |k: &str| KvOp::Put {
            ns: "requests".into(),
            key: k.into(),
            value: b"v".to_vec(),
        };
        assert_eq!(
            s.append_with_kv(&sp, &evs(&sp, 1, 2), vec![put("a")])
                .await
                .expect("append"),
            2
        );
        assert!(s.kv_get("requests", "a").await.expect("get").is_some());
        // Seq conflict: neither the event nor the record is written.
        assert!(s
            .append_with_kv(&sp, &evs(&sp, 2, 2), vec![put("b")])
            .await
            .is_err());
        assert_eq!(s.head(&sp).await.expect("head"), 2);
        assert!(s.kv_get("requests", "b").await.expect("get").is_none());
    }

    pub async fn snapshots<S: Store>(mut s: S) {
        let sp = SpaceId::new();
        let mk = |seq: u64| Snapshot {
            seq,
            state: Encrypted::seal(&pk(), b"state", b"ad").expect("seal"),
        };
        let first = mk(3);
        s.save_snapshot(&sp, &first).await.expect("save");
        assert_eq!(s.load_snapshot(&sp).await.expect("load"), Some(first));
        let second = mk(7);
        s.save_snapshot(&sp, &second).await.expect("replace");
        assert_eq!(s.load_snapshot(&sp).await.expect("load"), Some(second));
        assert!(s
            .load_snapshot(&SpaceId::new())
            .await
            .expect("other")
            .is_none());
    }

    pub async fn index_and_search<S: Store>(mut s: S) {
        let sp = SpaceId::new();
        let other = SpaceId::new();
        let (tea, coffee, run) = (MemoryId::new(), MemoryId::new(), MemoryId::new());
        s.apply_index(
            &sp,
            4,
            &[
                up(tea, &["food", "health"], "Prefers green tea in the morning"),
                up(coffee, &["food"], "No coffee after noon"),
                up(run, &["health"], "Runs 5k on Sundays"),
            ],
        )
        .await
        .expect("index");
        s.apply_index(&other, 1, &[up(MemoryId::new(), &["food"], "tea ceremony")])
            .await
            .expect("index other");
        assert_eq!(s.index_seq(&sp).await.expect("iseq"), 4);

        assert_eq!(s.search(&sp, &[], "tea", 10).await.expect("q"), vec![tea]);
        assert_eq!(
            s.search(&sp, &[], "TEA morning", 10).await.expect("q"),
            vec![tea]
        );
        // Terms are OR-ed (SPEC-07.2) and ranked by bm25: either term matches.
        let mut either = s.search(&sp, &[], "tea sundays", 10).await.expect("q");
        either.sort();
        let mut want_either = vec![tea, run];
        want_either.sort();
        assert_eq!(either, want_either, "either term matches");
        assert!(s
            .search(&sp, &[], "dentist", 10)
            .await
            .expect("q")
            .is_empty());
        let mut food = s.search(&sp, &[l("food")], "", 10).await.expect("q");
        food.sort();
        let mut want = vec![tea, coffee];
        want.sort();
        assert_eq!(food, want);
        assert_eq!(
            s.search(&sp, &[l("food"), l("health")], "", 10)
                .await
                .expect("q"),
            vec![tea],
            "all labels required"
        );
        assert_eq!(
            s.search(&sp, &[l("health")], "sundays", 10)
                .await
                .expect("q"),
            vec![run]
        );
        assert!(s
            .search(&sp, &[l("work")], "", 10)
            .await
            .expect("q")
            .is_empty());
        assert_eq!(s.search(&sp, &[], "", 10).await.expect("q").len(), 3);
        assert_eq!(s.search(&sp, &[], "", 2).await.expect("q").len(), 2);
        // Query syntax in user text is inert.
        for hostile in [
            "\"",
            "tea OR coffee",
            "NEAR(tea coffee)",
            "content:tea",
            "*",
            "a\"b",
            "-tea",
        ] {
            s.search(&sp, &[], hostile, 10)
                .await
                .expect("hostile query must not error");
        }
        // A literal "OR" or "NEAR" is a word, not syntax (terms are OR-ed by us, SPEC-07.2).
        assert!(s.search(&sp, &[], "OR", 10).await.expect("q").is_empty());

        // Upsert replaces text and labels; remove drops it.
        s.apply_index(&sp, 5, &[up(tea, &["drink"], "Prefers oolong")])
            .await
            .expect("replace");
        assert!(s.search(&sp, &[], "green", 10).await.expect("q").is_empty());
        assert_eq!(
            s.search(&sp, &[l("drink")], "oolong", 10).await.expect("q"),
            vec![tea]
        );
        assert!(s
            .search(&sp, &[l("food"), l("health")], "", 10)
            .await
            .expect("q")
            .is_empty());
        s.apply_index(
            &sp,
            6,
            &[
                IndexOp::Remove { memory_id: tea },
                IndexOp::Remove {
                    memory_id: MemoryId::new(),
                },
            ],
        )
        .await
        .expect("remove");
        assert!(s
            .search(&sp, &[], "oolong", 10)
            .await
            .expect("q")
            .is_empty());
        assert_eq!(s.index_seq(&sp).await.expect("iseq"), 6);

        // Reset is per space.
        s.reset_index(&sp).await.expect("reset");
        assert_eq!(s.index_seq(&sp).await.expect("iseq"), 0);
        assert!(s.search(&sp, &[], "", 10).await.expect("q").is_empty());
        assert_eq!(s.search(&other, &[], "tea", 10).await.expect("q").len(), 1);
    }
}

macro_rules! store_suite {
    ($m:ident, $make:expr $(, #[$attr:meta])?) => {
        mod $m {
            use super::*;
            $(#[$attr])? #[tokio::test] async fn empty_store() { let (s, _g) = $make; cases::empty_store(s).await }
            $(#[$attr])? #[tokio::test] async fn append_and_read() { let (s, _g) = $make; cases::append_and_read(s).await }
            $(#[$attr])? #[tokio::test] async fn seq_is_per_space() { let (s, _g) = $make; cases::seq_is_per_space(s).await }
            $(#[$attr])? #[tokio::test] async fn rejects_bad_appends() { let (s, _g) = $make; cases::rejects_bad_appends(s).await }
            $(#[$attr])? #[tokio::test] async fn append_with_kv_is_atomic() { let (s, _g) = $make; cases::append_with_kv_is_atomic(s).await }
            $(#[$attr])? #[tokio::test] async fn snapshots() { let (s, _g) = $make; cases::snapshots(s).await }
            $(#[$attr])? #[tokio::test] async fn index_and_search() { let (s, _g) = $make; cases::index_and_search(s).await }
        }
    };
}

fn sqlite() -> (SqliteStore, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tmp");
    let s = SqliteStore::open(dir.path().join("t.db"), &DbKey::from_bytes([1; 32])).expect("open");
    (s, dir)
}

store_suite!(sqlite_store, sqlite());
store_suite!(postgres_store, (PostgresStore::new(), ()), #[ignore = "PostgresStore is a stub until a later spec"]);
