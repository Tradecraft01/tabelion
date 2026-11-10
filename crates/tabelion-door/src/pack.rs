//! Context packs (SPEC-04 §6): a precomputed briefing per (space, scope), cached and invalidated
//! when the space changes. v1 builder is a deterministic template (no LLM) so tests are stable;
//! curated builders plug in through [`PackBuilder`] (SPEC-07).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tabelion_core::{Label, Memory, MemoryId, SpaceId};

use crate::redact::Redactor;

/// One memory as it appears in a pack (already redacted when required).
#[derive(Clone, Debug, PartialEq)]
pub struct PackItem {
    /// Source memory.
    pub memory_id: MemoryId,
    /// Rendered line.
    pub line: String,
}

/// A built pack.
#[derive(Clone, Debug, PartialEq)]
pub struct Pack {
    /// Header line(s).
    pub header: String,
    /// Items in render order.
    pub items: Vec<PackItem>,
}

/// Rough token estimate (≈ 4 bytes per token, rounded up).
pub fn estimate_tokens(s: &str) -> usize {
    s.len().div_ceil(4)
}

impl Pack {
    /// Render within `max_tokens`: header plus as many whole items as fit. Returns the text and
    /// the ids of the memories included.
    pub fn render(&self, max_tokens: usize) -> (String, Vec<MemoryId>) {
        let budget = max_tokens.saturating_mul(4);
        let mut out = String::with_capacity(budget.min(1 << 20));
        out.push_str(&self.header);
        let mut ids = Vec::new();
        for it in &self.items {
            if out.len() + it.line.len() > budget {
                break;
            }
            out.push_str(&it.line);
            ids.push(it.memory_id);
        }
        (out, ids)
    }
}

/// A memory selected for a pack, with whether its text must be redacted.
#[derive(Clone, Copy, Debug)]
pub struct PackInput<'a> {
    /// The memory.
    pub memory: &'a Memory,
    /// Apply redaction to its text.
    pub redact: bool,
}

/// Builds packs. Implementations must be deterministic for a given input.
pub trait PackBuilder: Send + Sync + 'static {
    /// Build a pack for `scope` from `memories`.
    fn build(&self, scope: &[Label], memories: &[PackInput<'_>], redactor: &Redactor) -> Pack;
}

/// v1 template builder: header with the scope, then one line per memory ordered by labels,
/// type and id.
#[derive(Clone, Copy, Debug, Default)]
pub struct TemplatePackBuilder;

impl PackBuilder for TemplatePackBuilder {
    fn build(&self, scope: &[Label], memories: &[PackInput<'_>], redactor: &Redactor) -> Pack {
        let scope: Vec<&str> = scope.iter().map(Label::as_str).collect();
        let header = format!(
            "# Context pack\nScope: {}\nMemories: {}\n\n",
            scope.join(", "),
            memories.len()
        );
        let mut sorted: Vec<&PackInput<'_>> = memories.iter().collect();
        sorted
            .sort_by(|a, b| (&a.memory.labels, a.memory.id).cmp(&(&b.memory.labels, b.memory.id)));
        let items = sorted
            .into_iter()
            .filter_map(|p| {
                let text = p.memory.content.as_deref()?;
                let text =
                    redactor.serve(text, p.memory.labels.iter().map(Label::as_str), !p.redact);
                let labels: Vec<&str> = p.memory.labels.iter().map(Label::as_str).collect();
                let kind = serde_json::to_value(p.memory.memory_type)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                Some(PackItem {
                    memory_id: p.memory.id,
                    line: format!(
                        "- [{}] ({kind}) {}\n",
                        labels.join(", "),
                        text.replace('\n', " ")
                    ),
                })
            })
            .collect();
        Pack { header, items }
    }
}

/// Cache key: the space and the applicable grants' label sets (with their pii flag implied).
pub type PackKey = (SpaceId, Vec<Vec<Label>>);

/// Packs by key, tagged with the space head they were built at.
#[derive(Debug, Default)]
pub struct PackCache {
    map: Mutex<HashMap<PackKey, (u64, Arc<Pack>)>>,
}

impl PackCache {
    /// The cached pack if it was built at `head`.
    pub fn get(&self, key: &PackKey, head: u64) -> Option<Arc<Pack>> {
        let m = self.map.lock().unwrap_or_else(|p| p.into_inner());
        m.get(key)
            .filter(|(h, _)| *h == head)
            .map(|(_, p)| Arc::clone(p))
    }

    /// Store a pack built at `head`.
    pub fn put(&self, key: PackKey, head: u64, pack: Arc<Pack>) {
        let mut m = self.map.lock().unwrap_or_else(|p| p.into_inner());
        m.insert(key, (head, pack));
    }

    /// Keys whose pack is older than `head` for `space` (to refresh in the background).
    pub fn stale_keys(&self, space: &SpaceId, head: u64) -> Vec<PackKey> {
        let m = self.map.lock().unwrap_or_else(|p| p.into_inner());
        m.iter()
            .filter(|((s, _), (h, _))| s == space && *h != head)
            .map(|(k, _)| k.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabelion_core::{MemoryStatus, MemoryType, Provenance};

    fn mem(text: &str, labels: &[&str]) -> Memory {
        Memory {
            forget_proposed: None,
            forget_reason: None,
            id: MemoryId::new(),
            space_id: SpaceId::new(),
            memory_type: MemoryType::Fact,
            content: Some(text.into()),
            labels: labels.iter().map(|l| Label::new(*l).expect("l")).collect(),
            provenance: Provenance {
                source: "t".into(),
                actor: "t".into(),
                ts: 0,
                derivation: "verbatim".into(),
                origin_ref: None,
                supersedes: None,
            },
            confidence: 1.0,
            status: MemoryStatus::Accepted,
            schema_version: 2,
            proposed_at: 0,
            accepted_at: Some(0),
            forgotten_at: None,
        }
    }

    #[test]
    fn template_is_deterministic_redacts_and_truncates() {
        let a = mem("Prefers green tea", &["food"]);
        let b = mem("Email me at a@b.io", &["contact"]);
        let inputs = [
            PackInput {
                memory: &a,
                redact: true,
            },
            PackInput {
                memory: &b,
                redact: true,
            },
        ];
        let scope = [
            Label::new("contact").expect("l"),
            Label::new("food").expect("l"),
        ];
        // The owner turned contact details off for `contact` (ADR-0020): redacted.
        let strict = Redactor::default().with_shown_in(&[]);
        let p1 = TemplatePackBuilder.build(&scope, &inputs, &strict);
        let rev = [inputs[1], inputs[0]];
        assert_eq!(p1, TemplatePackBuilder.build(&scope, &rev, &strict));
        // By default a `contact` memory's email is served.
        let (shown, _) = TemplatePackBuilder
            .build(&scope, &inputs, &Redactor::default())
            .render(10_000);
        assert!(shown.contains("Email me at a@b.io"), "{shown}");
        let (text, ids) = p1.render(10_000);
        assert!(text.starts_with("# Context pack\nScope: contact, food\n"));
        assert!(text.contains("- [contact] (fact) Email me at [email]\n"));
        assert!(text.contains("- [food] (fact) Prefers green tea\n"));
        assert_eq!(ids.len(), 2);
        let (short, ids) = p1.render(estimate_tokens(&p1.header) + 2);
        assert_eq!(short, p1.header);
        assert!(ids.is_empty());
    }

    #[test]
    fn cache_is_keyed_by_head() {
        let c = PackCache::default();
        let sp = SpaceId::new();
        let key: PackKey = (sp, vec![vec![Label::new("a").expect("l")]]);
        let pack = Arc::new(Pack {
            header: "h".into(),
            items: vec![],
        });
        c.put(key.clone(), 3, pack);
        assert!(c.get(&key, 3).is_some());
        assert!(c.get(&key, 4).is_none(), "space changed");
        assert_eq!(c.stale_keys(&sp, 4), vec![key.clone()]);
        assert!(c.stale_keys(&sp, 3).is_empty());
    }
}
