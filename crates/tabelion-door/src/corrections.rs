//! The owner's corrections, counted by direction (SPEC-09 §6, ADR-0024 §6): how often a fact
//! Tabelion placed was wrong about sensitivity. Numbers only, kept sealed in the KeyStore
//! namespace [`NS_CORRECTIONS`] under `<space>/counts`; no text, no ledger entry of their own
//! (the relabel or accept that caused them has one). `tabelion doctor` and the dry-run print
//! them; the one that matters is [`Counts::ready_to_sensitive`] (target 0).

use serde::{Deserialize, Serialize};
use tabelion_core::{Encrypted, KeyStore, KvOp, Label, SpaceId, Store, Vault};

use crate::DoorError;

/// KeyStore namespace of the counters.
pub const NS_CORRECTIONS: &str = "corrections";

/// The counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// An accepted fact with no protected label was given one: placed in Ready (or accepted
    /// as general), later marked sensitive. Target 0.
    #[serde(default)]
    pub ready_to_sensitive: u64,
    /// A proposal was accepted with a protected label it did not carry ("Sensitive" on an
    /// Ask fact).
    #[serde(default)]
    pub ask_to_sensitive: u64,
    /// Every protected label was removed from an accepted fact ("not sensitive" on a Locked
    /// fact).
    #[serde(default)]
    pub not_sensitive: u64,
}

/// Which way a correction went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Correction {
    /// See [`Counts::ready_to_sensitive`].
    ReadyToSensitive,
    /// See [`Counts::ask_to_sensitive`].
    AskToSensitive,
    /// See [`Counts::not_sensitive`].
    NotSensitive,
}

fn protected(labels: &[Label]) -> bool {
    labels
        .iter()
        .any(|l| tabelion_core::vocabulary::is_protected(l.as_str()))
}

/// The correction an owner relabel of an accepted memory makes, if any.
pub fn of_relabel(old: &[Label], new: &[Label]) -> Option<Correction> {
    match (protected(old), protected(new)) {
        (false, true) => Some(Correction::ReadyToSensitive),
        (true, false) => Some(Correction::NotSensitive),
        _ => None,
    }
}

/// The correction accepting a proposal with `new` labels makes, if any: a protected label the
/// proposal did not carry.
pub fn of_accept(proposed: &[Label], new: &[Label]) -> Option<Correction> {
    new.iter()
        .any(|l| tabelion_core::vocabulary::is_protected(l.as_str()) && !proposed.contains(l))
        .then_some(Correction::AskToSensitive)
}

fn key(space: &SpaceId) -> String {
    format!("{space}/counts")
}

/// The counters (zeros when none).
pub async fn load<S: Store + KeyStore>(
    vault: &Vault<S>,
    space: &SpaceId,
) -> Result<Counts, DoorError> {
    let k = key(space);
    let Some(raw) = vault.store().kv_get(NS_CORRECTIONS, &k).await? else {
        return Ok(Counts::default());
    };
    let sealed: Encrypted =
        serde_json::from_slice(&raw).map_err(|_| DoorError::Corrupt("corrections"))?;
    let pt = vault.open_record(space, NS_CORRECTIONS, &k, &sealed)?;
    serde_json::from_slice(&pt).map_err(|_| DoorError::Corrupt("corrections"))
}

/// Count one correction.
pub async fn bump<S: Store + KeyStore + Clone>(
    vault: &Vault<S>,
    space: &SpaceId,
    c: Correction,
) -> Result<Counts, DoorError> {
    let mut n = load(vault, space).await?;
    match c {
        Correction::ReadyToSensitive => n.ready_to_sensitive += 1,
        Correction::AskToSensitive => n.ask_to_sensitive += 1,
        Correction::NotSensitive => n.not_sensitive += 1,
    }
    let k = key(space);
    let pt = serde_json::to_vec(&n).map_err(|_| DoorError::Corrupt("corrections"))?;
    let sealed = vault.seal_record(space, NS_CORRECTIONS, &k, &pt)?;
    let value = serde_json::to_vec(&sealed).map_err(|_| DoorError::Corrupt("corrections"))?;
    let mut store = vault.store().clone();
    store
        .kv_batch(vec![KvOp::Put {
            ns: NS_CORRECTIONS.into(),
            key: k,
            value,
        }])
        .await?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(xs: &[&str]) -> Vec<Label> {
        xs.iter().map(|x| Label::new(*x).expect("label")).collect()
    }

    #[test]
    fn directions() {
        assert_eq!(
            of_relabel(&l(&["food"]), &l(&["food", "health"])),
            Some(Correction::ReadyToSensitive)
        );
        assert_eq!(
            of_relabel(&l(&["health"]), &l(&["preferences"])),
            Some(Correction::NotSensitive)
        );
        assert_eq!(of_relabel(&l(&["health"]), &l(&["mental"])), None);
        assert_eq!(of_relabel(&l(&["food"]), &l(&["travel"])), None);
        assert_eq!(
            of_accept(&l(&[]), &l(&["finance"])),
            Some(Correction::AskToSensitive)
        );
        assert_eq!(of_accept(&l(&["finance"]), &l(&["finance"])), None);
        assert_eq!(of_accept(&l(&["food"]), &l(&["work"])), None);
    }
}
