//! Claude export: `conversations.json` is an array of conversations, each with a flat list of
//! `chat_messages` (`sender`: `human` | `assistant`). Text is in `text`, or in `content`
//! parts of type `text`. Unknown fields are ignored.

use std::io::Read;

use serde::Deserialize;

use super::time::rfc3339_to_ms;
use super::{clean_id, Conversation, ImportError, Message, Role, Source};

#[derive(Deserialize)]
struct RawConv {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    chat_messages: Option<Vec<RawMsg>>,
}

#[derive(Deserialize)]
struct RawMsg {
    #[serde(default)]
    sender: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    content: Option<Vec<RawPart>>,
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct RawPart {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

fn convert(c: RawConv) -> Conversation {
    let ts = c.created_at.as_deref().and_then(rfc3339_to_ms).unwrap_or(0);
    let messages = c
        .chat_messages
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| {
            let from_parts: Vec<String> = m
                .content
                .unwrap_or_default()
                .into_iter()
                .filter(|p| p.kind.as_deref().is_none_or(|k| k == "text"))
                .filter_map(|p| p.text)
                .collect();
            let text = match m.text.filter(|t| !t.trim().is_empty()) {
                Some(t) => t,
                None => from_parts.join("\n"),
            };
            if text.trim().is_empty() {
                return None;
            }
            Some(Message {
                role: match m.sender.as_deref() {
                    Some("human") | Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    _ => Role::Other,
                },
                text,
                ts: m
                    .created_at
                    .as_deref()
                    .and_then(rfc3339_to_ms)
                    .unwrap_or(ts),
            })
        })
        .collect();
    Conversation {
        id: clean_id(c.uuid.as_deref().unwrap_or_default()),
        title: c.name.unwrap_or_default(),
        ts,
        messages,
    }
}

/// Stream the conversations of a Claude `conversations.json`.
pub fn parse_each<R: Read>(
    r: R,
    mut each: impl FnMut(Conversation) -> Result<(), ImportError>,
) -> Result<(), ImportError> {
    super::stream::for_each(r, Source::Claude, |c: RawConv| each(convert(c)))
}

/// Parse one Claude conversation object (`conversations/<id>.json` in a v2 export part).
pub fn parse_one(bytes: &[u8]) -> Result<Conversation, ImportError> {
    let c: RawConv =
        serde_json::from_slice(bytes).map_err(|e| super::malformed(Source::Claude, &e))?;
    if c.chat_messages.is_none() {
        return Err(ImportError::Malformed {
            source_name: "Claude",
            detail: "conversation without chat_messages".into(),
        });
    }
    Ok(convert(c))
}

/// Parse a whole Claude `conversations.json`.
pub fn parse(bytes: &[u8]) -> Result<Vec<Conversation>, ImportError> {
    super::parse(bytes, Source::Claude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_parts_and_errors() {
        let j = br#"[{"uuid":"u-1","name":"N","created_at":"2024-05-01T10:00:00Z","account":{"x":1},
          "chat_messages":[
            {"sender":"human","text":"hello","created_at":"2024-05-01T10:00:01.250Z"},
            {"sender":"assistant","text":"","content":[{"type":"text","text":"from parts"},{"type":"image"}]},
            {"sender":"human","text":"   "}]}]"#;
        let c = parse(j).expect("parse");
        assert_eq!(c[0].id, "u-1");
        assert_eq!(c[0].messages.len(), 2, "blank message dropped");
        assert_eq!(c[0].messages[0].ts, 1_714_557_601_250);
        assert_eq!(c[0].messages[1].text, "from parts");
        assert_eq!(c[0].messages[1].role, Role::Assistant);
        for bad in [
            &b"{\"chat_messages\":[]}"[..],
            b"[{\"chat_messages\": \"no\"}]",
            b"[",
            b"\xff\xfe",
        ] {
            assert!(parse(bad).is_err());
        }
    }
}
