//! Attribution decisions (SPEC-05b review, ADR-0016 §5): whose material an import origin is
//! (a conversation, the memories file), as the owner decided it, so a re-import doesn't ask
//! again.
//!
//! Kept in the KeyStore namespace [`NS_ATTRIBUTION`] under `<space>/<origin hash>`, where the
//! origin hash is `hex(SHA-256("tabelion/v1/attribution\0" ‖ origin))`: the origin id itself is
//! not stored. Values are envelopes sealed with [`Vault::seal_record`], bound to their key (the
//! name given for "another person" is content). No event type: like rejection fingerprints,
//! these are the owner's import bookkeeping, not domain state. Each save is an owner ledger
//! entry `AttributionSet` (origin hash + tag, never the name) and a clear is
//! `AttributionCleared` (ADR-0018).

use std::collections::BTreeMap;

use libsodium_rs::crypto_hash::sha256;
use serde::{Deserialize, Serialize};
use tabelion_core::{Encrypted, KeyStore, KvOp, SpaceId, Store, Vault};

use crate::DoorError;

/// KeyStore namespace of attribution decisions.
pub const NS_ATTRIBUTION: &str = "attribution";

/// Most origins per lookup or save call.
pub const MAX_PER_CALL: usize = 1000;

/// Domain separator of the origin hash.
const DOMAIN: &[u8] = b"tabelion/v1/attribution\0";

/// Whose material an origin is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct Attribution {
    /// `me`, `other` or `roleplay`.
    pub tag: AttributionTag,
    /// For `other`: the name the owner gave (may be empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionTag {
    /// The owner's.
    Me,
    /// Another person's.
    Other,
    /// Fiction.
    Roleplay,
}

/// The stored record (sealed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    tag: AttributionTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    decided_at: i64,
}

/// `SHA-256(domain ‖ origin)`: the KeyStore key (hex) and the `AttributionSet` ledger
/// entry's `content_hash` (ADR-0018).
pub fn origin_digest(origin: &str) -> [u8; 32] {
    let mut b = Vec::with_capacity(DOMAIN.len() + origin.len());
    b.extend_from_slice(DOMAIN);
    b.extend_from_slice(origin.as_bytes());
    sha256::hash(&b)
}

/// `hex(SHA-256(domain ‖ origin))`.
pub fn origin_hash(origin: &str) -> String {
    origin_digest(origin)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn key(space: &SpaceId, origin: &str) -> String {
    format!("{space}/{}", origin_hash(origin))
}

/// An origin as sent by the CLI: 1–256 characters, no control characters.
pub fn origin_ok(o: &str) -> bool {
    (1..=256).contains(&o.chars().count()) && !o.chars().any(char::is_control)
}

impl Attribution {
    /// Validate: a name only for `other`, ≤ 64 characters, no control characters.
    pub fn valid(&self) -> bool {
        match (&self.tag, &self.name) {
            (AttributionTag::Other, Some(n)) => {
                n.chars().count() <= 64 && !n.chars().any(char::is_control)
            }
            (_, None) => true,
            _ => false,
        }
    }
}

/// The stored decisions for these origins (absent ones are left out).
pub async fn lookup<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
    origins: &[String],
) -> Result<BTreeMap<String, Attribution>, DoorError> {
    let mut out = BTreeMap::new();
    for o in origins {
        let k = key(space, o);
        let Some(raw) = vault.store().kv_get(NS_ATTRIBUTION, &k).await? else {
            continue;
        };
        let sealed: Encrypted =
            serde_json::from_slice(&raw).map_err(|_| DoorError::Corrupt("attribution record"))?;
        let pt = vault.open_record(space, NS_ATTRIBUTION, &k, &sealed)?;
        let r: Record =
            serde_json::from_slice(&pt).map_err(|_| DoorError::Corrupt("attribution record"))?;
        out.insert(
            o.clone(),
            Attribution {
                tag: r.tag,
                name: r.name,
            },
        );
    }
    Ok(out)
}

/// Save (replace) decisions, in one KeyStore batch. Returns how many.
pub async fn save<S: Store + KeyStore + Clone>(
    vault: &Vault<S>,
    space: &SpaceId,
    decisions: &[(String, Attribution)],
    now_ms: i64,
) -> Result<usize, DoorError> {
    let mut ops = Vec::with_capacity(decisions.len());
    for (o, d) in decisions {
        let k = key(space, o);
        let pt = zeroize::Zeroizing::new(
            serde_json::to_vec(&Record {
                tag: d.tag,
                name: d.name.clone(),
                decided_at: now_ms,
            })
            .map_err(|_| DoorError::Corrupt("attribution record"))?,
        );
        let sealed = vault.seal_record(space, NS_ATTRIBUTION, &k, &pt)?;
        ops.push(KvOp::Put {
            ns: NS_ATTRIBUTION.into(),
            key: k,
            value: serde_json::to_vec(&sealed)
                .map_err(|_| DoorError::Corrupt("attribution record"))?,
        });
    }
    let n = ops.len();
    let mut store = vault.store().clone();
    store.kv_batch(ops).await?;
    Ok(n)
}

/// Forget every decision of `space` (`tabelion review clear-attribution`). Returns how many.
pub async fn clear<S: Store + KeyStore + Clone>(
    vault: &Vault<S>,
    space: &SpaceId,
) -> Result<usize, DoorError> {
    let names: Vec<String> = vault
        .store()
        .kv_list(NS_ATTRIBUTION, &format!("{space}/"))
        .await?
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let n = names.len();
    let ops = names
        .into_iter()
        .map(|key| KvOp::Delete {
            ns: NS_ATTRIBUTION.into(),
            key,
        })
        .collect();
    let mut store = vault.store().clone();
    store.kv_batch(ops).await?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_hash_is_stable_and_hides_the_origin() {
        let h = origin_hash("c0000004-0000-4000-8000-000000000004");
        assert_eq!(h.len(), 64);
        assert_eq!(h, origin_hash("c0000004-0000-4000-8000-000000000004"));
        assert_ne!(h, origin_hash("c0000004-0000-4000-8000-000000000005"));
        assert!(!h.contains("c0000004"));
    }

    #[test]
    fn validation() {
        let other = |n: &str| Attribution {
            tag: AttributionTag::Other,
            name: Some(n.into()),
        };
        assert!(other("Jordan").valid());
        assert!(other("").valid());
        assert!(!other(&"x".repeat(65)).valid());
        assert!(!other("a\nb").valid());
        assert!(!Attribution {
            tag: AttributionTag::Me,
            name: Some("x".into())
        }
        .valid());
        assert!(Attribution {
            tag: AttributionTag::Roleplay,
            name: None
        }
        .valid());
        assert!(origin_ok("memories/abc"));
        assert!(!origin_ok(""));
        assert!(!origin_ok("a\u{0}b"));
        assert!(!origin_ok(&"x".repeat(257)));
    }

    #[test]
    fn wire_form() {
        let d: Attribution = serde_json::from_str(r#"{"tag":"other","name":"Sam"}"#).expect("ok");
        assert_eq!(d.tag, AttributionTag::Other);
        assert!(serde_json::from_str::<Attribution>(r#"{"tag":"boss"}"#).is_err());
        assert_eq!(
            serde_json::to_string(&Attribution {
                tag: AttributionTag::Me,
                name: None
            })
            .expect("ser"),
            r#"{"tag":"me"}"#
        );
    }
}
