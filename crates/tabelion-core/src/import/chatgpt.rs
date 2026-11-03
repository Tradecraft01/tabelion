//! ChatGPT export: `conversations.json` is an array of conversations, each a tree of message
//! nodes (`mapping`) with the active branch ending at `current_node`. Unknown fields are
//! ignored; values of the wrong type are a [`super::ImportError::Malformed`].

use std::collections::{HashMap, HashSet};
use std::io::Read;

use serde::Deserialize;
use serde_json::Value;

use super::time::secs_to_ms;
use super::{clean_id, Conversation, ImportError, Message, Role, Source};

#[derive(Deserialize)]
struct RawConv {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    create_time: Option<f64>,
    #[serde(default)]
    mapping: Option<HashMap<String, RawNode>>,
    #[serde(default)]
    current_node: Option<String>,
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(default)]
    message: Option<RawMsg>,
    #[serde(default)]
    parent: Option<String>,
}

#[derive(Deserialize)]
struct RawMsg {
    #[serde(default)]
    author: Option<RawAuthor>,
    #[serde(default)]
    content: Option<RawContent>,
    #[serde(default)]
    create_time: Option<f64>,
}

#[derive(Deserialize)]
struct RawAuthor {
    #[serde(default)]
    role: Option<String>,
}

#[derive(Deserialize)]
struct RawContent {
    #[serde(default)]
    parts: Option<Vec<Value>>,
}

fn role(r: Option<&str>) -> Role {
    match r {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => Role::Other,
    }
}

fn message(m: &RawMsg, fallback_ts: i64) -> Option<Message> {
    let text: Vec<&str> = m
        .content
        .as_ref()?
        .parts
        .as_ref()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let text = text.join("\n");
    if text.trim().is_empty() {
        return None;
    }
    Some(Message {
        role: role(m.author.as_ref().and_then(|a| a.role.as_deref())),
        text,
        ts: m.create_time.and_then(secs_to_ms).unwrap_or(fallback_ts),
    })
}

fn convert(c: RawConv) -> Conversation {
    let ts = c.create_time.and_then(secs_to_ms).unwrap_or(0);
    let mapping = c.mapping.unwrap_or_default();
    let mut messages = Vec::new();
    match c
        .current_node
        .as_deref()
        .filter(|n| mapping.contains_key(*n))
    {
        // The active branch: walk parents from the current node (cycle-safe), then reverse.
        Some(start) => {
            let mut seen = HashSet::new();
            let mut at = Some(start.to_owned());
            while let Some(id) = at {
                if !seen.insert(id.clone()) {
                    break;
                }
                let Some(node) = mapping.get(&id) else { break };
                if let Some(m) = node.message.as_ref().and_then(|m| message(m, ts)) {
                    messages.push(m);
                }
                at = node.parent.clone();
            }
            messages.reverse();
        }
        // No current node: every message, by time.
        None => {
            messages = mapping
                .values()
                .filter_map(|n| n.message.as_ref().and_then(|m| message(m, ts)))
                .collect();
            messages.sort_by_key(|m| m.ts);
        }
    }
    Conversation {
        id: clean_id(c.id.or(c.conversation_id).as_deref().unwrap_or_default()),
        title: c.title.unwrap_or_default(),
        ts,
        messages,
    }
}

/// Stream the conversations of a ChatGPT `conversations.json`.
pub fn parse_each<R: Read>(
    r: R,
    mut each: impl FnMut(Conversation) -> Result<(), ImportError>,
) -> Result<(), ImportError> {
    super::stream::for_each(r, Source::ChatGpt, |c: RawConv| each(convert(c)))
}

/// Parse a whole ChatGPT `conversations.json`.
pub fn parse(bytes: &[u8]) -> Result<Vec<Conversation>, ImportError> {
    super::parse(bytes, Source::ChatGpt)
}

/// The memory section (`memories.json`, when the export has one): an array of strings or of
/// objects with `content`/`text`. Other entries are skipped.
pub fn parse_memories<R: Read>(r: R) -> Result<Vec<String>, ImportError> {
    let mut out = Vec::new();
    super::stream::for_each(r, Source::ChatGpt, |v: Value| {
        let t = match &v {
            Value::String(s) => Some(s.as_str()),
            Value::Object(o) => o
                .get("content")
                .or_else(|| o.get("text"))
                .and_then(Value::as_str),
            _ => None,
        };
        if let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) {
            out.push(t.to_owned());
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_branch_unknown_fields_and_errors() {
        let j = br#"[{"id":"c-1","title":"T","create_time":1700000000.5,"extra":{"x":1},
          "current_node":"n3","mapping":{
            "n0":{"message":null,"parent":null},
            "n1":{"message":{"author":{"role":"user"},"content":{"parts":["first"]},"create_time":1700000001},"parent":"n0"},
            "n2":{"message":{"author":{"role":"assistant"},"content":{"parts":["edited away"]}},"parent":"n1"},
            "n3":{"message":{"author":{"role":"assistant"},"content":{"parts":["kept", {"image":1}]}},"parent":"n1"}}}]"#;
        let c = parse(j).expect("parse");
        assert_eq!(c[0].id, "c-1");
        let texts: Vec<&str> = c[0].messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["first", "kept"], "active branch only");
        assert_eq!(c[0].messages[0].role, Role::User);
        assert_eq!(c[0].messages[0].ts, 1_700_000_001_000);
        // Cycle in parents: terminates.
        let j = br#"[{"current_node":"a","mapping":{"a":{"parent":"b","message":{"author":{"role":"user"},"content":{"parts":["x"]}}},"b":{"parent":"a"}}}]"#;
        assert_eq!(parse(j).expect("cycle")[0].messages.len(), 1);
        for bad in [&b"{}"[..], b"[{\"title\": 5}]", b"[1,", b"not json", b"[]x"] {
            assert!(
                matches!(parse(bad), Err(ImportError::Malformed { .. })),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert!(parse(b"[]").expect("empty").is_empty());
    }

    #[test]
    fn memories_section() {
        let m = parse_memories(
            &br#"["Lives in Bilbao", {"content": "Vegetarian"}, {"x":1}, 3, " "]"#[..],
        )
        .expect("memories");
        assert_eq!(m, ["Lives in Bilbao", "Vegetarian"]);
    }
}
