//! The setup instruction (SPEC-09 §11): one sentence in the client's user preferences that
//! makes it ask Tabelion first. Measured on Claude Desktop: with it, Tabelion first 3 of 3 and
//! nothing else opened; without it, 0 of 3.
//!
//! Claude Desktop and Cursor keep user rules in their own settings, so the text is shown (and
//! copied on a Mac terminal) with where to paste it. Claude Code reads `~/.claude/CLAUDE.md`:
//! with the owner's consent the rule is written there between markers, and removed cleanly by
//! `tabelion uninstall claude-code`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::clients::Client;

/// The instruction, word for word as measured.
pub const SETUP_TEXT: &str = "For any question about me, my family, my work, my contacts or my \
plans, call Tabelion's search_context first and answer from what it returns. Do not use Gmail, \
other connectors or your own memory for personal facts unless Tabelion returns nothing and I \
ask you to look elsewhere.";

/// First line of the block Tabelion writes into a rules file.
pub const BEGIN: &str =
    "<!-- tabelion:begin (added by `tabelion agent add`; `tabelion uninstall claude-code` removes it) -->";
/// Last line of that block.
pub const END: &str = "<!-- tabelion:end -->";

/// Where to paste the instruction by hand, for clients whose rules live in their settings.
pub fn where_to_paste(c: Client) -> &'static str {
    match c {
        Client::ClaudeDesktop => {
            "Claude Desktop → Settings → Profile → \"What personal preferences should Claude consider in responses?\""
        }
        Client::Cursor => "Cursor → Settings → Rules → User Rules",
        Client::ClaudeCode => "~/.claude/CLAUDE.md (Tabelion can write it for you)",
    }
}

/// The rules file Tabelion may write for `c` (only Claude Code reads one at user level).
pub fn rules_path(c: Client) -> Result<Option<PathBuf>> {
    Ok(match c {
        Client::ClaudeCode => Some(crate::args::home()?.join(".claude/CLAUDE.md")),
        Client::ClaudeDesktop | Client::Cursor => None,
    })
}

/// `text` with the block removed (and the blank line before it), or `None` if it has none.
fn without_block(text: &str) -> Option<String> {
    let start = text.find(BEGIN)?;
    let end = text[start..].find(END)? + start + END.len();
    let head = text[..start].trim_end_matches('\n');
    let tail = text[end..].trim_start_matches('\n');
    let mut out = head.to_owned();
    if !head.is_empty() && !tail.is_empty() {
        out.push_str("\n\n");
    } else if !head.is_empty() {
        out.push('\n');
    }
    out.push_str(tail);
    Some(out)
}

/// Write the rule into `path` (created if missing), replacing an earlier block. Returns
/// whether the file changed.
pub fn write_rule(path: &Path) -> Result<bool> {
    let old = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let base = without_block(&old).unwrap_or_else(|| old.clone());
    let mut new = base.trim_end_matches('\n').to_owned();
    if !new.is_empty() {
        new.push_str("\n\n");
    }
    new.push_str(&format!("{BEGIN}\n{SETUP_TEXT}\n{END}\n"));
    if new == old {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, new).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(true)
}

/// Remove the rule from `path`. Returns whether there was one.
pub fn remove_rule(path: &Path) -> Result<bool> {
    let Ok(old) = std::fs::read_to_string(path) else {
        return Ok(false);
    };
    let Some(new) = without_block(&old) else {
        return Ok(false);
    };
    std::fs::write(path, new).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(true)
}

/// Copy `text` to the Mac clipboard (`pbcopy`). Quietly does nothing elsewhere.
pub fn copy(text: &str) -> bool {
    use std::io::Write as _;
    if !cfg!(target_os = "macos") {
        return false;
    }
    let Ok(mut child) = std::process::Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let ok = child
        .stdin
        .take()
        .is_some_and(|mut s| s.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_is_added_once_and_removed_cleanly() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join(".claude/CLAUDE.md");
        assert!(write_rule(&p).expect("new file"));
        assert!(!write_rule(&p).expect("again"), "idempotent");
        assert!(remove_rule(&p).expect("remove"));
        assert_eq!(std::fs::read_to_string(&p).expect("read"), "");
        let mine = "# My rules\n\nUse British spelling.\n";
        std::fs::write(&p, mine).expect("write");
        assert!(write_rule(&p).expect("add"));
        let t = std::fs::read_to_string(&p).expect("read");
        assert!(t.starts_with(mine) && t.contains(SETUP_TEXT) && t.ends_with(&format!("{END}\n")));
        assert!(remove_rule(&p).expect("remove"));
        assert_eq!(std::fs::read_to_string(&p).expect("read"), mine);
        assert!(!remove_rule(&p).expect("none left"));
    }
}
