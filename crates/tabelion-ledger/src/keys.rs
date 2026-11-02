//! Signing-key rotation (op `KeyRotated`, code 15; ADR-0008 §8).
//!
//! A `KeyRotated` entry maps the new key onto the frozen entry fields:
//!
//! | field          | value                                   |
//! |----------------|-----------------------------------------|
//! | `actor`        | `Device(device_id(previous key))`       |
//! | `object_ids`   | `[device_id(new key)]`                  |
//! | `content_hash` | the new Ed25519 public key (32 bytes)   |
//! | `sig`          | by the previous key                     |
//!
//! From the next seq onward the previous key is retired (it can never sign again in this
//! chain) and the new key is active. Other active keys are unaffected.

use crate::entry::{ActorId, ActorKind, Hash, LedgerEntry, Op, PublicKey, Sig};
use crate::signer::{device_id, verify_sig};

/// The keys allowed to sign the next entry, and those retired by rotation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeySet {
    active: Vec<PublicKey>,
    retired: Vec<PublicKey>,
}

impl KeySet {
    pub(crate) fn new(keys: &[PublicKey]) -> Self {
        let mut active = Vec::with_capacity(keys.len());
        for k in keys {
            if !active.contains(k) {
                active.push(*k);
            }
        }
        Self {
            active,
            retired: Vec::new(),
        }
    }

    pub(crate) fn active(&self) -> &[PublicKey] {
        &self.active
    }

    pub(crate) fn contains(&self, pk: &PublicKey) -> bool {
        self.active.contains(pk)
    }

    /// True iff `sig` over `hash` verifies under an active key.
    pub(crate) fn verifies(&self, hash: &Hash, sig: &Sig) -> bool {
        self.active.iter().any(|pk| verify_sig(pk, hash, sig))
    }

    /// Validate a `KeyRotated` entry (whose hash is `hash`) and apply it.
    pub(crate) fn apply_rotation(
        &mut self,
        e: &LedgerEntry,
        hash: &Hash,
    ) -> Result<(), &'static str> {
        let new = e.content_hash;
        let Some(idx) = self
            .active
            .iter()
            .position(|pk| verify_sig(pk, hash, &e.sig))
        else {
            return Err("key rotation not signed by an active key");
        };
        let old = self.active[idx];
        if e.actor
            != (ActorId {
                kind: ActorKind::Device,
                id: device_id(&old),
            })
            || e.object_ids != [device_id(&new)]
        {
            return Err("malformed key rotation");
        }
        if new == old || self.retired.contains(&new) {
            return Err("key rotation reuses a retired key");
        }
        self.active.remove(idx);
        if !self.active.contains(&new) {
            self.active.insert(idx, new);
        }
        self.retired.push(old);
        Ok(())
    }
}

/// Unsigned `KeyRotated` fields for rotating `previous` → `new` (the chain fills seq/prev/sig).
pub(crate) fn rotation_fields(
    previous: &PublicKey,
    new: &PublicKey,
) -> (ActorId, Op, Vec<[u8; 16]>, Hash) {
    (
        ActorId {
            kind: ActorKind::Device,
            id: device_id(previous),
        },
        Op::KeyRotated,
        vec![device_id(new)],
        *new,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signer::{Ed25519Signer, Signer};

    fn rotation(old: &Ed25519Signer, new: &PublicKey) -> (LedgerEntry, Hash) {
        let (actor, op, object_ids, content_hash) = rotation_fields(&old.public_key(), new);
        let mut e = LedgerEntry {
            seq: 1,
            ts: 0,
            actor,
            op,
            object_ids,
            content_hash,
            prev_hash: [0; 32],
            sig: [0; 64],
        };
        let h = e.hash();
        e.sig = old.sign_hash(&h).expect("sign");
        (e, h)
    }

    #[test]
    fn rotation_replaces_only_the_signing_key() {
        let a = Ed25519Signer::from_seed([1; 32]).expect("a");
        let b = Ed25519Signer::from_seed([2; 32]).expect("b");
        let c = Ed25519Signer::from_seed([3; 32]).expect("c");
        let mut ks = KeySet::new(&[a.public_key(), c.public_key(), a.public_key()]);
        assert_eq!(ks.active().len(), 2, "deduplicated");
        let (e, h) = rotation(&a, &b.public_key());
        ks.apply_rotation(&e, &h).expect("rotate");
        assert_eq!(ks.active(), &[b.public_key(), c.public_key()]);
        // The retired key can't come back, nor sign another rotation.
        assert_eq!(
            ks.apply_rotation(&e, &h),
            Err("key rotation not signed by an active key")
        );
        let (back, h) = rotation(&b, &a.public_key());
        assert_eq!(
            ks.apply_rotation(&back, &h),
            Err("key rotation reuses a retired key")
        );
        let (mut bad, _) = rotation(&c, &a.public_key());
        bad.object_ids = vec![[0; 16]];
        let h = bad.hash();
        bad.sig = c.sign_hash(&h).expect("sign");
        assert_eq!(ks.apply_rotation(&bad, &h), Err("malformed key rotation"));
    }
}
