//! SPEC-03 acceptance: 100k entries append + verify < 1 s (asserted in release builds).
//! Kept alone in its own test binary: cargo runs test binaries one at a time, so no sibling
//! test competes for the cores while the budget is measured.

mod common;

use std::time::Instant;

use common::*;
use tabelion_ledger::*;

#[test]
fn hundred_thousand_entries_append_and_verify_under_one_second() {
    let pk = [signer().public_key()];
    let t = Instant::now();
    let c = build(100_000 - 1); // + genesis = 100k entries
    let appended = t.elapsed();
    let r = verify(c.entries(), &pk);
    let total = t.elapsed();
    assert!(r.ok, "{r:?}");
    assert_eq!(r.entries, 100_000);
    eprintln!("100k entries: append {appended:?}, append+verify {total:?}");
    if cfg!(debug_assertions) {
        eprintln!("(budget asserted in release builds: cargo test --release -p tabelion-ledger)");
    } else {
        assert!(
            total.as_secs_f64() < 1.0,
            "append+verify took {total:?} (budget 1 s)"
        );
    }
}
