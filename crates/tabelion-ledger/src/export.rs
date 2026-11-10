//! Exports: JSON Lines (round-trippable, verifiable) and CSV (for spreadsheets).
//!
//! JSONL is canonical: one compact object per line with fixed key order. Import re-serialises
//! each parsed entry and requires byte equality with the input line, and cross-checks names
//! against codes, so *any* altered byte is reported at its line (= seq).

use serde::{Deserialize, Serialize};

use crate::entry::{ActorId, ActorKind, LedgerEntry, Op};
use crate::hex;
use crate::verify::{prefix_then, verify, Report};
use crate::PublicKey;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonEntry {
    seq: u64,
    ts: i64,
    actor_kind: String,
    actor_kind_code: u64,
    actor_id: String,
    op: String,
    op_code: u64,
    object_ids: Vec<String>,
    content_hash: String,
    prev_hash: String,
    sig: String,
}

impl From<&LedgerEntry> for JsonEntry {
    fn from(e: &LedgerEntry) -> Self {
        Self {
            seq: e.seq,
            ts: e.ts,
            actor_kind: e.actor.kind.name(),
            actor_kind_code: e.actor.kind.code(),
            actor_id: hex::encode(&e.actor.id),
            op: e.op.name(),
            op_code: e.op.code(),
            object_ids: e.object_ids.iter().map(|i| hex::encode(i)).collect(),
            content_hash: hex::encode(&e.content_hash),
            prev_hash: hex::encode(&e.prev_hash),
            sig: hex::encode(&e.sig),
        }
    }
}

impl TryFrom<JsonEntry> for LedgerEntry {
    type Error = &'static str;
    fn try_from(j: JsonEntry) -> Result<Self, Self::Error> {
        let kind = ActorKind::from_code(j.actor_kind_code);
        let op = Op::from_code(j.op_code);
        if kind.name() != j.actor_kind || op.name() != j.op {
            return Err("name does not match code");
        }
        Ok(LedgerEntry {
            seq: j.seq,
            ts: j.ts,
            actor: ActorId {
                kind,
                id: hex::decode_array(&j.actor_id).ok_or("bad actor_id")?,
            },
            op,
            object_ids: j
                .object_ids
                .iter()
                .map(|s| hex::decode_array(s).ok_or("bad object id"))
                .collect::<Result<_, _>>()?,
            content_hash: hex::decode_array(&j.content_hash).ok_or("bad content_hash")?,
            prev_hash: hex::decode_array(&j.prev_hash).ok_or("bad prev_hash")?,
            sig: hex::decode_array(&j.sig).ok_or("bad sig")?,
        })
    }
}

fn line(e: &LedgerEntry) -> String {
    // Serialising plain strings and integers cannot fail.
    serde_json::to_string(&JsonEntry::from(e)).unwrap_or_default()
}

/// JSON Lines export (one entry per line, `\n` terminated).
pub fn to_jsonl(entries: &[LedgerEntry]) -> String {
    let mut out = String::with_capacity(entries.len() * 420);
    for e in entries {
        out.push_str(&line(e));
        out.push('\n');
    }
    out
}

/// Parse a JSON Lines export. On failure: entries parsed so far, failing index, reason.
pub fn from_jsonl(text: &str) -> Result<Vec<LedgerEntry>, (Vec<LedgerEntry>, u64, String)> {
    let mut out = Vec::new();
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() {
        return Ok(out);
    }
    for (i, l) in body.split('\n').enumerate() {
        let parsed = serde_json::from_str::<JsonEntry>(l)
            .map_err(|_| "invalid JSON line".to_string())
            .and_then(|j| LedgerEntry::try_from(j).map_err(str::to_string))
            .and_then(|e| {
                if line(&e) == l {
                    Ok(e)
                } else {
                    Err("non-canonical line".to_string())
                }
            });
        match parsed {
            Ok(e) => out.push(e),
            Err(reason) => return Err((out, i as u64, reason)),
        }
    }
    Ok(out)
}

/// Verify a JSON Lines export.
pub fn verify_jsonl(text: &str, pubkeys: &[PublicKey]) -> Report {
    match from_jsonl(text) {
        Ok(entries) => verify(&entries, pubkeys),
        Err((prefix, idx, reason)) => {
            prefix_then(prefix, idx, format!("line {idx}: {reason}"), pubkeys)
        }
    }
}

/// Verify a JSON Lines export given as raw bytes (invalid UTF-8 is reported at its line).
pub fn verify_jsonl_bytes(bytes: &[u8], pubkeys: &[PublicKey]) -> Report {
    match std::str::from_utf8(bytes) {
        Ok(text) => verify_jsonl(text, pubkeys),
        Err(e) => {
            let line = bytes[..e.valid_up_to()]
                .iter()
                .filter(|b| **b == b'\n')
                .count() as u64;
            // Text before the bad line is valid UTF-8; report an earlier problem if it has one.
            let start = bytes[..e.valid_up_to()]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |p| p + 1);
            let prefix = std::str::from_utf8(&bytes[..start])
                .ok()
                .and_then(|t| from_jsonl(t).ok())
                .unwrap_or_default();
            prefix_then(prefix, line, format!("line {line}: invalid UTF-8"), pubkeys)
        }
    }
}

/// CSV export with a header row. Object ids are `;`-separated hex (the clock-adjusted and
/// channel markers are shown in their own `clock_adjusted` and `via` columns instead).
pub fn to_csv(entries: &[LedgerEntry]) -> String {
    let mut out = String::from(
        "seq,ts,actor_kind,actor_id,op,object_ids,content_hash,prev_hash,sig,clock_adjusted,via\n",
    );
    for e in entries {
        let ids: Vec<String> = e.objects().iter().map(|i| hex::encode(i)).collect();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{}\n",
            e.seq,
            e.ts,
            e.actor.kind.name(),
            hex::encode(&e.actor.id),
            e.op.name(),
            ids.join(";"),
            hex::encode(&e.content_hash),
            hex::encode(&e.prev_hash),
            hex::encode(&e.sig),
            e.clock_adjusted(),
            e.via().map_or("", |v| v.name())
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Chain, Draft};
    use crate::signer::{Ed25519Signer, Signer};

    fn chain() -> (Chain, Ed25519Signer) {
        let s = Ed25519Signer::from_seed([5; 32]).expect("s");
        let mut c = Chain::new([1; 16], 10, &s).expect("c");
        for i in 0..5u8 {
            c.record(
                &s,
                Draft {
                    ts: 100 + i as i64,
                    actor: ActorId {
                        kind: ActorKind::Agent,
                        id: [i; 16],
                    },
                    op: Op::Other(900 + i as u64),
                    object_ids: vec![[i; 16], [i + 1; 16]],
                    content_hash: [i; 32],
                },
            )
            .expect("r");
        }
        (c, s)
    }

    #[test]
    fn jsonl_roundtrip_and_verify() {
        let (c, s) = chain();
        let text = to_jsonl(c.entries());
        assert_eq!(from_jsonl(&text).expect("parse"), c.entries());
        assert!(verify_jsonl(&text, &[s.public_key()]).ok);
        assert_eq!(text.lines().count(), 6);
    }

    #[test]
    fn jsonl_any_edit_is_reported_at_its_line() {
        let (c, s) = chain();
        let text = to_jsonl(c.entries());
        let pk = [s.public_key()];
        let edits = [
            ("\"op\":\"other:902\"", "\"op\":\"other:903\""),
            ("\"seq\":3,", "\"seq\": 3,"),
            (
                "\"actor_kind\":\"agent\",\"actor_kind_code\":1,\"actor_id\":\"04",
                "\"actor_kind\":\"agent\",\"actor_kind_code\":1,\"actor_id\":\"0A",
            ),
        ];
        for (from, to) in edits {
            let pos = text.find(from).expect("present");
            let want = text[..pos].matches('\n').count() as u64;
            let tampered = text.replacen(from, to, 1);
            assert_eq!(
                verify_jsonl(&tampered, &pk).first_bad_seq,
                Some(want),
                "{to}"
            );
        }
    }

    #[test]
    fn csv_has_header_and_rows() {
        let (c, _) = chain();
        let csv = to_csv(c.entries());
        let rows: Vec<&str> = csv.lines().collect();
        assert_eq!(rows.len(), 7);
        assert!(rows[0].starts_with("seq,ts,actor_kind"));
        assert!(rows[1].starts_with("0,10,device,"));
        assert!(rows[2].contains(",other:900,"));
        assert_eq!(rows[2].split(',').count(), 11);
        assert!(rows[2].ends_with(",false,"), "no channel marker: empty via");
    }
}
