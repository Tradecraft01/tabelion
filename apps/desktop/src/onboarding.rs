//! First run and uninstall in the app (SPEC-09 §8, §8b): which clients are on this Mac, what
//! the two connect steps say, and the cleanup the app does itself (the `~/.local/bin` link).
//! Everything that writes a client's config goes through the CLI (`agent add --install`,
//! `rule`, `uninstall`), so the app and the terminal share one implementation.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The setup instruction (SPEC-09 §11), word for word as measured.
pub const SETUP_TEXT: &str = "For any question about me, my family, my work, my contacts or my \
plans, call Tabelion's search_context first and answer from what it returns. Do not use Gmail, \
other connectors or your own memory for personal facts unless Tabelion returns nothing and I \
ask you to look elsewhere.";

/// A client the app can connect.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ClientView {
    /// CLI name (`claude-desktop`, `cursor`, `claude-code`).
    pub client: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Installed on this Mac (its settings folder exists).
    pub detected: bool,
    /// Tabelion is already in its MCP config.
    pub connected: bool,
    /// Where to paste the instruction; `None` when Tabelion can write it (Claude Code).
    pub paste_into: Option<&'static str>,
    /// How to turn off the client's own memory, and why (one line each).
    pub memory_off: &'static str,
}

/// Why turning off a client's own memory helps (one line, shown with each client).
pub const MEMORY_WHY: &str = "Then facts about you come from Tabelion, where you decide which \
app reads what and every read is recorded, not from a second copy that no one scopes.";

struct Known {
    client: &'static str,
    name: &'static str,
    dir: &'static str,
    config: &'static str,
    paste_into: Option<&'static str>,
    memory_off: &'static str,
}

const KNOWN: &[Known] = &[
    Known {
        client: "claude-desktop",
        name: "Claude Desktop",
        dir: "Library/Application Support/Claude",
        config: "Library/Application Support/Claude/claude_desktop_config.json",
        paste_into: Some(
            "Claude Desktop → Settings → Profile → “What personal preferences should Claude consider in responses?”",
        ),
        memory_off: "In Claude, Settings → Your Claude: turn off “Generate memory from chats” and “Search and reference chats”.",
    },
    Known {
        client: "cursor",
        name: "Cursor",
        dir: ".cursor",
        config: ".cursor/mcp.json",
        paste_into: Some("Cursor → Settings → Rules → User Rules"),
        memory_off: "Recent Cursor versions have no Memories switch; if yours shows one under Settings → Rules, turn it off.",
    },
    Known {
        client: "claude-code",
        name: "Claude Code",
        dir: ".claude",
        config: ".claude.json",
        paste_into: None,
        memory_off: "In Claude Code, run /memory and turn auto memory off (it saves \"autoMemoryEnabled\": false in ~/.claude/settings.json).",
    },
];

/// Does the JSON config at `path` have `mcpServers.tabelion`?
fn has_entry(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["mcpServers"].get("tabelion").is_some())
}

/// The clients on this Mac (`user_home` is the user's home folder), in a fixed order.
pub fn clients(user_home: &Path) -> Vec<ClientView> {
    KNOWN
        .iter()
        .map(|k| ClientView {
            client: k.client,
            name: k.name,
            detected: user_home.join(k.dir).exists() || user_home.join(k.config).exists(),
            connected: has_entry(&user_home.join(k.config)),
            paste_into: k.paste_into,
            memory_off: k.memory_off,
        })
        .collect()
}

/// Remove `<bin_dir>/tabelion` if it is the app's link (into a `Tabelion.app`); anything else
/// there (a cargo-installed binary, the user's own link) is left alone. Returns whether it
/// removed one.
pub fn unlink_cli(bin_dir: &Path) -> std::io::Result<bool> {
    let link = bin_dir.join("tabelion");
    let Ok(target) = std::fs::read_link(&link) else {
        return Ok(false);
    };
    if target.components().any(|c| c.as_os_str() == "Tabelion.app") {
        std::fs::remove_file(&link)?;
        return Ok(true);
    }
    Ok(false)
}

/// The user's home folder.
pub fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_are_detected_and_connections_read() {
        let h = tempfile::tempdir().expect("tmp");
        let all = clients(h.path());
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|c| !c.detected && !c.connected));
        std::fs::create_dir_all(h.path().join(".cursor")).expect("mkdir");
        std::fs::write(
            h.path().join(".cursor/mcp.json"),
            r#"{"mcpServers": {"tabelion": {"command": "tabelion"}}}"#,
        )
        .expect("write");
        std::fs::write(h.path().join(".claude.json"), r#"{"projects": {}}"#).expect("write");
        let all = clients(h.path());
        let c = |n: &str| all.iter().find(|c| c.client == n).expect("client").clone();
        assert!(c("cursor").detected && c("cursor").connected);
        assert!(c("claude-code").detected && !c("claude-code").connected);
        assert!(
            c("claude-code").paste_into.is_none(),
            "Tabelion writes its rule"
        );
        assert!(!c("claude-desktop").detected);
    }

    #[test]
    fn only_the_apps_own_link_is_removed() {
        let d = tempfile::tempdir().expect("tmp");
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).expect("mkdir");
        assert!(!unlink_cli(&bin).expect("none"));
        std::os::unix::fs::symlink(
            "/Applications/Tabelion.app/Contents/MacOS/tabelion",
            bin.join("tabelion"),
        )
        .expect("link");
        assert!(unlink_cli(&bin).expect("app link"));
        std::os::unix::fs::symlink("/Users/me/.cargo/bin/tabelion", bin.join("tabelion"))
            .expect("link");
        assert!(!unlink_cli(&bin).expect("kept"));
        assert!(bin.join("tabelion").symlink_metadata().is_ok());
    }
}
