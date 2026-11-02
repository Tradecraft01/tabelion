//! object_key: one per memory, wrapped by the space's object-wrap key. Destroying the wrapped
//! object key crypto-shreds the memory body (NEVER-BREAK §1).

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{random32, KeyResolver, SealingKey, KEY_LEN};
use crate::envelope::Encrypted;
use crate::error::{CryptoError, ProjectionError};
use crate::ids::{MemoryId, SpaceId};
use crate::model::{normalize_labels, Label};

/// The part of a memory sealed under its object key (and shredded by `forget`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBody {
    /// Text.
    pub content: String,
    /// Labels (sorted, de-duplicated).
    pub labels: Vec<Label>,
}

impl MemoryBody {
    /// Validate content and label normalisation.
    pub fn validate(&self) -> Result<(), ProjectionError> {
        if self.content.is_empty() {
            return Err(ProjectionError::Invalid("empty content"));
        }
        if self.labels != normalize_labels(self.labels.clone()) {
            return Err(ProjectionError::Invalid("labels not normalized"));
        }
        Ok(())
    }
}

fn ad(tag: &[u8], space: &SpaceId, memory: &MemoryId) -> Vec<u8> {
    let mut v = Vec::with_capacity(tag.len() + 32);
    v.extend_from_slice(tag);
    v.extend_from_slice(space.as_bytes());
    v.extend_from_slice(memory.as_bytes());
    v
}

const AD_BODY: &[u8] = b"tabelion.memory.body.v1";
const AD_WRAP: &[u8] = b"tabelion.object.key.v1";

/// A per-object key.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct ObjectKey([u8; KEY_LEN]);

impl ObjectKey {
    /// Fresh random object key.
    pub fn generate() -> Result<Self, CryptoError> {
        random32().map(Self)
    }

    fn sealing(&self) -> Result<SealingKey, CryptoError> {
        SealingKey::new(self.0)
    }

    /// Wrap under the space's object-wrap key (envelope kid = space kid).
    pub fn wrap(
        &self,
        wrap_key: &SealingKey,
        space: &SpaceId,
        memory: &MemoryId,
    ) -> Result<Encrypted, CryptoError> {
        Encrypted::seal(wrap_key, &self.0, &ad(AD_WRAP, space, memory))
    }

    /// Unwrap with any object-wrap key known to `ring` (current or retired generation).
    pub fn unwrap(
        ring: &(impl KeyResolver + ?Sized),
        wrapped: &Encrypted,
        space: &SpaceId,
        memory: &MemoryId,
    ) -> Result<Self, CryptoError> {
        let pt = wrapped.open(ring, &ad(AD_WRAP, space, memory))?;
        if pt.len() != KEY_LEN {
            return Err(CryptoError::Decrypt);
        }
        let mut k = [0u8; KEY_LEN];
        k.copy_from_slice(&pt);
        Ok(Self(k))
    }

    /// Seal a memory body under this key.
    pub fn seal_body(
        &self,
        body: &MemoryBody,
        space: &SpaceId,
        memory: &MemoryId,
    ) -> Result<Encrypted, CryptoError> {
        let pt = Zeroizing::new(serde_json::to_vec(body).map_err(|_| CryptoError::Encrypt)?);
        Encrypted::seal(&self.sealing()?, &pt, &ad(AD_BODY, space, memory))
    }

    /// Open a memory body sealed under this key.
    pub fn open_body(
        &self,
        sealed: &Encrypted,
        space: &SpaceId,
        memory: &MemoryId,
    ) -> Result<MemoryBody, CryptoError> {
        let pt = sealed.open(&self.sealing()?, &ad(AD_BODY, space, memory))?;
        serde_json::from_slice(&pt).map_err(|_| CryptoError::Decrypt)
    }
}

impl std::fmt::Debug for ObjectKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObjectKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SpaceKey;

    fn body() -> MemoryBody {
        MemoryBody {
            content: "likes tea".into(),
            labels: vec![Label::new("food").expect("l")],
        }
    }

    #[test]
    fn wrap_seal_roundtrip_and_binding() {
        let (s, m) = (SpaceId::new(), MemoryId::new());
        let space_key = SpaceKey::generate().expect("sk");
        let wk = space_key.object_wrap_key().expect("wk");
        let ok = ObjectKey::generate().expect("ok");
        let sealed = ok.seal_body(&body(), &s, &m).expect("seal");
        let wrapped = ok.wrap(&wk, &s, &m).expect("wrap");
        let back = ObjectKey::unwrap(&wk, &wrapped, &s, &m).expect("unwrap");
        assert_eq!(back.open_body(&sealed, &s, &m).expect("open"), body());
        assert!(
            ok.open_body(&sealed, &s, &MemoryId::new()).is_err(),
            "bound to memory id"
        );
        assert!(
            ObjectKey::unwrap(&wk, &wrapped, &SpaceId::new(), &m).is_err(),
            "bound to space"
        );
        // The space key alone (payload or wrap key) cannot open the body.
        assert!(sealed
            .open(&space_key.payload_key().expect("p"), b"")
            .is_err());
        assert!(sealed.open(&wk, b"").is_err());
    }

    #[test]
    fn body_validation() {
        assert!(body().validate().is_ok());
        assert!(MemoryBody {
            content: String::new(),
            ..body()
        }
        .validate()
        .is_err());
        let l = |s: &str| Label::new(s).expect("l");
        assert!(MemoryBody {
            labels: vec![l("b"), l("a")],
            ..body()
        }
        .validate()
        .is_err());
    }
}
