//! A per-space chain: genesis + signed, hash-linked entries.

use libsodium_rs::crypto_hash::sha256;

use crate::entry::{ActorId, ActorKind, Hash, Id, LedgerEntry, Op, PublicKey};
use crate::keys::{rotation_fields, KeySet};
use crate::signer::{device_id, Signer};
use crate::verify::{par_map, verify};
use crate::LedgerError;

/// Fields the caller supplies for a new entry; the chain fills `seq`, `prev_hash`, `sig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    /// Unix milliseconds.
    pub ts: i64,
    /// Who.
    pub actor: ActorId,
    /// What (not `Genesis`).
    pub op: Op,
    /// Which objects (ids only).
    pub object_ids: Vec<Id>,
    /// SHA-256 of the content involved.
    pub content_hash: Hash,
}

/// The genesis entry for `space`, signed by `signer`:
/// `seq 0, op Genesis, actor = Device(device_id(pk)), object_ids = [space],
///  content_hash = SHA-256(pk), prev_hash = 0`.
pub fn genesis(space: Id, ts: i64, signer: &dyn Signer) -> Result<LedgerEntry, LedgerError> {
    let pk = signer.public_key();
    let mut e = LedgerEntry {
        seq: 0,
        ts,
        actor: ActorId {
            kind: ActorKind::Device,
            id: device_id(&pk),
        },
        op: Op::Genesis,
        object_ids: vec![space],
        content_hash: sha256::hash(&pk),
        prev_hash: [0; 32],
        sig: [0; 64],
    };
    e.sig = signer.sign_hash(&e.hash())?;
    Ok(e)
}

/// An in-memory chain that only grows by valid entries.
#[derive(Clone, Debug)]
pub struct Chain {
    space: Id,
    entries: Vec<LedgerEntry>,
    head: Hash,
    keys: KeySet,
}

impl Chain {
    /// Start a chain for `space` with a genesis entry signed by `signer`.
    pub fn new(space: Id, ts: i64, signer: &dyn Signer) -> Result<Self, LedgerError> {
        let g = genesis(space, ts, signer)?;
        Ok(Self {
            space,
            head: g.hash(),
            entries: vec![g],
            keys: KeySet::new(&[signer.public_key()]),
        })
    }

    /// Load existing entries after a full verification against `pubkeys` (trusted keys; key
    /// rotations recorded in the chain are honoured).
    pub fn from_entries(
        entries: Vec<LedgerEntry>,
        pubkeys: &[PublicKey],
    ) -> Result<Self, LedgerError> {
        let report = verify(&entries, pubkeys);
        if !report.ok {
            return Err(LedgerError::Invalid {
                seq: report.first_bad_seq.unwrap_or(0),
                reason: report.reason.unwrap_or_default(),
            });
        }
        let space = entries
            .first()
            .and_then(|g| g.object_ids.first())
            .copied()
            .unwrap_or_default();
        let head = entries.last().map(LedgerEntry::hash).unwrap_or_default();
        Ok(Self {
            space,
            entries,
            head,
            keys: KeySet::new(&report.active_keys),
        })
    }

    /// Space this chain belongs to.
    pub fn space(&self) -> Id {
        self.space
    }

    /// All entries, genesis first.
    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    /// Hash of the last entry.
    pub fn head(&self) -> Hash {
        self.head
    }

    /// Number of entries including genesis.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Keys currently allowed to sign the next entry.
    pub fn active_keys(&self) -> &[PublicKey] {
        self.keys.active()
    }

    /// Always false: a chain has at least its genesis.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append a pre-signed entry. Validates `seq == len`, `prev_hash == hash(last)`, that it is
    /// not a second genesis, and its signature against the active keys. A `KeyRotated` entry
    /// must be well-formed and signed by the key it retires.
    pub fn append(&mut self, entry: LedgerEntry) -> Result<&LedgerEntry, LedgerError> {
        let seq = self.entries.len() as u64;
        let fail = |reason: &str| LedgerError::Invalid {
            seq,
            reason: reason.into(),
        };
        if entry.seq != seq {
            return Err(fail("unexpected seq"));
        }
        if entry.prev_hash != self.head {
            return Err(fail("prev_hash does not match hash of previous entry"));
        }
        if entry.op == Op::Genesis {
            return Err(fail("genesis only at seq 0"));
        }
        let h = entry.hash();
        if entry.op == Op::KeyRotated {
            let mut keys = self.keys.clone();
            keys.apply_rotation(&entry, &h).map_err(fail)?;
            self.keys = keys;
        } else if !self.keys.verifies(&h, &entry.sig) {
            return Err(fail("bad signature"));
        }
        self.head = h;
        self.entries.push(entry);
        self.entries.last().ok_or_else(|| fail("empty"))
    }

    fn unsigned(&self, seq: u64, prev_hash: Hash, d: Draft) -> Result<LedgerEntry, LedgerError> {
        if d.op == Op::Genesis {
            return Err(LedgerError::Invalid {
                seq,
                reason: "genesis only at seq 0".into(),
            });
        }
        Ok(LedgerEntry {
            seq,
            ts: d.ts,
            actor: d.actor,
            op: d.op,
            object_ids: d.object_ids,
            content_hash: d.content_hash,
            prev_hash,
            sig: [0; 64],
        })
    }

    /// Build, sign and append one entry.
    pub fn record(
        &mut self,
        signer: &dyn Signer,
        draft: Draft,
    ) -> Result<&LedgerEntry, LedgerError> {
        let mut e = self.unsigned(self.entries.len() as u64, self.head, draft)?;
        e.sig = signer.sign_hash(&e.hash())?;
        self.append(e)
    }

    /// Rotate the device signing key: append a `KeyRotated` entry signed by `current` (an
    /// active key) naming `new_pubkey`. From the next entry on, `current` is retired.
    pub fn rotate_key(
        &mut self,
        current: &dyn Signer,
        new_pubkey: PublicKey,
        ts: i64,
    ) -> Result<&LedgerEntry, LedgerError> {
        let (actor, op, object_ids, content_hash) =
            rotation_fields(&current.public_key(), &new_pubkey);
        self.record(
            current,
            Draft {
                ts,
                actor,
                op,
                object_ids,
                content_hash,
            },
        )
    }

    /// Build and append many entries: hashes are chained sequentially (they do not depend on
    /// signatures), signatures are computed in parallel. All-or-nothing.
    pub fn record_batch(
        &mut self,
        signer: &dyn Signer,
        drafts: Vec<Draft>,
    ) -> Result<(), LedgerError> {
        let seq = self.entries.len() as u64;
        if !self.keys.contains(&signer.public_key()) {
            return Err(LedgerError::Invalid {
                seq,
                reason: "unknown signer".into(),
            });
        }
        if drafts.iter().any(|d| d.op == Op::KeyRotated) {
            return Err(LedgerError::Invalid {
                seq,
                reason: "key rotation is not batchable; use rotate_key".into(),
            });
        }
        let mut prev = self.head;
        let mut batch = Vec::with_capacity(drafts.len());
        let mut hashes = Vec::with_capacity(drafts.len());
        for (seq, d) in (self.entries.len() as u64..).zip(drafts) {
            let e = self.unsigned(seq, prev, d)?;
            prev = e.hash();
            hashes.push(prev);
            batch.push(e);
        }
        let sigs = par_map(&hashes, |h| signer.sign_hash(h));
        for (e, s) in batch.iter_mut().zip(sigs) {
            e.sig = s?;
        }
        self.head = prev;
        self.entries.extend(batch);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signer::Ed25519Signer;

    fn draft(i: u8) -> Draft {
        Draft {
            ts: 1000 + i as i64,
            actor: ActorId {
                kind: ActorKind::Agent,
                id: [i; 16],
            },
            op: Op::ContextSearched,
            object_ids: vec![[i; 16]],
            content_hash: [i; 32],
        }
    }

    #[test]
    fn record_and_append_validate_linkage() {
        let s = Ed25519Signer::from_seed([1; 32]).expect("s");
        let mut c = Chain::new([7; 16], 0, &s).expect("chain");
        c.record(&s, draft(1)).expect("record");
        assert_eq!(c.len(), 2);
        assert_eq!(c.entries()[1].prev_hash, c.entries()[0].hash());
        assert_eq!(c.head(), c.entries()[1].hash());
        assert_eq!(c.space(), [7; 16]);

        let mut bad = c.entries()[1].clone();
        bad.seq = 2;
        assert!(
            matches!(c.append(bad.clone()), Err(LedgerError::Invalid { reason, .. }) if reason.contains("prev_hash"))
        );
        bad.prev_hash = c.head();
        assert!(
            matches!(c.append(bad.clone()), Err(LedgerError::Invalid { reason, .. }) if reason.contains("signature"))
        );
        let other = Ed25519Signer::from_seed([2; 32]).expect("o");
        assert!(c.record(&other, draft(2)).is_err(), "unknown signer");
        let mut g = draft(3);
        g.op = Op::Genesis;
        assert!(c.record(&s, g).is_err(), "second genesis");
        assert_eq!(c.len(), 2, "failed appends leave no trace");
    }

    #[test]
    fn batch_equals_sequential() {
        let s = Ed25519Signer::from_seed([1; 32]).expect("s");
        let mut a = Chain::new([7; 16], 0, &s).expect("a");
        let mut b = a.clone();
        for i in 0..50 {
            a.record(&s, draft(i)).expect("record");
        }
        b.record_batch(&s, (0..50).map(draft).collect())
            .expect("batch");
        assert_eq!(
            a.entries(),
            b.entries(),
            "Ed25519 is deterministic; batch must be identical"
        );
        assert!(b
            .record_batch(
                &Ed25519Signer::from_seed([2; 32]).expect("o"),
                vec![draft(1)]
            )
            .is_err());
    }

    #[test]
    fn from_entries_verifies() {
        let s = Ed25519Signer::from_seed([1; 32]).expect("s");
        let mut c = Chain::new([7; 16], 0, &s).expect("c");
        c.record(&s, draft(1)).expect("r");
        let loaded = Chain::from_entries(c.entries().to_vec(), &[s.public_key()]).expect("load");
        assert_eq!(loaded.head(), c.head());
        let mut tampered = c.entries().to_vec();
        tampered[1].ts += 1;
        assert!(matches!(
            Chain::from_entries(tampered, &[s.public_key()]),
            Err(LedgerError::Invalid { seq: 1, .. })
        ));
    }
}
