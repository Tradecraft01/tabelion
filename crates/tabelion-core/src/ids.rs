//! Strongly typed identifiers. All ids are random UUIDv4 values.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Generate a fresh random id.
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wrap an existing UUID.
            pub fn from_uuid(u: Uuid) -> Self {
                Self(u)
            }

            /// The underlying UUID.
            pub fn as_uuid(&self) -> &Uuid {
                &self.0
            }

            /// Raw 16 bytes of the UUID.
            pub fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.hyphenated().fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

id_type!(
    /// Identifier of a space.
    SpaceId
);
id_type!(
    /// Identifier of a member of a space.
    MemberId
);
id_type!(
    /// Identifier of a memory.
    MemoryId
);
id_type!(
    /// Identifier of a grant.
    GrantId
);
id_type!(
    /// Identifier of an agent (assistant instance). Agents are registered by the door (SPEC-04).
    AgentId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_roundtrips_through_string() {
        let id = SpaceId::new();
        let parsed: SpaceId = id.to_string().parse().expect("parse");
        assert_eq!(id, parsed);
        assert_eq!(id.as_bytes(), parsed.as_uuid().as_bytes());
        assert_eq!(SpaceId::from_uuid(*id.as_uuid()), id);
    }

    #[test]
    fn ids_are_unique() {
        assert_ne!(MemoryId::new(), MemoryId::default());
    }

    #[test]
    fn id_serialises_as_plain_string() {
        let id = GrantId::new();
        let json = serde_json::to_string(&id).expect("ser");
        assert_eq!(json, format!("\"{id}\""));
    }
}
