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
    /// When registered (unix ms). Absent in configs written before SPEC-06.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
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
    /// Daemon idle timeout in seconds (ADR-0011; default 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_idle_secs: Option<u64>,
    /// How long a call waits for the owner's decision (ADR-0019; default 50, at most 600;
    /// 0: never wait). Keep it under the MCP client's own tool-call timeout (~60 s in
    /// Claude Desktop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_wait_secs: Option<u64>,
}

impl DoorConfig {
    /// The wait for the owner (ADR-0019), `None` when turned off.
    pub fn approval_wait(&self) -> Option<std::time::Duration> {
        match self
            .approval_wait_secs
            .unwrap_or(crate::door::DEFAULT_APPROVAL_WAIT_SECS)
            .min(600)
        {
            0 => None,
            s => Some(std::time::Duration::from_secs(s)),
        }
    }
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

fn new_key() -> Result<String, DoorError> {
    libsodium_rs::ensure_init().map_err(|_| DoorError::Config("libsodium init".into()))?;
    Ok(hex::encode(&libsodium_rs::random::bytes(32)))
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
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
        let key = new_key()?;
        let entry = AgentEntry {
            name: name.to_owned(),
            agent_id: AgentId::new(),
            key_sha256: hex::encode(&key_hash(&key)),
            created_at: Some(now_millis()),
        };
        self.agents.push(entry.clone());
        Ok((entry, key))
    }

    /// Replace an agent's key (the old key stops identifying it at once). The agent id, and so
    /// its grants, stay. Returns the entry and the new key (shown once, never stored).
    pub fn rekey_agent(&mut self, name: &str) -> Result<(AgentEntry, String), DoorError> {
        let key = new_key()?;
        let entry = self
            .agents
            .iter_mut()
            .find(|a| a.name == name)
            .ok_or_else(|| DoorError::Config(format!("unknown agent {name:?}")))?;
        entry.key_sha256 = hex::encode(&key_hash(&key));
        Ok((entry.clone(), key))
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
    fn rekey_replaces_the_key_and_keeps_the_agent() {
        let mut c = DoorConfig::default();
        let (entry, old) = c.add_agent("cursor").expect("add");
        assert!(entry.created_at.is_some());
        let (again, new) = c.rekey_agent("cursor").expect("rekey");
        assert_eq!(again.agent_id, entry.agent_id);
        assert_ne!(old, new);
        assert_eq!(c.identify(Some("cursor"), Some(&old)), Identity::Unknown);
        assert!(c.identify(Some("cursor"), Some(&new)).agent_id().is_some());
        assert!(c.rekey_agent("nobody").is_err());
    }

    #[test]
    fn pre_spec06_config_without_created_at_loads() {
        let raw = r#"{"agents":[{"name":"a","agent_id":"0190f2a0-0000-7000-8000-000000000001","key_sha256":"00"}]}"#;
        let c: DoorConfig = serde_json::from_str(raw).expect("old config");
        assert_eq!(c.agents[0].created_at, None);
        assert!(!serde_json::to_string(&c)
            .expect("ser")
            .contains("created_at"));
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
