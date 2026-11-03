//! Error types for tabelion-core.
//!
//! Error messages never include payloads, labels' contents, keys or memory text — only ids,
//! sizes, versions and kinds (NEVER-BREAK §10).

use thiserror::Error;

use crate::event::EventKind;
use crate::store::StoreError;

/// Cryptographic failures. Deliberately coarse: no detail that could help an attacker.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// libsodium could not be initialised.
    #[error("crypto library initialisation failed")]
    Init,
    /// Envelope version is not known to this build.
    #[error("unknown envelope version {0}")]
    UnknownVersion(u8),
    /// Envelope algorithm id is not known to this build.
    #[error("unknown envelope algorithm {0:#04x}")]
    UnknownAlgorithm(u8),
    /// Envelope was sealed under a different key id.
    #[error("envelope key id does not match the supplied key")]
    KeyMismatch,
    /// Authentication failed (tampered ciphertext, wrong key or wrong associated data).
    #[error("decryption failed")]
    Decrypt,
    /// Encryption or key derivation failed.
    #[error("encryption failed")]
    Encrypt,
    /// The passphrase does not match the key file's verifier.
    #[error("wrong passphrase")]
    WrongPassphrase,
    /// The recovery code is malformed or does not unwrap the key file.
    #[error("invalid recovery code")]
    InvalidRecoveryCode,
    /// Key-file KDF parameters differ from the pinned v1 parameters.
    #[error("unsupported key derivation parameters")]
    KdfParams,
    /// A key provider or unlock path is not available on this platform/configuration.
    #[error("unavailable: {0}")]
    Unavailable(&'static str),
}

/// Projection invariant violations. These are raised when a command would produce an invalid
/// event, or when replay encounters an event that is inconsistent with prior state.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProjectionError {
    /// The event refers to a space that has not been created (or the wrong space).
    #[error("space not created or mismatched")]
    NoSpace,
    /// `SpaceCreated` replayed on an already-created space.
    #[error("space already created")]
    SpaceExists,
    /// The referenced object does not exist.
    #[error("unknown {0} id")]
    Unknown(&'static str),
    /// The referenced object already exists.
    #[error("duplicate {0} id")]
    Duplicate(&'static str),
    /// The transition is not permitted from the object's current state.
    #[error("invalid state transition for {0}")]
    InvalidTransition(&'static str),
    /// A value failed validation.
    #[error("invalid value: {0}")]
    Invalid(&'static str),
}

/// Top-level error for the core library.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Storage backend failure.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Cryptographic failure.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// Projection invariant violation.
    #[error(transparent)]
    Projection(#[from] ProjectionError),
    /// Payload (de)serialisation failed for an event of the given kind.
    #[error("payload codec error for {kind:?} (schema_version {schema_version})")]
    Codec {
        /// Kind of the event whose payload failed to (de)serialise.
        kind: EventKind,
        /// Schema version of the event.
        schema_version: u16,
    },
    /// Snapshot (de)serialisation failed.
    #[error("snapshot codec error")]
    SnapshotCodec,
    /// Event schema version is newer than this build understands, or no migration path exists.
    #[error("unsupported schema_version {found} (this build supports up to {supported})")]
    UnsupportedSchemaVersion {
        /// Version found in the event.
        found: u16,
        /// Highest version this build can read.
        supported: u16,
    },
    /// The vault was already initialised.
    #[error("vault already initialised")]
    AlreadyInitialised,
    /// The vault has not been initialised.
    #[error("vault not initialised")]
    NotInitialised,
    /// No usable key for a space (this device is not a member, or its wrap was removed).
    #[error("no key for space")]
    NoSpaceKey,
    /// Device identity record is missing or unreadable.
    #[error("device identity unavailable")]
    Identity,
    /// The requested space is not loaded.
    #[error("unknown space")]
    UnknownSpace,
    /// Input validation failed.
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    /// The vault was opened read-only ([`crate::Vault::open_reader`]); writes go through the
    /// writer process (ADR-0011).
    #[error("opened read-only; writes go through the Tabelion daemon")]
    ReadOnly,
    /// Filesystem error during export.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Result alias for the core library.
pub type Result<T, E = CoreError> = std::result::Result<T, E>;
