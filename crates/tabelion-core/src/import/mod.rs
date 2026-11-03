//! Import (SPEC-05): ChatGPT and Claude data exports → candidate memories for owner review.
//!
//! The only vendor-specific code in the core (CLAUDE.md): [`chatgpt`] and [`claude`] parse an
//! export (a `.zip` or its `conversations.json`) into neutral [`Conversation`]s, streaming one
//! conversation at a time so memory stays bounded by the largest conversation, not the
//! export. [`extract`] turns user messages into [`Candidate`]s deterministically (no model);
//! a [`Labeler`] suggests labels. Malformed input is an [`ImportError`], never a panic.
//!
//! Nothing here writes: candidates become `MemoryProposed` events through the daemon, and
//! nothing reaches search or an agent until the owner accepts it.

pub mod chatgpt;
pub mod claude;
pub mod dedup;
pub mod extract;
pub mod labeler;
mod stream;
pub mod time;

use std::io::{BufRead, BufReader, Read, Seek};
use std::path::Path;

pub use dedup::{is_near_duplicate, jaccard, normalize};
pub use extract::{extract, extract_memories, Candidate};
pub use labeler::{KeywordLabeler, Labeler};

/// Largest decompressed `conversations.json` accepted from a zip (zip-bomb guard).
pub const MAX_EXPORT_BYTES: u64 = 4 << 30;

/// Where an export comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// OpenAI ChatGPT data export.
    ChatGpt,
    /// Anthropic Claude data export.
    Claude,
}

impl Source {
    /// Provenance tag (`import:chatgpt`, `import:claude`).
    pub fn tag(self) -> &'static str {
        match self {
            Source::ChatGpt => "chatgpt",
            Source::Claude => "claude",
        }
    }

    /// Parse a command-line name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "chatgpt" | "openai" => Some(Source::ChatGpt),
            "claude" | "anthropic" => Some(Source::Claude),
            _ => None,
        }
    }
}

/// Who wrote a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The person exporting.
    User,
    /// The assistant.
    Assistant,
    /// System prompts, tools, anything else.
    Other,
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Author.
    pub role: Role,
    /// Plain text (non-text parts dropped).
    pub text: String,
    /// Unix ms (0 if unknown).
    pub ts: i64,
}

/// One conversation, vendor-neutral.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    /// Vendor id (sanitised: `[A-Za-z0-9_-]`, ≤ 64 chars).
    pub id: String,
    /// Title (may be empty).
    pub title: String,
    /// Unix ms (0 if unknown).
    pub ts: i64,
    /// Messages in order (ChatGPT: the active branch).
    pub messages: Vec<Message>,
}

/// Import failure. Messages never include export content.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// Reading the file failed.
    #[error("cannot read the export: {0}")]
    Io(#[from] std::io::Error),
    /// Not JSON of the expected shape.
    #[error("not a {source_name} export: {detail}")]
    Malformed {
        /// `ChatGPT` / `Claude` / `known`.
        source_name: &'static str,
        /// Where it went wrong (serde position, no content).
        detail: String,
    },
    /// A zip without `conversations.json`, or a bad zip.
    #[error("zip: {0}")]
    Zip(String),
    /// Neither format recognised.
    #[error(
        "cannot tell whether this is a ChatGPT or a Claude export; pass --from chatgpt|claude"
    )]
    Unknown,
    /// Larger than [`MAX_EXPORT_BYTES`] once decompressed.
    #[error("the export is larger than {} GiB once decompressed", MAX_EXPORT_BYTES >> 30)]
    TooLarge,
}

pub(crate) fn malformed(source: Source, e: &serde_json::Error) -> ImportError {
    ImportError::Malformed {
        source_name: match source {
            Source::ChatGpt => "ChatGPT",
            Source::Claude => "Claude",
        },
        // Line/column and category only; serde's message can quote input text.
        detail: format!(
            "{:?} error at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        ),
    }
}

pub(crate) fn clean_id(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect()
}

/// Guess the format from the start of `conversations.json`.
pub fn sniff(head: &[u8]) -> Option<Source> {
    let h = String::from_utf8_lossy(head);
    let chatgpt = h.find("\"mapping\"");
    let claude = h.find("\"chat_messages\"");
    match (chatgpt, claude) {
        (Some(a), Some(b)) => Some(if a < b {
            Source::ChatGpt
        } else {
            Source::Claude
        }),
        (Some(_), None) => Some(Source::ChatGpt),
        (None, Some(_)) => Some(Source::Claude),
        (None, None) => None,
    }
}

/// What an import read.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    /// Conversations read.
    pub conversations: usize,
    /// User messages read.
    pub user_messages: usize,
    /// Entries in the export's memory section (ChatGPT, when present).
    pub memory_entries: usize,
}

/// Parse `conversations.json` from `r`, calling `each` per conversation.
pub fn parse_each<R: Read>(
    r: R,
    source: Source,
    each: impl FnMut(Conversation) -> Result<(), ImportError>,
) -> Result<(), ImportError> {
    match source {
        Source::ChatGpt => chatgpt::parse_each(r, each),
        Source::Claude => claude::parse_each(r, each),
    }
}

/// Parse a whole `conversations.json` (tests, fuzzing; [`parse_each`] streams).
pub fn parse(bytes: &[u8], source: Source) -> Result<Vec<Conversation>, ImportError> {
    let mut out = Vec::new();
    parse_each(bytes, source, |c| {
        out.push(c);
        Ok(())
    })?;
    Ok(out)
}

/// Read an export file (`.zip` or `conversations.json`): detect the source unless given,
/// stream its conversations through `each`, and return the memory-section entries (ChatGPT
/// zips with `memories.json`) and stats.
pub fn read_export(
    path: &Path,
    source: Option<Source>,
    mut each: impl FnMut(Source, Conversation) -> Result<(), ImportError>,
) -> Result<(Source, Vec<String>, Stats), ImportError> {
    let mut f = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic)?;
    f.rewind()?;
    let mut stats = Stats::default();
    let mut memories = Vec::new();
    let mut run = |r: &mut dyn BufRead, stats: &mut Stats| -> Result<Source, ImportError> {
        let head = r.fill_buf()?;
        let src = match source {
            Some(s) => s,
            None => sniff(head).ok_or(ImportError::Unknown)?,
        };
        parse_each(r, src, |c| {
            stats.conversations += 1;
            stats.user_messages += c.messages.iter().filter(|m| m.role == Role::User).count();
            each(src, c)
        })?;
        Ok(src)
    };
    let src = if n == 4 && &magic == b"PK\x03\x04" {
        let mut zip = zip::ZipArchive::new(f).map_err(|e| ImportError::Zip(e.to_string()))?;
        let names: Vec<String> = zip.file_names().map(str::to_owned).collect();
        let pick = |want: &str| {
            names
                .iter()
                .filter(|n| n.rsplit('/').next() == Some(want))
                .min_by_key(|n| n.len())
                .cloned()
        };
        let conv = pick("conversations.json")
            .ok_or_else(|| ImportError::Zip("no conversations.json inside".into()))?;
        let src = {
            let entry = zip
                .by_name(&conv)
                .map_err(|e| ImportError::Zip(e.to_string()))?;
            let mut r = BufReader::with_capacity(64 << 10, Limited::new(entry));
            run(&mut r, &mut stats)?
        };
        if src == Source::ChatGpt {
            if let Some(m) = pick("memories.json").or_else(|| pick("memory.json")) {
                let entry = zip
                    .by_name(&m)
                    .map_err(|e| ImportError::Zip(e.to_string()))?;
                memories = chatgpt::parse_memories(Limited::new(entry))?;
                stats.memory_entries = memories.len();
            }
        }
        src
    } else {
        let mut r = BufReader::with_capacity(64 << 10, f);
        run(&mut r, &mut stats)?
    };
    Ok((src, memories, stats))
}

/// A reader that fails once more than [`MAX_EXPORT_BYTES`] were read.
struct Limited<R> {
    inner: R,
    left: u64,
}

impl<R> Limited<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            left: MAX_EXPORT_BYTES,
        }
    }
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.left = self
            .left
            .checked_sub(n as u64)
            .ok_or_else(|| std::io::Error::other(ImportError::TooLarge.to_string()))?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_and_source_names() {
        assert_eq!(
            sniff(br#"[{"title":"x","mapping":{}}]"#),
            Some(Source::ChatGpt)
        );
        assert_eq!(
            sniff(br#"[{"uuid":"u","chat_messages":[]}]"#),
            Some(Source::Claude)
        );
        assert_eq!(sniff(br#"[{"x":1}]"#), None);
        assert_eq!(sniff(b"\xff\xfe"), None);
        assert_eq!(Source::parse("chatgpt"), Some(Source::ChatGpt));
        assert_eq!(Source::parse("anthropic"), Some(Source::Claude));
        assert_eq!(Source::parse("gemini"), None);
        assert_eq!(Source::ChatGpt.tag(), "chatgpt");
        assert_eq!(clean_id("a/b\\c d-1_2"), "abcd-1_2");
    }
}
