//! Command-line arguments: positionals plus `--flag [value]` / `--flag=value`, `-n N`, `-h`.
//! Unknown flags and flags a command doesn't take are usage errors (typos like `--label`
//! must not be silently ignored).

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use tabelion_core::Label;

/// Flags that take a value.
const VALUE_FLAGS: &[&str] = &[
    "dir",
    "labels",
    "ttl",
    "rate",
    "count",
    "agent",
    "install",
    "out",
    "format",
    "n",
    "idle-timeout",
    "label",
    "from",
    "tag",
    "extractor",
    "confirm",
];
/// Flags that don't.
const BOOL_FLAGS: &[&str] = &[
    "read",
    "write",
    "act",
    "pending",
    "print",
    "all",
    "yes",
    "help",
    "passphrase-stdin",
    "once",
    "conversations",
    "dry-run",
    "quick",
    "json",
    "save",
    "no-save",
    "rule",
    "keychain-only",
    "no-rule",
    "by-label",
    "verbose",
];

/// A usage mistake: printed as one line plus a pointer to `--help`, exit code 2.
#[derive(Debug)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// Shorthand for a usage error.
pub fn usage(msg: impl Into<String>) -> anyhow::Error {
    anyhow!(UsageError(msg.into()))
}

/// Parsed arguments.
#[derive(Debug, Default)]
pub struct Args {
    /// Positionals (command words first).
    pub pos: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    /// Parse raw arguments (without the program name).
    pub fn parse(raw: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut a = Args::default();
        let mut it = raw.into_iter();
        let mut only_pos = false;
        while let Some(arg) = it.next() {
            if only_pos {
                a.pos.push(arg);
                continue;
            }
            let name = if arg == "--" {
                only_pos = true;
                continue;
            } else if arg == "-h" {
                "help".to_owned()
            } else if arg == "-n" {
                "n".to_owned()
            } else if let Some(n) = arg.strip_prefix("--") {
                n.to_owned()
            } else {
                a.pos.push(arg);
                continue;
            };
            let (name, inline) = match name.split_once('=') {
                Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
                None => (name, None),
            };
            if VALUE_FLAGS.contains(&name.as_str()) {
                let v = match inline {
                    Some(v) => v,
                    None => it
                        .next()
                        .ok_or_else(|| usage(format!("--{name} needs a value")))?,
                };
                a.flags.push((name, Some(v)));
            } else if BOOL_FLAGS.contains(&name.as_str()) {
                if inline.is_some() {
                    return Err(usage(format!("--{name} takes no value")));
                }
                a.flags.push((name, None));
            } else {
                return Err(usage(format!("unknown option {arg:?}")));
            }
        }
        Ok(a)
    }

    /// Positional `i`, if present.
    pub fn arg(&self, i: usize) -> Option<&str> {
        self.pos.get(i).map(String::as_str)
    }

    /// Positional `i`, or a usage error naming what is missing.
    pub fn need(&self, i: usize, what: &str) -> Result<&str> {
        self.arg(i).ok_or_else(|| usage(format!("missing {what}")))
    }

    /// Value of `--name`.
    pub fn flag(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }

    /// Every value of a repeatable `--name`, in order.
    pub fn flag_all(&self, name: &str) -> Vec<&str> {
        self.flags
            .iter()
            .filter(|(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
            .collect()
    }

    /// Whether `--name` was given.
    pub fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    /// Refuse flags outside `allowed` (`--dir` and `--help` are always allowed) and more
    /// than `max_pos` positionals.
    pub fn only(&self, allowed: &[&str], max_pos: usize) -> Result<()> {
        for (n, _) in &self.flags {
            if n != "dir" && n != "help" && !allowed.contains(&n.as_str()) {
                let shown = if n == "n" {
                    "-n".into()
                } else {
                    format!("--{n}")
                };
                return Err(usage(format!("{shown} does not apply here")));
            }
        }
        if let Some(extra) = self.pos.get(max_pos) {
            return Err(usage(format!(
                "unexpected argument {extra:?} (quote text that has spaces)"
            )));
        }
        Ok(())
    }

    /// Tabelion home: `--dir`, else `$TABELION_HOME`, else `~/.tabelion`.
    pub fn dir(&self) -> Result<PathBuf> {
        if let Some(d) = self.flag("dir") {
            return Ok(PathBuf::from(d));
        }
        if let Some(d) = std::env::var_os("TABELION_HOME") {
            return Ok(PathBuf::from(d));
        }
        Ok(home()?.join(".tabelion"))
    }

    /// `--labels a,b` (required).
    pub fn labels(&self) -> Result<Vec<Label>> {
        let raw = self
            .flag("labels")
            .ok_or_else(|| usage("--labels is required, e.g. --labels food,contact"))?;
        parse_labels(raw)
    }

    /// `--labels a,b` if given.
    pub fn labels_opt(&self) -> Result<Vec<Label>> {
        self.flag("labels").map_or(Ok(Vec::new()), parse_labels)
    }

    /// Numeric `--name`.
    pub fn num<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>> {
        self.flag(name)
            .map(|v| {
                v.parse()
                    .map_err(|_| usage(format!("--{name} must be a whole number, got {v:?}")))
            })
            .transpose()
    }
}

/// Parse `a,b` into labels (usage error on an invalid one).
pub fn parse_labels(raw: &str) -> Result<Vec<Label>> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            Label::new(s).map_err(|_| {
                usage(format!(
                    "invalid label {s:?}: lowercase letters, digits and - _ : . / only"
                ))
            })
        })
        .collect()
}

/// The user's home directory.
pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("HOME is not set; pass --dir")
}

/// Shorten `$HOME/...` to `~/...` for display.
pub fn tilde(p: &Path) -> String {
    match home()
        .ok()
        .and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf))
    {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Result<Args> {
        Args::parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_flags_values_and_positionals() {
        let a = p(&[
            "grant",
            "cursor",
            "--labels=food,contact",
            "--read",
            "--ttl",
            "60",
        ])
        .expect("parse");
        assert_eq!(a.pos, ["grant", "cursor"]);
        assert_eq!(a.flag("labels"), Some("food,contact"));
        assert!(a.has("read") && !a.has("write"));
        assert_eq!(a.num::<u64>("ttl").expect("n"), Some(60));
        assert_eq!(a.labels().expect("labels").len(), 2);
        let a = p(&["ledger", "tail", "-n", "5", "-h"]).expect("parse");
        assert_eq!(a.flag("n"), Some("5"));
        assert!(a.has("help"));
        let a = p(&["remember", "--", "--not a flag"]).expect("parse");
        assert_eq!(a.pos[1], "--not a flag");
    }

    #[test]
    fn rejects_unknown_misplaced_and_malformed_flags() {
        assert!(p(&["list", "--lables", "x"]).is_err(), "typo is an error");
        assert!(p(&["grant", "x", "--ttl"]).is_err(), "missing value");
        assert!(p(&["list", "--pending=yes"]).is_err());
        let a = p(&["list", "--read"]).expect("parse");
        assert!(a.only(&["labels", "pending"], 1).is_err());
        let a = p(&["show", "a", "b"]).expect("parse");
        assert!(a.only(&[], 2).is_err());
        let a = p(&["grant", "x", "--ttl", "soon"]).expect("parse");
        assert!(a.num::<u64>("ttl").is_err());
        let a = p(&["remember", "x", "--labels", "Bad Label"]).expect("parse");
        assert!(a.labels().is_err());
    }
}
