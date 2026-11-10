//! Door ledger obligations (ARCHITECTURE §5, SPEC-04 §9–10): chain head persisted with every
//! append and checked on open; timestamps clamped to be non-decreasing and flagged.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use tabelion_core::*;
use tabelion_door::*;
use tabelion_ledger::Op;

/// Run `n` calls, flush, close the door; returns the dir and the head seq.
async fn ledger_with_calls(n: usize) -> (tempfile::TempDir, ManualClock, SpaceId, u64) {
    let f = fixture().await;
    for _ in 0..n {
        call(&f, &f.alice, "search_context", json!({"query": "tea"})).await;
    }
    let head = f.door.flush().await.expect("flush");
    let space = f.door.space();
    let (dir, clock) = (f.dir, f.clock);
    drop(f.door);
    (dir, clock, space, head.seq)
}

async fn reopen(
    dir: &tempfile::TempDir,
    clock: &ManualClock,
) -> Result<Arc<Door<SqliteStore>>, DoorError> {
    let v = Vault::open(file_store(dir.path()), &master())
        .await
        .expect("vault");
    Door::open(
        v,
        DoorOptions {
            clock: Arc::new(clock.clone()),
            ..DoorOptions::default()
        },
    )
    .await
}

#[tokio::test]
async fn reopen_verifies_and_continues_the_chain() {
    let (dir, clock, _, seq) = ledger_with_calls(5).await;
    assert_eq!(seq, 5);
    let door = reopen(&dir, &clock).await.expect("reopen");
    let r = door
        .call(
            &Identity::Unknown,
            "search_context",
            args(json!({"query": "x"})),
        )
        .await;
    assert!(r.is_error);
    assert_eq!(door.flush().await.expect("flush").seq, 6);
}

#[tokio::test]
async fn deleting_the_tail_is_truncation() {
    let (dir, clock, space, seq) = ledger_with_calls(5).await;
    let mut s = file_store(dir.path());
    assert!(s
        .kv_delete(NS_LEDGER, &tabelion_door::ledger::entry_key(&space, seq))
        .await
        .expect("del"));
    let err = reopen(&dir, &clock).await.expect_err("truncated");
    assert!(
        matches!(
            err,
            DoorError::Truncated {
                expected_seq: Some(5),
                found_seq: Some(4)
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn deleting_the_head_record_is_truncation() {
    let (dir, clock, space, _) = ledger_with_calls(3).await;
    let mut s = file_store(dir.path());
    assert!(s
        .kv_delete(NS_LEDGER, &tabelion_door::ledger::head_key(&space))
        .await
        .expect("del"));
    let err = reopen(&dir, &clock).await.expect_err("truncated");
    assert!(
        matches!(
            err,
            DoorError::Truncated {
                expected_seq: None,
                found_seq: Some(3)
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn deleting_every_entry_is_truncation() {
    let (dir, clock, space, seq) = ledger_with_calls(2).await;
    let mut s = file_store(dir.path());
    for i in 0..=seq {
        s.kv_delete(NS_LEDGER, &tabelion_door::ledger::entry_key(&space, i))
            .await
            .expect("del");
    }
    let err = reopen(&dir, &clock).await.expect_err("truncated");
    assert!(
        matches!(
            err,
            DoorError::Truncated {
                expected_seq: Some(2),
                found_seq: None
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn rewritten_head_or_entries_are_detected() {
    let (dir, clock, space, seq) = ledger_with_calls(3).await;
    let mut s = file_store(dir.path());
    let hk = tabelion_door::ledger::head_key(&space);
    let original = s.kv_get(NS_LEDGER, &hk).await.expect("get").expect("head");
    let forged = format!(r#"{{"seq":{seq},"hash":"{}"}}"#, "00".repeat(32));
    s.kv_put(NS_LEDGER, &hk, forged.as_bytes())
        .await
        .expect("put");
    assert!(matches!(
        reopen(&dir, &clock).await.expect_err("mismatch"),
        DoorError::HeadMismatch
    ));
    s.kv_put(NS_LEDGER, &hk, &original).await.expect("restore");

    let ek = tabelion_door::ledger::entry_key(&space, 2);
    let mut bytes = s.kv_get(NS_LEDGER, &ek).await.expect("get").expect("entry");
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    s.kv_put(NS_LEDGER, &ek, &bytes).await.expect("put");
    let err = reopen(&dir, &clock).await.expect_err("tampered");
    assert!(
        matches!(
            err,
            DoorError::Ledger(tabelion_ledger::LedgerError::Invalid { seq: 2, .. })
                | DoorError::Corrupt(_)
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn backwards_clock_is_clamped_and_flagged() {
    let f = fixture().await;
    let q = json!({"query": "tea"});
    f.clock.set(T0 + 10_000);
    call(&f, &f.alice, "search_context", q.clone()).await; // seq 1
    f.clock.set(T0 + 5_000); // clock jumps back
    call(&f, &f.alice, "search_context", q.clone()).await; // seq 2: clamped
    call(&f, &Identity::Unknown, "search_context", q.clone()).await; // seq 3: clamped (denial)
    f.clock.set(T0 + 20_000);
    call(&f, &f.alice, "search_context", q.clone()).await; // seq 4: normal
    let c = chain(&f).await;
    let e = c.entries();
    assert!(e.windows(2).all(|w| w[1].ts >= w[0].ts), "non-decreasing");
    assert_eq!((e[1].ts, e[1].clock_adjusted()), (T0 + 10_000, false));
    assert_eq!((e[2].ts, e[2].clock_adjusted()), (T0 + 10_000, true));
    assert_eq!((e[3].ts, e[3].clock_adjusted()), (T0 + 10_000, true));
    assert_eq!(e[3].op, Op::AccessDenied);
    assert_eq!((e[4].ts, e[4].clock_adjusted()), (T0 + 20_000, false));
    // The marker does not hide the real object ids, and the chain still verifies.
    assert_eq!(e[2].objects(), &[*f.tea.as_bytes()]);
    assert!(tabelion_ledger::verify(e, &[f.door.ledger().public_key()]).ok);
    let csv = tabelion_ledger::to_csv(e);
    // `clock_adjusted`, then `via` (empty: these are not owner entries).
    assert_eq!(csv.lines().filter(|l| l.ends_with(",true,")).count(), 2);
}
