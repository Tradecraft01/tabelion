//! Value types shared by events and projections.

use serde::{Deserialize, Serialize};

use crate::error::ProjectionError;

/// Maximum length of a label or policy name.
pub const MAX_LABEL_LEN: usize = 64;

/// A scoping label (e.g. `health`, `work:acme`). Labels drive grant scoping in the door.
///
/// Conservative charset: 1–64 chars of `[a-z0-9]` plus `-_:./`, starting with `[a-z0-9]`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Label(String);

impl Label {
    /// Validate and construct a label.
    pub fn new(s: impl Into<String>) -> Result<Self, ProjectionError> {
        let s = s.into();
        if is_valid_name(&s) {
            Ok(Self(s))
        } else {
            Err(ProjectionError::Invalid("label"))
        }
    }

    /// The label text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) fn is_valid_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_LABEL_LEN
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'-' | b'_' | b':' | b'.' | b'/')
        })
}

impl TryFrom<String> for Label {
    type Error = ProjectionError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Label::new(s)
    }
}

impl From<Label> for String {
    fn from(l: Label) -> Self {
        l.0
    }
}

/// Sort and de-duplicate a label list (canonical form stored in events).
pub fn normalize_labels(mut labels: Vec<Label>) -> Vec<Label> {
    labels.sort();
    labels.dedup();
    labels
}

/// Kind of space. Family and Team are the same model with different defaults (NEVER-BREAK §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
    /// One member.
    Personal,
    /// Family space.
    Family,
    /// Team space.
    Team,
}

/// Licence metadata carried by every space (NEVER-BREAK §9). Default: private.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Licence {
    /// Not licensed for any use beyond the space's members.
    #[default]
    Private,
}

/// Member role within a space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Owner (at least one active owner per space).
    Owner,
    /// Administrator.
    Admin,
    /// Regular member.
    Member,
    /// Child (family spaces).
    Child,
    /// Agent acting as a member.
    Agent,
}

/// Memory type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    /// A fact.
    Fact,
    /// A preference.
    Preference,
    /// Something that happened.
    Event,
    /// A decision.
    Decision,
    /// Reference to a document.
    DocumentRef,
}

/// Provenance of a memory (NEVER-BREAK §9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// Where it came from (e.g. `manual`, `import:chatgpt`, `door`).
    pub source: String,
    /// Who produced it (member or agent id, as text).
    pub actor: String,
    /// When it was produced at the source (unix millis).
    pub ts: i64,
    /// How it was derived (e.g. `verbatim`, `summary`).
    pub derivation: String,
    /// Where in the source it came from, e.g. the conversation id of an import (schema v5,
    /// ADR-0013; before v5 it was appended to `source` as `import:<vendor>:<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_ref: Option<String>,
    /// The memory this one replaces (accept with other labels; schema v5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<crate::ids::MemoryId>,
}

impl Provenance {
    /// Provenance with no `origin_ref` / `supersedes`.
    pub fn new(
        source: impl Into<String>,
        actor: impl Into<String>,
        ts: i64,
        derivation: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            actor: actor.into(),
            ts,
            derivation: derivation.into(),
            origin_ref: None,
            supersedes: None,
        }
    }

    /// v4 → v5: `import:<vendor>:<ref>` becomes `source: import:<vendor>`, `origin_ref: <ref>`.
    /// Idempotent; anything else is unchanged. Returns whether it changed.
    pub fn split_legacy_import(&mut self) -> bool {
        if self.origin_ref.is_some() {
            return false;
        }
        let Some(rest) = self.source.strip_prefix("import:") else {
            return false;
        };
        let Some((vendor, origin)) = rest.split_once(':') else {
            return false;
        };
        if vendor.is_empty() || origin.is_empty() {
            return false;
        }
        let (vendor, origin) = (vendor.to_owned(), origin.to_owned());
        self.source = format!("import:{vendor}");
        self.origin_ref = Some(origin);
        true
    }

    pub(crate) fn validate(&self) -> Result<(), ProjectionError> {
        if self.source.is_empty() || self.actor.is_empty() || self.derivation.is_empty() {
            return Err(ProjectionError::Invalid("provenance"));
        }
        Ok(())
    }
}

/// Operations a grant permits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ops {
    /// Read memories.
    pub read: bool,
    /// Propose memories.
    pub write: bool,
    /// Declare actions.
    pub act: bool,
}

/// Why a memory was forgotten, when it is not a plain forget (schema v5, ADR-0013).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgetReason {
    /// Replaced by an accepted copy with other labels (its `provenance.supersedes` names it).
    Relabel,
}

/// How long a grant lasts beyond its TTL (event schema v4, ADR-0012).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// Until its TTL ends or it is revoked (every grant before v4).
    #[default]
    Standing,
    /// "Allow once": bound to the requesting client's connection to the door; ends when that
    /// connection closes (the daemon revokes it, and revokes leftovers at start) or after its
    /// TTL (at most [`SESSION_MAX_TTL_SECS`]), whichever comes first.
    Session,
}

impl GrantScope {
    /// True for [`GrantScope::Standing`] (omitted on the wire, so standing grants encode as in v3).
    pub fn is_standing(&self) -> bool {
        *self == GrantScope::Standing
    }
}

/// Longest TTL of a [`GrantScope::Session`] grant (one hour).
pub const SESSION_MAX_TTL_SECS: u64 = 3600;

/// Limits carried by a grant. `None` means "no limit of this kind"; enforcement is the door's
/// job (SPEC-04).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Max calls per minute.
    pub rate_per_min: Option<u32>,
    /// Budget (opaque units, e.g. tokens).
    pub budget: Option<u64>,
    /// Max total calls.
    pub count: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_validation() {
        assert!(Label::new("health").is_ok());
        assert!(Label::new("work:acme/q3.plan_b-1").is_ok());
        assert!(Label::new("").is_err());
        assert!(Label::new("Upper").is_err());
        assert!(Label::new("-lead").is_err());
        assert!(Label::new("has space").is_err());
        assert!(Label::new("a".repeat(65)).is_err());
        assert!(Label::new("a".repeat(64)).is_ok());
    }

    #[test]
    fn label_deserialisation_validates() {
        assert!(serde_json::from_str::<Label>("\"ok\"").is_ok());
        assert!(serde_json::from_str::<Label>("\"NOT OK\"").is_err());
    }

    #[test]
    fn normalize_sorts_and_dedups() {
        let l = |s: &str| Label::new(s).expect("label");
        assert_eq!(
            normalize_labels(vec![l("b"), l("a"), l("b")]),
            vec![l("a"), l("b")]
        );
    }

    #[test]
    fn licence_defaults_to_private() {
        assert_eq!(Licence::default(), Licence::Private);
        assert_eq!(
            serde_json::to_string(&Licence::Private).expect("ser"),
            "\"private\""
        );
    }

    #[test]
    fn provenance_requires_fields() {
        let p = Provenance {
            source: "manual".into(),
            actor: "a".into(),
            ts: 0,
            derivation: "verbatim".into(),
            origin_ref: None,
            supersedes: None,
        };
        assert!(p.validate().is_ok());
        assert!(Provenance {
            source: String::new(),
            ..p
        }
        .validate()
        .is_err());
    }
}
