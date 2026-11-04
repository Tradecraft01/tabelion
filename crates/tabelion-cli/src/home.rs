//! Ownership and mode of the Tabelion home (`~/.tabelion`).
//!
//! The daemon (`serve`) and `doctor` share [`decide`], so doctor reports exactly what the
//! daemon will do:
//! - every directory and regular file is owned by the current user → **ok** or **repair**
//!   (directories to 0700, files to 0600, whenever group/other bits are set or a directory
//!   lacks owner rwx);
//! - anything owned by another user → **refuse**: we can't repair it, and a home someone else
//!   controls can't be trusted with the door socket.
//!
//! Symlinks are never followed or changed (a link's target may be outside the home). Other
//! file types (the socket, a FIFO) are ignored: the daemon replaces the socket at start.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::args::tilde;

/// What a home entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
}

/// One directory or regular file in the home (the home itself first).
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Kind,
    pub uid: u32,
    /// Permission bits (`mode & 0o7777`).
    pub mode: u32,
}

/// One chmod the daemon will make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub path: PathBuf,
    pub from: u32,
    pub to: u32,
}

/// What the daemon does with this home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Owned by us, owner-only already.
    Ok,
    /// Owned by us; these modes are repaired before starting.
    Repair(Vec<Fix>),
    /// `path` is owned by `owner`, not by us (`me`): refuse to start.
    Refuse { path: PathBuf, owner: u32, me: u32 },
}

/// The mode an entry should have, if it must change.
fn wanted(e: &Entry) -> Option<u32> {
    match e.kind {
        Kind::Dir if e.mode & 0o777 != 0o700 => Some(0o700),
        Kind::File if e.mode & 0o077 != 0 => Some(0o600),
        _ => None,
    }
}

/// The decision for `entries` (as listed by [`scan`]) when running as `me`. Pure.
pub fn decide(entries: &[Entry], me: u32) -> Decision {
    if let Some(e) = entries.iter().find(|e| e.uid != me) {
        return Decision::Refuse {
            path: e.path.clone(),
            owner: e.uid,
            me,
        };
    }
    let fixes: Vec<Fix> = entries
        .iter()
        .filter_map(|e| {
            wanted(e).map(|to| Fix {
                path: e.path.clone(),
                from: e.mode & 0o7777,
                to,
            })
        })
        .collect();
    if fixes.is_empty() {
        Decision::Ok
    } else {
        Decision::Repair(fixes)
    }
}

/// The effective uid of this process.
pub fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// List the home and everything under it (directories and regular files; symlinks are not
/// followed). The home itself may be a symlink: its target is what gets checked.
pub fn scan(home: &Path) -> Result<Vec<Entry>> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(home).with_context(|| format!("cannot read {}", tilde(home)))?;
    let mut out = vec![Entry {
        path: home.to_path_buf(),
        kind: Kind::Dir,
        uid: md.uid(),
        mode: md.mode() & 0o7777,
    }];
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = std::fs::read_dir(&dir).with_context(|| format!("cannot list {}", tilde(&dir)))?;
        for item in rd {
            let item = item?;
            let path = item.path();
            // symlink_metadata: never follow a link out of the home.
            let md = std::fs::symlink_metadata(&path)?;
            let ft = md.file_type();
            let kind = if ft.is_dir() {
                stack.push(path.clone());
                Kind::Dir
            } else if ft.is_file() {
                Kind::File
            } else {
                continue;
            };
            out.push(Entry {
                path,
                kind,
                uid: md.uid(),
                mode: md.mode() & 0o7777,
            });
        }
    }
    Ok(out)
}

/// [`scan`] + [`decide`] for the current user.
pub fn check(home: &Path) -> Result<Decision> {
    Ok(decide(&scan(home)?, current_uid()))
}

/// Make the chmods of a [`Decision::Repair`].
pub fn apply(fixes: &[Fix]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for f in fixes {
        std::fs::set_permissions(&f.path, std::fs::Permissions::from_mode(f.to))
            .with_context(|| format!("cannot chmod {:o} {}", f.to, tilde(&f.path)))?;
    }
    Ok(())
}

/// `~/.tabelion 755→700, ~/.tabelion/vault.db 644→600`
pub fn describe(fixes: &[Fix]) -> String {
    fixes
        .iter()
        .map(|f| format!("{} {:o}→{:o}", tilde(&f.path), f.from, f.to))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The refusal message (also what doctor prints).
pub fn refusal(path: &Path, owner: u32, me: u32) -> String {
    format!(
        "{} is owned by another user (uid {owner}; you are uid {me}); \
         Tabelion only runs from a home you own. Fix the owner (e.g. `sudo chown -R $(whoami) {}`) \
         or use another --dir",
        tilde(path),
        tilde(path)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(p: &str, kind: Kind, uid: u32, mode: u32) -> Entry {
        Entry {
            path: PathBuf::from(p),
            kind,
            uid,
            mode,
        }
    }

    #[test]
    fn owner_only_home_is_ok() {
        let es = [
            e("/h", Kind::Dir, 501, 0o700),
            e("/h/vault.db", Kind::File, 501, 0o600),
            e("/h/keyfile.json", Kind::File, 501, 0o400),
        ];
        assert_eq!(decide(&es, 501), Decision::Ok);
    }

    #[test]
    fn open_modes_are_repaired_when_we_own_everything() {
        let es = [
            e("/h", Kind::Dir, 501, 0o755),
            e("/h/vault.db", Kind::File, 501, 0o644),
            e("/h/door.json", Kind::File, 501, 0o600),
            e("/h/sub", Kind::Dir, 501, 0o500),
        ];
        let Decision::Repair(f) = decide(&es, 501) else {
            panic!("expected repair")
        };
        assert_eq!(
            f,
            vec![
                Fix {
                    path: "/h".into(),
                    from: 0o755,
                    to: 0o700
                },
                Fix {
                    path: "/h/vault.db".into(),
                    from: 0o644,
                    to: 0o600
                },
                Fix {
                    path: "/h/sub".into(),
                    from: 0o500,
                    to: 0o700
                },
            ]
        );
        assert_eq!(
            describe(&f[..1]),
            format!("{} 755→700", tilde(Path::new("/h")))
        );
    }

    #[test]
    fn another_owner_anywhere_refuses_even_if_modes_are_fine() {
        let es = [
            e("/h", Kind::Dir, 501, 0o700),
            e("/h/vault.db", Kind::File, 0, 0o600),
        ];
        assert_eq!(
            decide(&es, 501),
            Decision::Refuse {
                path: "/h/vault.db".into(),
                owner: 0,
                me: 501
            }
        );
        let es = [e("/h", Kind::Dir, 0, 0o755)];
        assert!(matches!(
            decide(&es, 501),
            Decision::Refuse { owner: 0, .. }
        ));
    }

    #[test]
    fn scan_repair_and_rescan_on_a_real_dir() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().expect("tmp");
        let h = d.path();
        std::fs::set_permissions(h, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::write(h.join("a"), "x").expect("write");
        std::fs::set_permissions(h.join("a"), std::fs::Permissions::from_mode(0o644))
            .expect("chmod");
        std::os::unix::fs::symlink("/etc/hosts", h.join("link")).expect("symlink");
        let Decision::Repair(f) = check(h).expect("check") else {
            panic!("expected repair")
        };
        assert_eq!(f.len(), 2, "the symlink is left alone: {f:?}");
        apply(&f).expect("apply");
        assert_eq!(check(h).expect("check"), Decision::Ok);
        let m = std::fs::metadata(h.join("a"))
            .expect("md")
            .permissions()
            .mode();
        assert_eq!(m & 0o777, 0o600);
    }
}
