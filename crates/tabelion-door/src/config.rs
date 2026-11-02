//! Door configuration: which space it serves and which agents it knows.
//!
//! Agent identity (SPEC-04 §3): each MCP client is configured with an agent *name* (command
//! argument) and a secret *key* (environment). The config stores only `SHA-256(key)`. A client
//! with no name, an unknown name or a wrong key is [`Identity::Unknown`] and can only call
//! `request_grant`. The config holds no secrets and no content (redaction strings live in the
//! encrypted space policy `redaction`).

use std::path::Path;

use libsodium_rs::crypto_hash::sha256;
use serde::{Deserialize, Serialize};
use tabelion_core::{AgentId, SpaceId};
use tabelion_ledger::hex;

use crate::DoorError;

/// One configured agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentEntry {
    /// Name used in the client's launch command (`--agent <name>`).
    pub name: String,
    /// Stable agent id (grants are issued to it).
    pub agent_id: AgentId,
    /// Hex SHA-256 of the agent key.
    pub key_sha256: String,
}

/// Door configuration file (`door.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoorConfig {
    /// Space served (default: the owner's personal space).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
    /// Known agents.
    #[serde(default)]
    pub agents: Vec<AgentEntry>,
}

/// Who is calling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    /// A configured agent that presented its key.
    Known {
        /// Configured name.
        name: String,
        /// Agent id.
        agent_id: AgentId,
    },
    /// Anyone else.
    Unknown,
}

impl Identity {
    /// The agent id, if known.
    pub fn agent_id(&self) -> Option<AgentId> {
        match self {
            Identity::Known { agent_id, .. } => Some(*agent_id),
            Identity::Unknown => None,
        }
    }
}

fn key_hash(key: &str) -> [u8; 32] {
    sha256::hash(key.as_bytes())
}

impl DoorConfig {
    /// Load from a JSON file.
    pub fn load(path: &Path) -> Result<Self, DoorError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| DoorError::Config(format!("cannot read config: {e}")))?;
        serde_json::from_str(&raw).map_err(|e| DoorError::Config(format!("invalid config: {e}")))
    }

    /// Save as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), DoorError> {
        let s = serde_json::to_string_pretty(self)
            .map_err(|e| DoorError::Config(format!("cannot encode config: {e}")))?;
        std::fs::write(path, s + "\n")
            .map_err(|e| DoorError::Config(format!("cannot write config: {e}")))
    }

    /// Register a new agent; returns its entry and the key (shown once, never stored).
    pub fn add_agent(&mut self, name: &str) -> Result<(AgentEntry, String), DoorError> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !valid {
            return Err(DoorError::Config(
                "agent name: 1-64 chars of [A-Za-z0-9._-]".into(),
            ));
        }
        if self.agents.iter().any(|a| a.name == name) {
            return Err(DoorError::Config(format!("agent {name:?} already exists")));
        }
        libsodium_rs::ensure_init().map_err(|_| DoorError::Config("libsodium init".into()))?;
        let key = hex::encode(&libsodium_rs::random::bytes(32));
        let entry = AgentEntry {
            name: name.to_owned(),
            agent_id: AgentId::new(),
            key_sha256: hex::encode(&key_hash(&key)),
        };
        self.agents.push(entry.clone());
        Ok((entry, key))
    }

    /// Resolve a caller. Unknown name, missing or wrong key → [`Identity::Unknown`].
    pub fn identify(&self, name: Option<&str>, key: Option<&str>) -> Identity {
        let (Some(name), Some(key)) = (name, key) else {
            return Identity::Unknown;
        };
        let Some(entry) = self.agents.iter().find(|a| a.name == name) else {
            return Identity::Unknown;
        };
        let Some(expected) = hex::decode_array::<32>(&entry.key_sha256) else {
            return Identity::Unknown;
        };
        if libsodium_rs::utils::memcmp(&expected, &key_hash(key)) {
            Identity::Known {
                name: entry.name.clone(),
                agent_id: entry.agent_id,
            }
        } else {
            Identity::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_requires_name_and_matching_key() {
        let mut c = DoorConfig::default();
        let (entry, key) = c.add_agent("claude-desktop").expect("add");
        assert_eq!(key.len(), 64);
        assert!(!serde_json::to_string(&c).expect("ser").contains(&key));
        assert_eq!(
            c.identify(Some("claude-desktop"), Some(&key)),
            Identity::Known {
                name: "claude-desktop".into(),
                agent_id: entry.agent_id
            }
        );
        assert_eq!(
            c.identify(Some("claude-desktop"), Some("nope")),
            Identity::Unknown
        );
        assert_eq!(c.identify(Some("cursor"), Some(&key)), Identity::Unknown);
        assert_eq!(c.identify(None, Some(&key)), Identity::Unknown);
        assert_eq!(c.identify(Some("claude-desktop"), None), Identity::Unknown);
        assert!(c.add_agent("claude-desktop").is_err(), "duplicate");
        assert!(c.add_agent("bad name").is_err());
        assert!(c.add_agent("").is_err());
    }

    #[test]
    fn config_roundtrips_and_rejects_unknown_fields() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("door.json");
        let mut c = DoorConfig {
            space: Some(SpaceId::new()),
            ..DoorConfig::default()
        };
        c.add_agent("cursor").expect("add");
        c.save(&p).expect("save");
        assert_eq!(DoorConfig::load(&p).expect("load"), c);
        std::fs::write(&p, r#"{"agents":[],"extra":1}"#).expect("w");
        assert!(DoorConfig::load(&p).is_err());
    }
}
