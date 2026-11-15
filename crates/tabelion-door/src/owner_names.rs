//! The owner's names (SPEC-09 §7, owner's decision of 2026-11-13): the names a fact's subject
//! may use for the owner ("Iker", "Iker Pascual"). Set from "Treating '<Name>' as you" at
//! import, editable in settings, asked once in the first-run wizard (phase 2). The door uses
//! them to tell the owner's facts from other people's and to normalise "I …", "The user …" to
//! the first name.
//!
//! Kept beside the attribution decisions, in the KeyStore namespace [`NS_OWNER`] under
//! `<space>/names`, sealed with [`Vault::seal_record`] and bound to that key. No event and no
//! schema change, like the attribution decisions. Every change adds an owner ledger entry
//! `owner_names_set` carrying [`digest`] of the sealed value, never a name (ADR-0023 §2).

use serde::{Deserialize, Serialize};
use tabelion_core::{Encrypted, KeyStore, KvOp, SpaceId, Store, Vault};

use crate::DoorError;

/// KeyStore namespace of the owner's names.
pub const NS_OWNER: &str = "owner";

/// Most names stored.
pub const MAX_NAMES: usize = 8;

/// Longest name.
pub const MAX_NAME_CHARS: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    names: Vec<String>,
    set_at: i64,
}

fn key(space: &SpaceId) -> String {
    format!("{space}/names")
}

/// Clean and validate names: trimmed, inner whitespace collapsed, 1–64 characters, no control
/// characters, a letter in each, at most [`MAX_NAMES`], duplicates (ignoring case) removed.
pub fn clean(names: &[String]) -> Result<Vec<String>, DoorError> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
        if n.is_empty()
            || n.chars().count() > MAX_NAME_CHARS
            || n.chars().any(char::is_control)
            || !n.chars().any(char::is_alphabetic)
        {
            return Err(DoorError::Config(format!(
                "a name is 1–{MAX_NAME_CHARS} characters with a letter"
            )));
        }
        if !out.iter().any(|o| o.to_lowercase() == n.to_lowercase()) {
            out.push(n);
        }
    }
    if out.len() > MAX_NAMES {
        return Err(DoorError::Config(format!("at most {MAX_NAMES} names")));
    }
    Ok(out)
}

/// The stored names (empty when none).
pub async fn load<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
) -> Result<Vec<String>, DoorError> {
    let k = key(space);
    let Some(raw) = vault.store().kv_get(NS_OWNER, &k).await? else {
        return Ok(Vec::new());
    };
    let sealed: Encrypted =
        serde_json::from_slice(&raw).map_err(|_| DoorError::Corrupt("owner names"))?;
    let pt = vault.open_record(space, NS_OWNER, &k, &sealed)?;
    let r: Record = serde_json::from_slice(&pt).map_err(|_| DoorError::Corrupt("owner names"))?;
    Ok(r.names)
}

/// The `owner_names_set` content hash (ADR-0023 §2): of the sealed value as stored (`None`:
/// the names were cleared). Never an unkeyed hash of the names themselves.
pub fn digest(sealed: Option<&[u8]>) -> tabelion_ledger::Hash {
    match sealed {
        Some(v) => {
            let mut b = b"tabelion/v1/owner-names\0".to_vec();
            b.extend_from_slice(v);
            libsodium_rs::crypto_hash::sha256::hash(&b)
        }
        None => libsodium_rs::crypto_hash::sha256::hash(b"tabelion.v1/owner-names-cleared"),
    }
}

/// Replace the stored names (an empty list deletes them). Returns the sealed value stored
/// (`None` when cleared).
pub async fn save<S: Store + KeyStore + Clone>(
    vault: &Vault<S>,
    space: &SpaceId,
    names: &[String],
    now_ms: i64,
) -> Result<Option<Vec<u8>>, DoorError> {
    let k = key(space);
    let mut stored = None;
    let op = if names.is_empty() {
        KvOp::Delete {
            ns: NS_OWNER.into(),
            key: k,
        }
    } else {
        let pt = zeroize::Zeroizing::new(
            serde_json::to_vec(&Record {
                names: names.to_vec(),
                set_at: now_ms,
            })
            .map_err(|_| DoorError::Corrupt("owner names"))?,
        );
        let sealed = vault.seal_record(space, NS_OWNER, &k, &pt)?;
        let value = serde_json::to_vec(&sealed).map_err(|_| DoorError::Corrupt("owner names"))?;
        stored = Some(value.clone());
        KvOp::Put {
            ns: NS_OWNER.into(),
            key: k,
            value,
        }
    };
    let mut store = vault.store().clone();
    store.kv_batch(vec![op]).await?;
    Ok(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned_and_bounded() {
        let v = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            clean(&v(&["  Iker   Pascual ", "iker pascual", "Iker"])).expect("ok"),
            v(&["Iker Pascual", "Iker"])
        );
        assert!(clean(&v(&[""])).is_err());
        assert!(clean(&v(&["123"])).is_err());
        assert!(clean(&v(&["a\u{7}b"])).is_err());
        assert!(clean(&v(&[&"x".repeat(65)])).is_err());
        let many: Vec<String> = (0..9).map(|i| format!("Name{i}")).collect();
        assert!(clean(&many).is_err());
    }
}
