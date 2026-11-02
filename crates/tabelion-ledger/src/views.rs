//! Views over a chain. The ledger stores ids only; labels are resolved by the caller (from the
//! core projections) at query time.

use std::collections::BTreeMap;

use crate::entry::{ActorId, Id, LedgerEntry};

/// Entries grouped by actor.
pub fn by_actor(entries: &[LedgerEntry]) -> BTreeMap<ActorId, Vec<&LedgerEntry>> {
    let mut m: BTreeMap<ActorId, Vec<&LedgerEntry>> = BTreeMap::new();
    for e in entries {
        m.entry(e.actor).or_default().push(e);
    }
    m
}

/// UTC calendar day `YYYY-MM-DD` of a unix-millisecond timestamp.
pub fn utc_day(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(86_400_000);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Entries grouped by UTC day.
pub fn by_day(entries: &[LedgerEntry]) -> BTreeMap<String, Vec<&LedgerEntry>> {
    let mut m: BTreeMap<String, Vec<&LedgerEntry>> = BTreeMap::new();
    for e in entries {
        m.entry(utc_day(e.ts)).or_default().push(e);
    }
    m
}

/// Entries grouped by label. `labels_of` maps an object id to its current labels (resolved
/// by the caller); an entry appears under every label of every object it touches, once.
pub fn by_label(
    entries: &[LedgerEntry],
    labels_of: impl Fn(&Id) -> Vec<String>,
) -> BTreeMap<String, Vec<&LedgerEntry>> {
    let mut m: BTreeMap<String, Vec<&LedgerEntry>> = BTreeMap::new();
    for e in entries {
        let mut labels: Vec<String> = e.object_ids.iter().flat_map(&labels_of).collect();
        labels.sort();
        labels.dedup();
        for l in labels {
            m.entry(l).or_default().push(e);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{ActorKind, Op};

    fn e(seq: u64, ts: i64, actor: u8, objs: &[u8]) -> LedgerEntry {
        LedgerEntry {
            seq,
            ts,
            actor: ActorId {
                kind: ActorKind::Agent,
                id: [actor; 16],
            },
            op: Op::ContextSearched,
            object_ids: objs.iter().map(|o| [*o; 16]).collect(),
            content_hash: [0; 32],
            prev_hash: [0; 32],
            sig: [0; 64],
        }
    }

    #[test]
    fn days() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(-1), "1969-12-31");
        assert_eq!(utc_day(951_782_400_000), "2000-02-29");
        assert_eq!(utc_day(1_793_577_600_000), "2026-11-02");
        assert_eq!(utc_day(1_793_664_000_000), "2026-11-03");
    }

    #[test]
    fn groupings() {
        let es = vec![
            e(1, 0, 1, &[1]),
            e(2, 86_400_000, 2, &[1, 2]),
            e(3, 86_400_001, 1, &[3]),
        ];
        let a = by_actor(&es);
        assert_eq!(
            a[&ActorId {
                kind: ActorKind::Agent,
                id: [1; 16]
            }]
                .len(),
            2
        );
        let d = by_day(&es);
        assert_eq!(d["1970-01-01"].len(), 1);
        assert_eq!(d["1970-01-02"].len(), 2);
        let l = by_label(&es, |id| match id[0] {
            1 => vec!["health".into(), "food".into()],
            2 => vec!["health".into()],
            _ => vec![],
        });
        assert_eq!(
            l["health"].iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2],
            "entry 2 once under health"
        );
        assert_eq!(l["food"].len(), 2);
        assert!(!l.values().flatten().any(|e| e.seq == 3));
    }
}
