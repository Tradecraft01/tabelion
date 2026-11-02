//! Chain verification. Structural checks run sequentially (cheap hashing); Ed25519 checks run
//! in parallel. The report names the *first* bad entry exactly.

use libsodium_rs::crypto_hash::sha256;

use crate::entry::{decode_chain, ActorKind, Hash, Id, LedgerEntry, Op, PublicKey};
use crate::keys::KeySet;
use crate::signer::{device_id, verify_sig};

/// Verification result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// True iff every entry is valid.
    pub ok: bool,
    /// Number of entries examined (parsed).
    pub entries: u64,
    /// First invalid entry (by position), if any.
    pub first_bad_seq: Option<u64>,
    /// Why it is invalid.
    pub reason: Option<String>,
    /// Space the chain belongs to (from genesis), if readable.
    pub space: Option<Id>,
    /// Hash of the last entry, when `ok`.
    pub head: Option<Hash>,
    /// Keys allowed to sign the next entry after key rotations, when `ok`.
    pub active_keys: Vec<PublicKey>,
}

impl Report {
    fn bad(entries: u64, seq: u64, reason: impl Into<String>, space: Option<Id>) -> Self {
        Self {
            ok: false,
            entries,
            first_bad_seq: Some(seq),
            reason: Some(reason.into()),
            space,
            head: None,
            active_keys: Vec::new(),
        }
    }
}

/// Apply `f` to every item using all cores (sequential for small inputs). Order preserved.
pub(crate) fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    if items.len() < 2048 || threads < 2 {
        return items.iter().map(&f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|c| s.spawn(|| c.iter().map(&f).collect::<Vec<R>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| match h.join() {
                Ok(v) => v,
                // Never drop a chunk silently: results would shift and misreport the bad seq.
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}

/// Verify a whole chain against the trusted signer keys.
///
/// Checks: genesis shape (seq 0, op Genesis, zero prev_hash, one object id = space,
/// actor/content_hash bound to the signing key); every later entry has `seq == position`,
/// is not a genesis, and `prev_hash == hash(previous)`; every signature verifies under a key
/// active at that seq (genesis: under the key it names). The active set starts as `pubkeys`;
/// each `KeyRotated` entry, which must be signed by an active key, replaces that key with the
/// new one from the next seq onward (see [`crate::keys`]).
pub fn verify(entries: &[LedgerEntry], pubkeys: &[PublicKey]) -> Report {
    let n = entries.len() as u64;
    let Some(g) = entries.first() else {
        return Report::bad(0, 0, "empty chain: missing genesis", None);
    };
    let space = g.object_ids.first().copied();
    if pubkeys.is_empty() {
        return Report::bad(n, 0, "no public keys supplied", space);
    }

    // Sequential structural pass.
    // Hashes are independent of each other: compute them in parallel.
    let hashes: Vec<Hash> = par_map(entries, LedgerEntry::hash);
    let mut structural: Option<(u64, String)> = None;
    for (i, e) in entries.iter().enumerate() {
        let i64_ = i as u64;
        let problem = if e.seq != i64_ {
            Some(format!("seq {} at position {i}", e.seq))
        } else if i == 0 {
            if e.op != Op::Genesis || e.prev_hash != [0; 32] || e.object_ids.len() != 1 {
                Some("malformed genesis".to_string())
            } else {
                None
            }
        } else if e.op == Op::Genesis {
            Some("genesis only at seq 0".to_string())
        } else if e.prev_hash != hashes[i - 1] {
            Some("prev_hash does not match hash of previous entry".to_string())
        } else {
            None
        };
        if let Some(p) = problem {
            structural = Some((i64_, p));
            break;
        }
    }
    let limit = structural
        .as_ref()
        .map(|(s, _)| *s as usize)
        .unwrap_or(entries.len());

    // Genesis binds the chain to its signing key.
    let genesis_key = pubkeys
        .iter()
        .find(|pk| sha256::hash(*pk) == g.content_hash);
    let genesis_ok = genesis_key.is_some_and(|pk| {
        g.actor.kind == ActorKind::Device
            && g.actor.id == device_id(pk)
            && verify_sig(pk, &hashes[0], &g.sig)
    });
    if limit > 0 && !genesis_ok {
        return Report::bad(n, 0, "genesis not signed by a supplied key", space);
    }

    // Key rotations are rare and change the key set: walk them sequentially. `epochs[k]` is
    // the key set in force from entry index `starts[k]`.
    let mut keys = KeySet::new(pubkeys);
    let mut starts = vec![1usize];
    let mut epochs = vec![keys.clone()];
    let mut rotation_failure: Option<(usize, &str)> = None;
    for i in 1..limit {
        if entries[i].op == Op::KeyRotated {
            if let Err(reason) = keys.apply_rotation(&entries[i], &hashes[i]) {
                rotation_failure = Some((i, reason));
                break;
            }
            starts.push(i + 1);
            epochs.push(keys.clone());
        }
    }
    let sig_limit = rotation_failure.map_or(limit, |(i, _)| i);

    // Parallel signature pass over the structurally valid prefix (rotations already checked).
    let idx: Vec<usize> = (1..sig_limit).collect();
    let sig_ok = par_map(&idx, |&i| {
        if entries[i].op == Op::KeyRotated {
            return true;
        }
        let epoch = starts.partition_point(|&s| s <= i) - 1;
        epochs[epoch].verifies(&hashes[i], &entries[i].sig)
    });
    if let Some(pos) = sig_ok.iter().position(|ok| !ok) {
        return Report::bad(n, idx[pos] as u64, "bad signature", space);
    }
    if let Some((i, reason)) = rotation_failure {
        return Report::bad(n, i as u64, reason, space);
    }
    if let Some((seq, reason)) = structural {
        return Report::bad(n, seq, reason, space);
    }
    Report {
        ok: true,
        entries: n,
        first_bad_seq: None,
        reason: None,
        space,
        head: hashes.last().copied(),
        active_keys: keys.active().to_vec(),
    }
}

/// Verify a `.tlc` byte stream (concatenated canonical CBOR entries).
pub fn verify_bytes(bytes: &[u8], pubkeys: &[PublicKey]) -> Report {
    match decode_chain(bytes) {
        Ok(entries) => verify(&entries, pubkeys),
        Err((prefix, idx, err)) => {
            prefix_then(prefix, idx, format!("undecodable entry: {err}"), pubkeys)
        }
    }
}

/// Report the first problem: inside the parsed prefix if any, else the unparsable entry.
pub(crate) fn prefix_then(
    prefix: Vec<LedgerEntry>,
    idx: u64,
    reason: String,
    pubkeys: &[PublicKey],
) -> Report {
    let r = verify(&prefix, pubkeys);
    if !r.ok && r.first_bad_seq.is_some_and(|s| s < idx) {
        return r;
    }
    Report::bad(idx, idx, reason, r.space)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Chain, Draft};
    use crate::entry::{encode_chain, ActorId};
    use crate::signer::{Ed25519Signer, Signer};

    fn chain(n: u8) -> (Chain, Ed25519Signer) {
        let s = Ed25519Signer::from_seed([3; 32]).expect("s");
        let mut c = Chain::new([9; 16], 0, &s).expect("c");
        for i in 0..n {
            c.record(
                &s,
                Draft {
                    ts: i as i64,
                    actor: ActorId {
                        kind: ActorKind::Member,
                        id: [i; 16],
                    },
                    op: Op::MemoryAccepted,
                    object_ids: vec![[i; 16]],
                    content_hash: [i; 32],
                },
            )
            .expect("r");
        }
        (c, s)
    }

    #[test]
    fn valid_chain() {
        let (c, s) = chain(10);
        let r = verify(c.entries(), &[s.public_key()]);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.entries, 11);
        assert_eq!(r.head, Some(c.head()));
        assert_eq!(r.space, Some([9; 16]));
        assert!(verify_bytes(&encode_chain(c.entries()), &[s.public_key()]).ok);
    }

    #[test]
    fn reports_exact_seq() {
        let (c, s) = chain(10);
        let pk = [s.public_key()];
        let mut e = c.entries().to_vec();
        e[6].content_hash[0] ^= 1;
        assert_eq!(
            verify(&e, &pk).first_bad_seq,
            Some(6),
            "content tamper → that entry's signature"
        );
        let mut e = c.entries().to_vec();
        e[4].sig[10] ^= 1;
        assert_eq!(verify(&e, &pk).first_bad_seq, Some(4));
        let mut e = c.entries().to_vec();
        e.remove(3);
        assert_eq!(verify(&e, &pk).first_bad_seq, Some(3), "deletion");
        let mut e = c.entries().to_vec();
        e.swap(2, 5);
        assert_eq!(verify(&e, &pk).first_bad_seq, Some(2), "reorder");
        let mut e = c.entries().to_vec();
        e[0].object_ids[0][0] ^= 1;
        assert_eq!(verify(&e, &pk).first_bad_seq, Some(0), "genesis tamper");
    }

    #[test]
    fn wrong_or_missing_keys() {
        let (c, _) = chain(3);
        let other = Ed25519Signer::from_seed([4; 32]).expect("o");
        assert_eq!(
            verify(c.entries(), &[other.public_key()]).first_bad_seq,
            Some(0)
        );
        assert_eq!(
            verify(c.entries(), &[]).reason.as_deref(),
            Some("no public keys supplied")
        );
        assert_eq!(verify(&[], &[other.public_key()]).first_bad_seq, Some(0));
    }

    #[test]
    fn par_map_preserves_order() {
        let v: Vec<u32> = (0..10_000).collect();
        assert_eq!(
            par_map(&v, |x| x * 2),
            v.iter().map(|x| x * 2).collect::<Vec<_>>()
        );
    }
}
