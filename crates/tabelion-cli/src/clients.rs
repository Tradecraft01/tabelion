//! MCP client configs (SPEC-06 §2): install, uninstall and inspect the `tabelion` entry in
//! Claude Desktop's and Cursor's JSON config.
//!
//! The merge is JSON-aware but touches as little as possible: the file is parsed as an
//! *ordered* map of raw values, so every other key keeps its position and its exact text; only
//! `mcpServers.tabelion` is added, replaced or removed. A copy of the original is written to
//! `<file>.bak` first, and the new file replaces the old one atomically (write + rename).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde_json::value::RawValue;
use serde_json::{json, Value};

use crate::args::{home, tilde, usage};

/// Name of our entry under `mcpServers`.
pub const ENTRY: &str = "tabelion";

/// A supported MCP client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    /// Claude Desktop.
    ClaudeDesktop,
    /// Cursor.
    Cursor,
    /// Claude Code (user-scoped MCP servers in `~/.claude.json`; SPEC-09 §11).
    ClaudeCode,
}

impl Client {
    /// Every supported client.
    pub const ALL: [Client; 3] = [Client::ClaudeDesktop, Client::Cursor, Client::ClaudeCode];

    /// Parse a command-line name.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "claude-desktop" | "claude" => Ok(Client::ClaudeDesktop),
            "cursor" => Ok(Client::Cursor),
            "claude-code" => Ok(Client::ClaudeCode),
            _ => Err(usage(format!(
                "unknown client {s:?}; use claude-desktop, cursor or claude-code"
            ))),
        }
    }

    /// The command-line name (`claude-desktop`, `cursor`, `claude-code`).
    pub fn flag(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "claude-desktop",
            Client::Cursor => "cursor",
            Client::ClaudeCode => "claude-code",
        }
    }

    /// Display name.
    pub fn name(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "Claude Desktop",
            Client::Cursor => "Cursor",
            Client::ClaudeCode => "Claude Code",
        }
    }

    /// Config file location.
    pub fn config_path(self) -> Result<PathBuf> {
        let h = home()?;
        Ok(match self {
            Client::ClaudeDesktop if cfg!(target_os = "macos") => {
                h.join("Library/Application Support/Claude/claude_desktop_config.json")
            }
            Client::ClaudeDesktop => std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join(".config"))
                .join("Claude/claude_desktop_config.json"),
            Client::Cursor => h.join(".cursor/mcp.json"),
            Client::ClaudeCode => h.join(".claude.json"),
        })
    }
}

/// The `mcpServers.tabelion` entry that launches the door for `agent`.
pub fn entry(exe: &Path, dir: &Path, agent: &str, key: &str) -> Value {
    json!({
        "command": exe.display().to_string(),
        "args": ["door", "--dir", dir.display().to_string(), "--agent", agent],
        "env": {"TABELION_AGENT_KEY": key}
    })
}

type Ordered = IndexMap<String, Box<RawValue>>;

fn parse_object(text: &str, what: &str) -> Result<Ordered> {
    serde_json::from_str(text).with_context(|| format!("{what} is not a JSON object"))
}

/// `value` pretty-printed and indented to sit at `depth` inside a 2-space pretty file.
fn raw_at_depth(value: &Value, depth: usize) -> Result<Box<RawValue>> {
    let pretty = serde_json::to_string_pretty(value)?;
    let pad = "  ".repeat(depth);
    let indented = pretty.replace('\n', &format!("\n{pad}"));
    Ok(RawValue::from_string(indented)?)
}

/// `map` as a pretty object whose members sit at `depth + 1`, each raw value kept verbatim
/// (existing entries were already at that depth, so their own indentation still fits).
fn object_at_depth(map: &Ordered, depth: usize) -> Result<Box<RawValue>> {
    if map.is_empty() {
        return Ok(RawValue::from_string("{}".into())?);
    }
    let inner = "  ".repeat(depth + 1);
    let mut s = String::from("{\n");
    for (i, (k, v)) in map.iter().enumerate() {
        s.push_str(&inner);
        s.push_str(&serde_json::to_string(k)?);
        s.push_str(": ");
        s.push_str(v.get());
        if i + 1 < map.len() {
            s.push(',');
        }
        s.push('\n');
    }
    s.push_str(&"  ".repeat(depth));
    s.push('}');
    Ok(RawValue::from_string(s)?)
}

fn render(top: &Ordered) -> Result<String> {
    Ok(serde_json::to_string_pretty(top)? + "\n")
}

/// Write `text` to `path` atomically, owner-only (it holds an agent key).
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tabelion-tmp");
    fs::write(&tmp, text).with_context(|| format!("cannot write {}", tilde(&tmp)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", tilde(path)))?;
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".bak");
    PathBuf::from(s)
}

/// What [`install`] did.
#[derive(Debug)]
pub struct Installed {
    /// Config file written.
    pub path: PathBuf,
    /// Backup of the previous file, if there was one.
    pub backup: Option<PathBuf>,
    /// True if an existing `tabelion` entry was replaced.
    pub replaced: bool,
}

/// Add or replace `mcpServers.tabelion` in `client`'s config.
pub fn install(client: Client, entry: &Value) -> Result<Installed> {
    let path = client.config_path()?;
    let parent = path.parent().context("config path has no folder")?;
    if !parent.is_dir() {
        bail!(
            "{} not found ({} is missing); install and open {} once, then retry",
            client.name(),
            tilde(parent),
            client.name()
        );
    }
    let original = match fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", tilde(&path))),
    };
    let mut top: Ordered = match &original {
        Some(t) if !t.trim().is_empty() => parse_object(t, &tilde(&path)).with_context(|| {
            "nothing was changed; fix the file or move it away and retry".to_string()
        })?,
        _ => Ordered::new(),
    };
    let mut servers: Ordered = match top.get("mcpServers") {
        Some(raw) => parse_object(raw.get(), "mcpServers")?,
        None => Ordered::new(),
    };
    let replaced = servers.contains_key(ENTRY);
    servers.insert(ENTRY.to_owned(), raw_at_depth(entry, 2)?);
    top.insert("mcpServers".to_owned(), object_at_depth(&servers, 1)?);
    let text = render(&top)?;
    serde_json::from_str::<Value>(&text).context("internal: merged config is not valid JSON")?;

    let backup = match &original {
        Some(t) => {
            let mut b = backup_path(&path);
            if b.exists() {
                // Keep the first backup (the user's original); later ones get a timestamp.
                let mut s = path.as_os_str().to_owned();
                s.push(format!(".{}.bak", crate::ui::now_ms() / 1000));
                b = PathBuf::from(s);
            }
            fs::write(&b, t).with_context(|| format!("cannot write backup {}", tilde(&b)))?;
            Some(b)
        }
        None => None,
    };
    write_atomic(&path, &text)?;
    Ok(Installed {
        path,
        backup,
        replaced,
    })
}

/// What [`uninstall`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Uninstalled {
    /// No `tabelion` entry was there.
    NotInstalled,
    /// The entry was removed and the result equals `<file>.bak`, which was copied back.
    RestoredBackup(PathBuf),
    /// The entry was removed; other changes since install were kept.
    Removed,
    /// The file held only our entry (we created it) and was deleted.
    Deleted,
}

/// Remove `mcpServers.tabelion` from `client`'s config.
pub fn uninstall(client: Client) -> Result<Uninstalled> {
    let path = client.config_path()?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Uninstalled::NotInstalled),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", tilde(&path))),
    };
    let mut top = parse_object(&text, &tilde(&path))?;
    let Some(raw) = top.get("mcpServers") else {
        return Ok(Uninstalled::NotInstalled);
    };
    let mut servers = parse_object(raw.get(), "mcpServers")?;
    if servers.shift_remove(ENTRY).is_none() {
        return Ok(Uninstalled::NotInstalled);
    }
    top.insert("mcpServers".to_owned(), object_at_depth(&servers, 1)?);
    let with_key: Value = serde_json::from_str(&render(&top)?)?;
    // If we created `mcpServers`, it is now empty and the original had no such key.
    let mut without = top.clone();
    if servers.is_empty() {
        without.shift_remove("mcpServers");
    }
    let without_key: Value = serde_json::from_str(&render(&without)?)?;
    let backup = backup_path(&path);
    if let Ok(b) = fs::read_to_string(&backup) {
        if let Ok(original) = serde_json::from_str::<Value>(&b) {
            if original == with_key || original == without_key {
                write_atomic(&path, &b)?;
                fs::remove_file(&backup)?;
                return Ok(Uninstalled::RestoredBackup(backup));
            }
        }
    }
    if without.is_empty() {
        fs::remove_file(&path)?;
        return Ok(Uninstalled::Deleted);
    }
    write_atomic(&path, &render(&without)?)?;
    Ok(Uninstalled::Removed)
}

/// What [`repoint`] did to one client's config.
#[derive(Debug, PartialEq, Eq)]
pub enum Repointed {
    /// No `tabelion` entry, or one for another Tabelion home: left alone.
    NotOurs,
    /// It already launches `exe`.
    Already,
    /// Its `command` was `from` and is now `exe`; args and the agent key are unchanged.
    Changed {
        /// The previous command, if it had one.
        from: Option<String>,
    },
}

fn same_dir(a: &str, b: &Path) -> bool {
    let a = Path::new(a);
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Point `client`'s existing `tabelion` entry for the home `dir` at `exe`, changing only its
/// `command` (the app's CLI after a move, or instead of a `cargo install`ed one). An entry for
/// another home is not ours to change. No backup is written: `<file>.bak` stays the original
/// from before Tabelion's first install, so `uninstall` can still restore it.
pub fn repoint(client: Client, exe: &Path, dir: &Path) -> Result<Repointed> {
    let path = client.config_path()?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Repointed::NotOurs),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", tilde(&path))),
    };
    let Some(found) = inspect(client)? else {
        return Ok(Repointed::NotOurs);
    };
    if !found.runs_door || !found.dir.as_deref().is_some_and(|d| same_dir(d, dir)) {
        return Ok(Repointed::NotOurs);
    }
    let want = exe.display().to_string();
    if found.command.as_deref() == Some(want.as_str()) {
        return Ok(Repointed::Already);
    }
    let mut top = parse_object(&text, &tilde(&path))?;
    let raw = top.get("mcpServers").context("mcpServers")?;
    let mut servers = parse_object(raw.get(), "mcpServers")?;
    let raw = servers.get(ENTRY).context("mcpServers.tabelion")?;
    // Raw members keep their order and text; only `command` is new.
    let mut entry: Ordered = parse_object(raw.get(), "mcpServers.tabelion")?;
    entry.insert(
        "command".to_owned(),
        RawValue::from_string(serde_json::to_string(&want)?)?,
    );
    servers.insert(ENTRY.to_owned(), object_at_depth(&entry, 2)?);
    top.insert("mcpServers".to_owned(), object_at_depth(&servers, 1)?);
    let out = render(&top)?;
    serde_json::from_str::<Value>(&out).context("internal: repointed config is not valid JSON")?;
    write_atomic(&path, &out)?;
    Ok(Repointed::Changed {
        from: found.command,
    })
}

/// Our entry as found in a client config (for `doctor`). Never carries the key itself.
#[derive(Debug)]
pub struct Found {
    /// Config file.
    pub path: PathBuf,
    /// `command`.
    pub command: Option<String>,
    /// Value after `--agent`.
    pub agent: Option<String>,
    /// Value after `--dir`.
    pub dir: Option<String>,
    /// Whether `args` starts with `door`.
    pub runs_door: bool,
    /// `env.TABELION_AGENT_KEY`, to check against `door.json` (never printed).
    pub key: Option<zeroize::Zeroizing<String>>,
    /// The entry also carries a passphrase (it should not).
    pub has_passphrase: bool,
}

/// Read `client`'s config: `Ok(None)` if it has no file or no `tabelion` entry.
pub fn inspect(client: Client) -> Result<Option<Found>> {
    let path = client.config_path()?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", tilde(&path))),
    };
    let v: Value = serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid JSON", tilde(&path)))?;
    let Some(e) = v.get("mcpServers").and_then(|s| s.get(ENTRY)) else {
        return Ok(None);
    };
    let args: Vec<&str> = e
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let after = |flag: &str| {
        args.iter()
            .position(|a| *a == flag)
            .and_then(|i| args.get(i + 1))
            .map(|s| (*s).to_owned())
    };
    let env = e.get("env");
    Ok(Some(Found {
        command: e.get("command").and_then(Value::as_str).map(str::to_owned),
        agent: after("--agent"),
        dir: after("--dir"),
        runs_door: args.first() == Some(&"door"),
        key: env
            .and_then(|v| v.get("TABELION_AGENT_KEY"))
            .and_then(Value::as_str)
            .map(|s| zeroize::Zeroizing::new(s.to_owned())),
        has_passphrase: env.is_some_and(|v| v.get("TABELION_PASSPHRASE").is_some()),
        path,
    }))
}

/// Exact text of `--print`: the entry inside an `mcpServers` object.
pub fn print_entry(entry: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(
        &json!({"mcpServers": {ENTRY: entry}}),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_keep_order_and_text() {
        let original = "{\n  \"zeta\": 1,\n  \"alpha\": {\"keep\":  \"spacing\"},\n  \"mcpServers\": {\n    \"zz-other\": {\n      \"command\": \"x\",\n      \"args\": []\n    }\n  }\n}\n";
        let mut top = parse_object(original, "t").expect("parse");
        let mut servers = parse_object(top["mcpServers"].get(), "s").expect("servers");
        servers.insert(
            ENTRY.into(),
            raw_at_depth(&json!({"command": "t"}), 2).expect("raw"),
        );
        top.insert(
            "mcpServers".into(),
            object_at_depth(&servers, 1).expect("raw"),
        );
        let out = render(&top).expect("render");
        assert!(
            out.contains(
                "    \"zz-other\": {\n      \"command\": \"x\",\n      \"args\": []\n    },"
            ),
            "other server untouched, in place:\n{out}"
        );
        // Removing ours gives back the original text exactly.
        servers.shift_remove(ENTRY);
        top.insert(
            "mcpServers".into(),
            object_at_depth(&servers, 1).expect("raw"),
        );
        assert_eq!(render(&top).expect("render"), original);
        let keys: Vec<&str> = ["zeta", "alpha", "mcpServers"].to_vec();
        let pos: Vec<usize> = keys
            .iter()
            .map(|k| out.find(&format!("\"{k}\"")).expect("key"))
            .collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "order kept:\n{out}");
        assert!(
            out.contains("{\"keep\":  \"spacing\"}"),
            "untouched text kept"
        );
        assert!(out.find("\"zz-other\"") < out.find("\"tabelion\""));
        serde_json::from_str::<Value>(&out).expect("valid");
    }
}
