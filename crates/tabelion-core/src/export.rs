//! Markdown export: one file per accepted memory, YAML front matter with ids, labels and
//! provenance. Forgotten and proposed memories are never exported.

use std::io::Write;
use std::path::Path;

use crate::error::{CoreError, Result};
use crate::model::MemoryType;
use crate::projection::{Memory, SpaceState};

/// JSON string literal — also a valid YAML double-quoted scalar.
fn q(s: &str) -> Result<String> {
    serde_json::to_string(s).map_err(|_| CoreError::Invalid("unencodable string"))
}

fn type_name(t: MemoryType) -> &'static str {
    match t {
        MemoryType::Fact => "fact",
        MemoryType::Preference => "preference",
        MemoryType::Event => "event",
        MemoryType::Decision => "decision",
        MemoryType::DocumentRef => "document_ref",
    }
}

/// Render one memory as a Markdown document with front matter. `None` if it has no content.
pub fn render(m: &Memory) -> Result<Option<String>> {
    let Some(content) = &m.content else {
        return Ok(None);
    };
    let labels: Result<Vec<String>> = m.labels.iter().map(|l| q(l.as_str())).collect();
    let p = &m.provenance;
    let mut out = String::with_capacity(content.len() + 512);
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", q(&m.id.to_string())?));
    out.push_str(&format!("space_id: {}\n", q(&m.space_id.to_string())?));
    out.push_str(&format!("type: {}\n", type_name(m.memory_type)));
    out.push_str(&format!("labels: [{}]\n", labels?.join(", ")));
    out.push_str(&format!("confidence: {}\n", m.confidence));
    out.push_str(&format!("schema_version: {}\n", m.schema_version));
    out.push_str(&format!("proposed_at: {}\n", m.proposed_at));
    if let Some(a) = m.accepted_at {
        out.push_str(&format!("accepted_at: {a}\n"));
    }
    out.push_str("provenance:\n");
    out.push_str(&format!("  source: {}\n", q(&p.source)?));
    out.push_str(&format!("  actor: {}\n", q(&p.actor)?));
    out.push_str(&format!("  ts: {}\n", p.ts));
    out.push_str(&format!("  derivation: {}\n", q(&p.derivation)?));
    out.push_str("---\n\n");
    out.push_str(content);
    if !content.ends_with('\n') {
        out.push('\n');
    }
    Ok(Some(out))
}

fn write_private(path: &Path, body: &str) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(body.as_bytes())?;
    f.sync_all()
}

/// Write `<dir>/<memory_id>.md` for each accepted memory of `state`. Returns the count.
pub fn export_markdown(state: &SpaceState, dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(dir)?;
    let mut n = 0;
    for m in state.accepted_memories() {
        if let Some(doc) = render(m)? {
            write_private(&dir.join(format!("{}.md", m.id)), &doc)?;
            n += 1;
        }
    }
    tracing::info!(space = %state.space_id, files = n, "markdown export written");
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{MemoryId, SpaceId};
    use crate::model::{Label, Provenance};
    use crate::projection::MemoryStatus;

    fn mem(content: Option<&str>) -> Memory {
        Memory {
            forget_proposed: None,
            forget_reason: None,
            id: MemoryId::new(),
            space_id: SpaceId::new(),
            memory_type: MemoryType::Preference,
            content: content.map(str::to_owned),
            labels: vec![Label::new("food").expect("l")],
            provenance: Provenance {
                source: "manual".into(),
                actor: "me \"x\"".into(),
                ts: 7,
                derivation: "verbatim".into(),
                origin_ref: None,
                supersedes: None,
            },
            confidence: 0.75,
            status: MemoryStatus::Accepted,
            schema_version: 1,
            proposed_at: 1,
            accepted_at: Some(2),
            forgotten_at: None,
        }
    }

    #[test]
    fn renders_front_matter() {
        let m = mem(Some("Prefers green tea\n---\nnot front matter"));
        let doc = render(&m).expect("render").expect("some");
        assert!(doc.starts_with("---\n"));
        assert!(doc.contains(&format!("id: \"{}\"\n", m.id)));
        assert!(doc.contains("type: preference\n"));
        assert!(doc.contains("labels: [\"food\"]\n"));
        assert!(doc.contains("confidence: 0.75\n"));
        assert!(doc.contains("  actor: \"me \\\"x\\\"\"\n"));
        assert!(doc.ends_with("Prefers green tea\n---\nnot front matter\n"));
    }

    #[test]
    fn no_content_renders_nothing() {
        assert!(render(&mem(None)).expect("render").is_none());
    }
}
