//! Key-record layout in the [`crate::store::KeyStore`]. Values are ciphertext or public data.

use crate::ids::{MemoryId, SpaceId};
use crate::keys::{hex, kid_hex, Kid};

/// Device secrets (`identity`): sealed under the master-derived device key.
pub const NS_DEVICE: &str = "device";
/// Record name of the device identity.
pub const DEVICE_IDENTITY: &str = "identity";
/// Space key generations: `{space}/{kid}` → status record.
pub const NS_SPACE_KEYS: &str = "space_keys";
/// Space key wraps: `{space}/{kid}/{member_pubkey}` → X25519 sealed box.
pub const NS_SPACE_WRAPS: &str = "space_wraps";
/// Object keys: `{space}/{memory}` → envelope under the object-wrap key. Deleted on forget.
pub const NS_OBJECT_KEYS: &str = "object_keys";
/// Rejected-text fingerprints (ADR-0013): `{space}/{kid}/{hex HMAC(normalized text)}` → empty.
/// Keyed per space-key generation; no text, only fingerprints under a space-derived key.
pub const NS_REJECTED: &str = "rejected";

/// Prefix for all records of `space` in a namespace.
pub fn space_prefix(space: &SpaceId) -> String {
    format!("{space}/")
}

/// Name of a space-key generation record.
pub fn space_key_name(space: &SpaceId, kid: &Kid) -> String {
    format!("{space}/{}", kid_hex(kid))
}

/// Name of a space-key wrap record.
pub fn space_wrap_name(space: &SpaceId, kid: &Kid, member_pk: &[u8; 32]) -> String {
    format!("{space}/{}/{}", kid_hex(kid), hex(member_pk))
}

/// Name of an object-key record.
pub fn object_key_name(space: &SpaceId, memory: &MemoryId) -> String {
    format!("{space}/{memory}")
}
