//! The `tabelion.v1` tool contract, loaded from `docs/door/tools.v1.json` (the source of
//! truth, NEVER-BREAK §5), and the argument types each tool accepts.

use std::borrow::Cow;
use std::sync::Arc;

use serde::Deserialize;

use crate::policy::OpKind;

/// Contract namespace.
pub const NAMESPACE: &str = "tabelion.v1";

/// The contract file, embedded at build time.
pub const TOOLS_V1_JSON: &str = include_str!("../../../docs/door/tools.v1.json");

/// One tool of the contract.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    /// Name (MCP tool name).
    pub name: String,
    /// Title.
    pub title: String,
    /// Description shown to models.
    pub description: String,
    /// Operation class required (`None`: callable by anyone, i.e. `request_grant`).
    pub op: Option<OpKind>,
    /// JSON Schema of the arguments.
    pub input_schema: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTool {
    name: String,
    title: String,
    description: String,
    op: Option<String>,
    input_schema: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawContract {
    namespace: String,
    tools: Vec<RawTool>,
}

/// Parse the embedded contract.
pub fn tools_v1() -> Result<Vec<ToolSpec>, String> {
    let c: RawContract =
        serde_json::from_str(TOOLS_V1_JSON).map_err(|e| format!("tools.v1.json: {e}"))?;
    if c.namespace != NAMESPACE {
        return Err("tools.v1.json: wrong namespace".into());
    }
    c.tools
        .into_iter()
        .map(|t| {
            let op = match t.op.as_deref() {
                None => None,
                Some("read") => Some(OpKind::Read),
                Some("write") => Some(OpKind::Write),
                Some("act") => Some(OpKind::Act),
                Some(_) => return Err(format!("tools.v1.json: bad op for {}", t.name)),
            };
            Ok(ToolSpec {
                name: t.name,
                title: t.title,
                description: t.description,
                op,
                input_schema: t.input_schema,
            })
        })
        .collect()
}

impl ToolSpec {
    /// As an MCP tool definition.
    pub fn to_mcp(&self) -> rmcp::model::Tool {
        let mut t = rmcp::model::Tool::new(
            Cow::Owned(self.name.clone()),
            Cow::Owned(self.description.clone()),
            Arc::new(self.input_schema.clone()),
        );
        t.title = Some(self.title.clone());
        t
    }
}

fn default_limit() -> u32 {
    10
}
fn default_max_tokens() -> u32 {
    2000
}
fn default_confidence() -> f32 {
    0.5
}

/// `search_context` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    /// Free text.
    pub query: String,
    /// Narrowing labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Max results (1–50).
    #[serde(default = "default_limit")]
    pub limit: u32,
    /// Why, shown to the owner if they are asked (SPEC-07.2; additive).
    #[serde(default)]
    pub reason: Option<String>,
}

/// `get_context_pack` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackArgs {
    /// Task description (hashed into the ledger).
    pub task: String,
    /// Token budget (64–32000).
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Why, shown to the owner if they are asked (SPEC-07.2; additive).
    #[serde(default)]
    pub reason: Option<String>,
}

/// `remember` provenance.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceArg {
    /// How the agent derived the content.
    pub derivation: String,
}

/// `remember` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberArgs {
    /// Memory text.
    pub content: String,
    /// Labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Type (default fact).
    #[serde(default)]
    pub memory_type: Option<tabelion_core::MemoryType>,
    /// Confidence in [0, 1].
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    /// Provenance.
    pub provenance: ProvenanceArg,
}

/// `forget` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetArgs {
    /// Memory id (UUID).
    pub memory_id: String,
}

/// `log_action` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogActionArgs {
    /// What the agent did.
    pub description: String,
    /// Memories involved.
    #[serde(default)]
    pub object_ids: Vec<String>,
    /// External reference (ticket, URL...).
    #[serde(default)]
    pub external_ref: Option<String>,
}

/// `request_grant` ops.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpsArg {
    /// Read.
    #[serde(default)]
    pub read: bool,
    /// Write.
    #[serde(default)]
    pub write: bool,
    /// Act.
    #[serde(default)]
    pub act: bool,
}

/// `request_grant` limits.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsArg {
    /// Calls per minute.
    #[serde(default)]
    pub rate_per_min: Option<u32>,
    /// Total calls.
    #[serde(default)]
    pub count: Option<u64>,
    /// Budget (placeholder; recorded, not enforced in v0.1).
    #[serde(default)]
    pub budget: Option<u64>,
}

/// `request_grant` arguments.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestGrantArgs {
    /// Labels requested.
    pub labels: Vec<String>,
    /// Operations requested.
    pub ops: OpsArg,
    /// Seconds.
    pub ttl: u64,
    /// Limits requested.
    #[serde(default)]
    pub limits: LimitsArg,
    /// Why (shown to the owner).
    #[serde(default)]
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A value valid for `schema` (minimal objects: required properties only unless `full`).
    fn sample(schema: &Value, full: bool) -> Value {
        match schema["type"].as_str() {
            Some("object") => {
                let props = schema["properties"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                let required: Vec<&str> = schema["required"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                Value::Object(
                    props
                        .iter()
                        .filter(|(k, _)| full || required.contains(&k.as_str()))
                        .map(|(k, v)| (k.clone(), sample(v, full)))
                        .collect(),
                )
            }
            Some("string") if schema["format"] == "uuid" => {
                json!("00000000-0000-4000-8000-000000000000")
            }
            Some("string") => match schema["enum"].as_array() {
                Some(e) => e[0].clone(),
                None => json!("x"),
            },
            Some("integer") => schema["minimum"].clone(),
            Some("number") => json!(0.5),
            Some("boolean") => json!(true),
            Some("array") => json!([sample(&schema["items"], full)]),
            _ => Value::Null,
        }
    }

    fn accepts(tool: &str, v: &Value) -> bool {
        let v = v.clone();
        match tool {
            "search_context" => serde_json::from_value::<SearchArgs>(v).is_ok(),
            "get_context_pack" => serde_json::from_value::<PackArgs>(v).is_ok(),
            "remember" => serde_json::from_value::<RememberArgs>(v).is_ok(),
            "forget" => serde_json::from_value::<ForgetArgs>(v).is_ok(),
            "log_action" => serde_json::from_value::<LogActionArgs>(v).is_ok(),
            "request_grant" => serde_json::from_value::<RequestGrantArgs>(v).is_ok(),
            other => panic!("tool {other} has no argument type"),
        }
    }

    #[test]
    fn contract_parses_with_six_tools_and_ops() {
        let tools = tools_v1().expect("contract");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "search_context",
                "get_context_pack",
                "remember",
                "forget",
                "log_action",
                "request_grant"
            ]
        );
        assert!(tools
            .iter()
            .all(|t| t.input_schema["additionalProperties"] == false));
        let ops: Vec<Option<OpKind>> = tools.iter().map(|t| t.op).collect();
        use OpKind::*;
        assert_eq!(
            ops,
            [
                Some(Read),
                Some(Read),
                Some(Write),
                Some(Write),
                Some(Act),
                None
            ]
        );
        let mcp = tools[0].to_mcp();
        assert_eq!(mcp.name, "search_context");
        assert_eq!(mcp.title.as_deref(), Some("Search context"));
    }

    #[test]
    fn argument_types_match_the_contract() {
        for t in tools_v1().expect("contract") {
            let schema = Value::Object(t.input_schema.clone());
            let min = sample(&schema, false);
            let full = sample(&schema, true);
            assert!(accepts(&t.name, &min), "{}: required-only {min}", t.name);
            assert!(accepts(&t.name, &full), "{}: every property {full}", t.name);
            // Each required property is required by the type too.
            for k in min.as_object().expect("obj").keys() {
                let mut v = min.clone();
                v.as_object_mut().expect("obj").remove(k);
                assert!(!accepts(&t.name, &v), "{}: {k} should be required", t.name);
            }
            // Unknown properties are rejected (additionalProperties: false).
            let mut v = full.clone();
            v.as_object_mut()
                .expect("obj")
                .insert("unexpected".into(), json!(1));
            assert!(
                !accepts(&t.name, &v),
                "{}: unknown property accepted",
                t.name
            );
        }
    }
}
