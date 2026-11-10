//! Claude export v2 (SPEC-05b §1): a manifest JSON listing part zips (`light_metadata`,
//! `projects`, `conversations-NNN`, `memories`, `design_chats`, `claude_code_cloud`,
//! `feedback`). Accepted as the manifest, a folder holding it and/or the parts, or a zip
//! holding them (nested zips). Only `conversations-*` and `memories` parts are opened; the
//! others are counted and not read (least data).
//!
//! In a conversations part: `conversations.json` (array, streamed) or `conversations/<id>.json`
//! (one object each). In the memories part: `memories/<id>.json` = `{"conversations_memory":
//! "<prose>"}`.

use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use super::{claude, clean_id, Conversation, ImportError, Limited, Role, Source};

/// A nested part zip larger than this must be unzipped first (it is read into memory).
pub const MAX_NESTED_PART: u64 = 512 << 20;
/// Largest memories file accepted.
const MAX_MEMORY_FILE: u64 = 16 << 20;

/// What a part zip holds, from its file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// `light_metadata`
    LightMetadata,
    /// `projects`
    Projects,
    /// `conversations-NNN` (the number orders the parts)
    Conversations(u32),
    /// `memories`
    Memories,
    /// `design_chats`
    DesignChats,
    /// `claude_code_cloud`
    ClaudeCodeCloud,
    /// `feedback`
    Feedback,
    /// Anything else: an unexpected name. Opened anyway (warned), reading only what a
    /// memories or conversations part would hold.
    Other,
}

impl PartKind {
    /// Classify a part by its file name (`conversations-002.zip`, `memories.zip`, …).
    pub fn of(name: &str) -> Self {
        let base = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name)
            .to_lowercase();
        let stem = base.strip_suffix(".zip").unwrap_or(&base);
        if let Some(rest) = stem.strip_prefix("conversations") {
            let n: String = rest.chars().filter(char::is_ascii_digit).collect();
            return PartKind::Conversations(n.parse().unwrap_or(0));
        }
        match stem {
            s if s.starts_with("light_metadata") => PartKind::LightMetadata,
            s if s.starts_with("projects") => PartKind::Projects,
            s if s.starts_with("memories") => PartKind::Memories,
            s if s.starts_with("design_chats") => PartKind::DesignChats,
            s if s.starts_with("claude_code_cloud") => PartKind::ClaudeCodeCloud,
            s if s.starts_with("feedback") => PartKind::Feedback,
            _ => PartKind::Other,
        }
    }

    /// Whether import opens this part.
    pub fn is_read(self) -> bool {
        matches!(self, PartKind::Conversations(_) | PartKind::Memories)
    }

    fn order(self) -> (u8, u32) {
        match self {
            PartKind::Memories => (0, 0),
            PartKind::Conversations(n) => (1, n),
            _ => (2, 0),
        }
    }
}

/// One `memories/<id>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFile {
    /// From the file name (sanitised).
    pub id: String,
    /// `conversations_memory`.
    pub prose: String,
}

/// What a v2 read found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartsRead {
    /// Part files listed or found.
    pub parts: usize,
    /// Parts opened (conversations, memories).
    pub opened: usize,
    /// Parts listed in the manifest that were not found.
    pub missing: usize,
    /// Conversations read.
    pub conversations: usize,
    /// User messages read.
    pub user_messages: usize,
    /// Memories files read.
    pub memory_files: usize,
    /// Parts with an unexpected name, opened anyway (file names, for a warning).
    pub unexpected: Vec<String>,
    /// Of those, the ones that could not be opened as a zip (skipped).
    pub unreadable: usize,
}

/// Most unexpected part names kept for the warning.
const MAX_UNEXPECTED_NAMES: usize = 16;

/// Is this JSON a v2 manifest? Returns the part file names it lists.
///
/// The real manifest (verified 2026-11-05) is `{"instructions", "created_at", "total_files",
/// "data_files": [{"batch_index", "export_url", "category", "part", "filename"}]}`, with
/// categories `light_metadata`, `projects`, `conversations`, `memories`, `design_chats`,
/// `claude_code_cloud`, `feedback` and file names like `conversations-000.zip`. Only
/// `filename` is used: `export_url` is never fetched (parts are read from beside the
/// manifest). Other list keys and entry shapes are still accepted (tolerant).
pub fn manifest_parts(bytes: &[u8]) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let list = match &v {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(o) => [
            "data_files",
            "files",
            "parts",
            "archives",
            "zips",
            "exports",
        ]
        .iter()
        .find_map(|k| o.get(*k).and_then(|x| x.as_array()))?,
        _ => return None,
    };
    let names: Vec<String> = list
        .iter()
        .filter_map(|e| match e {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Object(o) => ["filename", "name", "file", "path"]
                .iter()
                .find_map(|k| o.get(*k).and_then(|x| x.as_str()).map(str::to_owned)),
            _ => None,
        })
        .filter(|n| n.to_lowercase().ends_with(".zip"))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Callbacks for what a part holds.
pub struct Sink<'a> {
    /// Read conversations at all (`--conversations`)?
    pub conversations: bool,
    /// Each conversation.
    pub each_conversation: &'a mut dyn FnMut(Conversation) -> Result<(), ImportError>,
    /// Each memories file.
    pub each_memory: &'a mut dyn FnMut(MemoryFile) -> Result<(), ImportError>,
}

fn memory_file(name: &str, r: impl Read) -> Result<Option<MemoryFile>, ImportError> {
    #[derive(serde::Deserialize)]
    struct Raw {
        #[serde(default)]
        conversations_memory: Option<String>,
    }
    let mut buf = Vec::new();
    r.take(MAX_MEMORY_FILE + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_MEMORY_FILE {
        return Err(ImportError::TooLarge);
    }
    let raw: Raw =
        serde_json::from_slice(&buf).map_err(|e| super::malformed(Source::Claude, &e))?;
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_end_matches(".json");
    Ok(raw
        .conversations_memory
        .filter(|p| !p.trim().is_empty())
        .map(|prose| MemoryFile {
            id: match clean_id(stem) {
                s if s.is_empty() => "memory".into(),
                s => s,
            },
            prose,
        }))
}

/// Read one part zip (any `Read + Seek`).
fn read_part<R: Read + Seek>(
    zip: R,
    kind: PartKind,
    sink: &mut Sink<'_>,
    st: &mut PartsRead,
) -> Result<(), ImportError> {
    let mut z = zip::ZipArchive::new(zip).map_err(|e| ImportError::Zip(e.to_string()))?;
    let mut names: Vec<String> = z.file_names().map(str::to_owned).collect();
    names.sort();
    st.opened += 1;
    let memories = matches!(kind, PartKind::Memories | PartKind::Other);
    let conversations =
        sink.conversations && matches!(kind, PartKind::Conversations(_) | PartKind::Other);
    if memories {
        for n in names.iter().filter(|n| is_memories_entry(n)) {
            let e = z.by_name(n).map_err(|e| ImportError::Zip(e.to_string()))?;
            if let Some(m) = memory_file(n, Limited::new(e))? {
                st.memory_files += 1;
                (sink.each_memory)(m)?;
            }
        }
    }
    if conversations {
        let mut count = |c: Conversation, st: &mut PartsRead| {
            st.conversations += 1;
            st.user_messages += c.messages.iter().filter(|m| m.role == Role::User).count();
            (sink.each_conversation)(c)
        };
        for n in &names {
            let base = n.rsplit('/').next().unwrap_or(n);
            if base == "conversations.json" {
                let e = z.by_name(n).map_err(|e| ImportError::Zip(e.to_string()))?;
                let r = BufReader::with_capacity(64 << 10, Limited::new(e));
                claude::parse_each(r, |c| count(c, st))?;
            } else if n.contains("conversations/") && n.ends_with(".json") {
                let mut buf = Vec::new();
                z.by_name(n)
                    .map_err(|e| ImportError::Zip(e.to_string()))?
                    .take(super::MAX_EXPORT_BYTES)
                    .read_to_end(&mut buf)?;
                count(claude::parse_one(&buf)?, st)?;
            }
        }
    }
    Ok(())
}

/// Open this part? Conversations only when asked for (SPEC-05b §3); a part with an
/// unexpected name is opened too (SPEC-05b review), for memories or conversations entries.
fn wanted(kind: PartKind, sink: &Sink<'_>) -> bool {
    matches!(kind, PartKind::Memories | PartKind::Other) || (sink.conversations && kind.is_read())
}

/// Note an unexpected part name.
fn note_unexpected(st: &mut PartsRead, name: &str) {
    if st.unexpected.len() < MAX_UNEXPECTED_NAMES {
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        st.unexpected.push(base.chars().take(80).collect());
    }
}

/// Read a part; one with an unexpected name that isn't a readable zip is skipped (counted),
/// not fatal.
fn read_part_or_skip<R: Read + Seek>(
    zip: R,
    kind: PartKind,
    sink: &mut Sink<'_>,
    st: &mut PartsRead,
) -> Result<(), ImportError> {
    match read_part(zip, kind, sink, st) {
        Err(ImportError::Zip(_)) if kind == PartKind::Other => {
            st.unreadable += 1;
            Ok(())
        }
        r => r,
    }
}

fn is_memories_entry(n: &str) -> bool {
    n.ends_with(".json") && (n.starts_with("memories/") || n.contains("/memories/"))
}

/// A part to read: its kind and where it is.
enum Loc {
    File(PathBuf),
    Nested(String),
}

fn sorted(mut parts: Vec<(PartKind, Loc, String)>) -> Vec<(PartKind, Loc, String)> {
    parts.sort_by(|a, b| a.0.order().cmp(&b.0.order()).then(a.2.cmp(&b.2)));
    parts
}

/// Read parts that are files: listed by a manifest (relative to `base`) or found in a folder.
pub fn read_files(names: &[PathBuf], sink: &mut Sink<'_>) -> Result<PartsRead, ImportError> {
    let mut st = PartsRead::default();
    let mut parts = Vec::new();
    for p in names {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        st.parts += 1;
        if !p.is_file() {
            st.missing += 1;
            continue;
        }
        parts.push((PartKind::of(&name), Loc::File(p.clone()), name));
    }
    for (kind, loc, name) in sorted(parts) {
        if let (true, Loc::File(p)) = (wanted(kind, sink), loc) {
            if kind == PartKind::Other {
                note_unexpected(&mut st, &name);
            }
            read_part_or_skip(std::fs::File::open(p)?, kind, sink, &mut st)?;
        }
    }
    Ok(st)
}

/// Read a manifest file: its parts, relative to the manifest's folder.
pub fn read_manifest(
    path: &Path,
    names: &[String],
    sink: &mut Sink<'_>,
) -> Result<PartsRead, ImportError> {
    let base = path.parent().unwrap_or(Path::new("."));
    let files: Vec<PathBuf> = names
        .iter()
        .map(|n| {
            let direct = base.join(n);
            if direct.is_file() {
                direct
            } else {
                // Listed with a folder prefix or a URL: fall back to the bare name beside it.
                base.join(n.rsplit(['/', '\\']).next().unwrap_or(n))
            }
        })
        .collect();
    read_files(&files, sink)
}

/// A folder: its manifest's parts if it has one, else every part zip in it.
pub fn read_folder(dir: &Path, sink: &mut Sink<'_>) -> Result<Option<PartsRead>, ImportError> {
    let mut zips = Vec::new();
    let mut manifest = None;
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let lower = p
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if lower.ends_with(".zip") {
            zips.push(p);
        } else if lower.ends_with(".json") && manifest.is_none() && p.metadata()?.len() < (1 << 20)
        {
            if let Some(names) = manifest_parts(&std::fs::read(&p)?) {
                manifest = Some((p, names));
            }
        }
    }
    if let Some((p, names)) = manifest {
        return read_manifest(&p, &names, sink).map(Some);
    }
    if zips
        .iter()
        .any(|z| PartKind::of(&z.to_string_lossy()) != PartKind::Other)
    {
        zips.sort();
        return read_files(&zips, sink).map(Some);
    }
    Ok(None)
}

/// A zip that holds part zips (and maybe the manifest), or is itself one part (it holds
/// `memories/…` or `conversations/…`). `None` if it is neither (a v1 export).
pub fn read_zip<R: Read + Seek>(
    f: R,
    sink: &mut Sink<'_>,
) -> Result<Option<PartsRead>, ImportError> {
    let mut z = zip::ZipArchive::new(f).map_err(|e| ImportError::Zip(e.to_string()))?;
    let names: Vec<String> = z.file_names().map(str::to_owned).collect();
    let nested: Vec<&String> = names
        .iter()
        .filter(|n| n.to_lowercase().ends_with(".zip"))
        .collect();
    let mut st = PartsRead::default();
    if !nested.is_empty() {
        let mut parts = Vec::new();
        for n in nested {
            st.parts += 1;
            parts.push((PartKind::of(n), Loc::Nested(n.clone()), n.clone()));
        }
        for (kind, loc, _) in sorted(parts) {
            let Loc::Nested(n) = loc else { continue };
            if !wanted(kind, sink) {
                continue;
            }
            if kind == PartKind::Other {
                note_unexpected(&mut st, &n);
            }
            let e = z.by_name(&n).map_err(|e| ImportError::Zip(e.to_string()))?;
            if e.size() > MAX_NESTED_PART {
                return Err(ImportError::Zip(format!(
                    "a part is larger than {} MiB; unzip the export and import the folder",
                    MAX_NESTED_PART >> 20
                )));
            }
            let mut buf = Vec::with_capacity(e.size() as usize);
            e.take(MAX_NESTED_PART + 1).read_to_end(&mut buf)?;
            read_part_or_skip(Cursor::new(buf), kind, sink, &mut st)?;
        }
        return Ok(Some(st));
    }
    // A single part: memories or a conversations part without the v1 `conversations.json`
    // at its root (a v1 export is left to the v1 reader).
    let has_memories = names.iter().any(|n| is_memories_entry(n));
    let has_conv_dir = names
        .iter()
        .any(|n| n.contains("conversations/") && n.ends_with(".json"));
    if !has_memories && !has_conv_dir {
        return Ok(None);
    }
    st.parts = 1;
    let mut inner = z.into_inner();
    inner.rewind()?;
    if has_memories {
        read_part(&mut inner, PartKind::Memories, sink, &mut st)?;
        st.opened = 1;
    }
    if has_conv_dir && sink.conversations {
        inner.rewind()?;
        read_part(&mut inner, PartKind::Conversations(0), sink, &mut st)?;
        st.opened = 1;
    }
    Ok(Some(st))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_kinds_and_manifests() {
        assert_eq!(
            PartKind::of("conversations-002.zip"),
            PartKind::Conversations(2)
        );
        assert_eq!(PartKind::of("x/memories.zip"), PartKind::Memories);
        assert_eq!(
            PartKind::of("claude_code_cloud.zip"),
            PartKind::ClaudeCodeCloud
        );
        assert_eq!(PartKind::of("light_metadata.zip"), PartKind::LightMetadata);
        assert_eq!(PartKind::of("random.zip"), PartKind::Other);
        assert!(!PartKind::Feedback.is_read() && PartKind::Memories.is_read());
        assert_eq!(
            manifest_parts(br#"{"files":[{"name":"memories.zip","size":3},"conversations-001.zip","readme.txt"]}"#),
            Some(vec!["memories.zip".into(), "conversations-001.zip".into()])
        );
        // The real shape (2026-11-05): `data_files`, `filename`; the URL is ignored.
        assert_eq!(
            manifest_parts(
                br#"{"instructions":"Download each file.","created_at":"2026-11-05T10:00:00Z","total_files":2,
                "data_files":[
                  {"batch_index":0,"export_url":"https://example.invalid/a?sig=x","category":"conversations","part":0,"filename":"conversations-000.zip"},
                  {"batch_index":1,"export_url":"https://example.invalid/b?sig=y","category":"memories","part":0,"filename":"memories-000.zip"}]}"#
            ),
            Some(vec!["conversations-000.zip".into(), "memories-000.zip".into()])
        );
        assert_eq!(PartKind::of("memories-000.zip"), PartKind::Memories);
        assert_eq!(
            PartKind::of("conversations-000.zip"),
            PartKind::Conversations(0)
        );
        assert_eq!(
            manifest_parts(br#"[{"uuid":"x","chat_messages":[]}]"#),
            None
        );
        assert_eq!(manifest_parts(b"not json"), None);
    }

    #[test]
    fn memory_files_need_prose() {
        let m = memory_file(
            "memories/ab-1.json",
            &br#"{"conversations_memory":"Alex is an engineer.","x":1}"#[..],
        )
        .expect("ok")
        .expect("some");
        assert_eq!(m.id, "ab-1");
        assert!(
            memory_file("memories/e.json", &br#"{"conversations_memory":"  "}"#[..])
                .expect("ok")
                .is_none()
        );
        assert!(memory_file("memories/e.json", &b"{"[..]).is_err());
    }
}
