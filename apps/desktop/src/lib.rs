//! tabelion-desktop: the menu-bar app (SPEC-07). This library is everything except drawing:
//! the daemon link (approval prompts, lock), the unlock state, and the view models of the
//! Requests, Record, Context, Agents and Settings screens. `main.rs` is the Tauri shell.
//!
//! The app is a client of the daemon, the single writer (ADR-0011): it reads with a read-only
//! vault and sends every write to the daemon. Infrastructure, not an assistant: no chat.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]

pub mod device_auth;
pub mod home;
pub mod instance;
/// Presence (idle, sleep, screen lock) and the auto-lock settings, shared with the daemon.
pub use tabelion_door::presence as idle;
pub mod link;
pub mod login;
pub mod onboarding;
pub mod session;
pub mod views;

/// The app's errors. Messages are shown to the owner: one calm sentence, never content.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Tabelion is locked (the app holds no key).
    #[error("Tabelion is locked")]
    Locked,
    /// Not set up, or misconfigured.
    #[error("{0}")]
    Setup(String),
    /// Unlock failed.
    #[error("{0}")]
    Unlock(String),
    /// The daemon is unreachable or answered oddly.
    #[error("{0}")]
    Daemon(String),
    /// The daemon refused an operation.
    #[error("{message}")]
    Refused {
        /// Stable code (`invalid`, `not_found`, `not_allowed`, …).
        code: String,
        /// One line.
        message: String,
    },
    /// I/O.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Core.
    #[error("{0}")]
    Core(#[from] tabelion_core::CoreError),
    /// Store.
    #[error("{0}")]
    Store(#[from] tabelion_core::StoreError),
    /// Crypto.
    #[error("{0}")]
    Crypto(#[from] tabelion_core::CryptoError),
    /// Door.
    #[error("{0}")]
    Door(#[from] tabelion_door::DoorError),
}

/// Unix milliseconds now.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
