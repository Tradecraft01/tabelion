//! "Require the Mac password or Touch ID to unlock" (SPEC-09 §14; off by default). Before the
//! app unlocks from the Keychain or the environment, macOS asks the owner (LocalAuthentication:
//! Touch ID, Apple Watch or the account password). The passphrase path needs no extra check: it
//! is the owner's proof already. Through `robius-authentication`, a safe wrapper (the app
//! forbids `unsafe`). Elsewhere it refuses, so the setting fails closed.

/// Ask macOS to confirm the owner is present. `true` only if they authenticated.
#[cfg(target_os = "macos")]
pub async fn confirm(reason: &str) -> bool {
    use robius_authentication::{AndroidText, Context, PolicyBuilder, Text, WindowsText};
    let Some(policy) = PolicyBuilder::new().password(true).build() else {
        return false;
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
    let tx = std::sync::Mutex::new(Some(tx));
    let text = Text {
        android: AndroidText {
            title: "Tabelion",
            subtitle: None,
            description: None,
        },
        apple: reason,
        windows: WindowsText::new_truncated("Tabelion", reason),
    };
    let started = Context::new(()).authenticate(text, &policy, move |r| {
        if let Some(tx) = tx.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(r.is_ok());
        }
    });
    started.is_ok() && rx.await.unwrap_or(false)
}

/// Not on macOS: the setting can't be honoured, so unlocking that way is refused.
#[cfg(not(target_os = "macos"))]
pub async fn confirm(_reason: &str) -> bool {
    false
}
