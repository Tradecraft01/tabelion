//! The door: `tabelion.v1` tool calls → policy → vault → response, each call recorded in the
//! ledger (write after respond). Transport-independent; [`crate::mcp`] adapts it to MCP.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use libsodium_rs::crypto_hash::sha256;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tabelion_core::{
    AgentId, Grant, GrantId, KeyStore, Label, Limits, MemoryId, MemoryType, NewGrant, NewMemory,
    Ops, Provenance, SpaceId, SpaceState, Store, Vault,
};
use tabelion_ledger::{ActorId, ActorKind, Hash, Id, Op};
use tokio::sync::RwLock;

use crate::clock::{Clock, SystemClock};
use crate::config::Identity;
use crate::ledger::{DoorLedger, Record};
use crate::pack::{Pack, PackBuilder, PackInput, PackKey, TemplatePackBuilder};
use crate::policy::{
    applicable, covers, expired_covers, pii_allowed, visible_through, DenyReason, Limiter, OpKind,
};
use crate::redact::{Redactor, PII_LABEL};
use crate::schema::{
    tools_v1, ForgetArgs, LogActionArgs, PackArgs, RememberArgs, RequestGrantArgs, SearchArgs,
    ToolSpec,
};
use crate::DoorError;

/// JSON object (tool arguments).
pub type JsonObject = serde_json::Map<String, Value>;

/// Result of a tool call as the agent sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResponse {
    /// True for refusals and failures (MCP `isError`).
    pub is_error: bool,
    /// Structured body.
    pub body: Value,
}

/// A pending or decided grant request.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantRequest {
    /// Request id (returned to the agent).
    pub request_id: uuid::Uuid,
    /// Requesting agent, if identified.
    pub agent_id: Option<AgentId>,
    /// Requesting agent's configured name, if identified.
    pub agent_name: Option<String>,
    /// Labels.
    pub labels: Vec<Label>,
    /// Operations.
    pub ops: Ops,
    /// Seconds.
    pub ttl_secs: u64,
    /// Limits.
    pub limits: Limits,
    /// Agent-supplied reason (shown to the owner only; never logged).
    pub reason: Option<String>,
    /// When (unix ms).
    pub at: i64,
    /// Daemon connection the request came from ("allow once" binds to it; ADR-0012).
    #[serde(default)]
    pub session: Option<uuid::Uuid>,
}

/// Owner's decision on a grant request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Not decided yet (the request waits for the owner).
    Pending,
    /// Refused.
    Denied,
    /// Approved as requested.
    Approved,
}

/// Asks the owner (tray prompt in the desktop app; tests use fixed answers).
pub trait Approver: Send + Sync + 'static {
    /// Decide on `req`. Must not block for long; return `Pending` to defer.
    fn decide(&self, req: &GrantRequest) -> Decision;

    /// Called once a deferred request from an identified agent is persisted, so it can be
    /// decided (the daemon tells connected apps, SPEC-07). Default: nothing.
    fn pending(&self, _req: &GrantRequest) {}
}

/// Default approver: every request waits for the owner.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeferToOwner;

impl Approver for DeferToOwner {
    fn decide(&self, _: &GrantRequest) -> Decision {
        Decision::Pending
    }
}

/// Door construction options.
pub struct DoorOptions {
    /// Space served (default: personal space).
    pub space: Option<SpaceId>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Grant approval.
    pub approver: Arc<dyn Approver>,
    /// Context-pack builder.
    pub pack_builder: Arc<dyn PackBuilder>,
}

impl Default for DoorOptions {
    fn default() -> Self {
        Self {
            space: None,
            clock: Arc::new(SystemClock),
            approver: Arc::new(DeferToOwner),
            pack_builder: Arc::new(TemplatePackBuilder),
        }
    }
}

/// Why a handler did not serve.
enum Fail {
    Refused(DenyReason, Vec<Id>),
    Internal,
}

impl From<DenyReason> for Fail {
    fn from(r: DenyReason) -> Self {
        Fail::Refused(r, Vec::new())
    }
}

impl From<tabelion_core::CoreError> for Fail {
    fn from(e: tabelion_core::CoreError) -> Self {
        tracing::error!(error = %e, "vault error during door call");
        Fail::Internal
    }
}

type Handled = Result<ToolResponse, Fail>;

fn hash(bytes: &[u8]) -> Hash {
    sha256::hash(bytes)
}

fn hash_json(v: &Value) -> Hash {
    hash(&serde_json::to_vec(v).unwrap_or_default())
}

fn actor(who: &Identity) -> ActorId {
    ActorId {
        kind: ActorKind::Agent,
        id: who.agent_id().map_or([0; 16], |a| *a.as_bytes()),
    }
}

fn parse<T: DeserializeOwned>(args: &JsonObject) -> Result<T, Fail> {
    serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| Fail::from(DenyReason::InvalidArguments))
}

fn check(cond: bool) -> Result<(), Fail> {
    if cond {
        Ok(())
    } else {
        Err(DenyReason::InvalidArguments.into())
    }
}

fn labels_arg(raw: &[String], max: usize) -> Result<Vec<Label>, Fail> {
    check(raw.len() <= max)?;
    let mut out = raw
        .iter()
        .map(|s| Label::new(s.as_str()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Fail::from(DenyReason::InvalidArguments))?;
    out.sort();
    out.dedup();
    Ok(out)
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

fn memory_id_arg(s: &str) -> Result<MemoryId, Fail> {
    s.parse()
        .map_err(|_| Fail::from(DenyReason::InvalidArguments))
}

/// Scope of a pack: label sets of the applicable grants, sorted.
fn pack_key(space: SpaceId, grants: &[&Grant]) -> PackKey {
    let mut sets: Vec<Vec<Label>> = grants.iter().map(|g| g.labels.clone()).collect();
    sets.sort();
    sets.dedup();
    (space, sets)
}

fn build_pack(
    state: &SpaceState,
    scopes: &[Vec<Label>],
    builder: &dyn PackBuilder,
    redactor: &Redactor,
) -> Pack {
    let inputs: Vec<PackInput<'_>> = state
        .accepted_memories()
        .filter_map(|m| {
            let through: Vec<&Vec<Label>> = scopes
                .iter()
                .filter(|s| !m.labels.is_empty() && m.labels.iter().all(|l| s.contains(l)))
                .collect();
            if through.is_empty() {
                return None;
            }
            let pii = through
                .iter()
                .any(|s| s.iter().any(|l| l.as_str() == PII_LABEL));
            Some(PackInput {
                memory: m,
                redact: !pii,
            })
        })
        .collect();
    let mut scope: Vec<Label> = scopes.iter().flatten().cloned().collect();
    scope.sort();
    scope.dedup();
    builder.build(&scope, &inputs, redactor)
}

fn redactor_for(state: &SpaceState) -> Redactor {
    let flagged: Vec<String> = state
        .space
        .as_ref()
        .and_then(|s| s.policies.get("redaction"))
        .and_then(|p| p.get("flagged"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Redactor::new(&flagged)
}

fn auto_accept(state: &SpaceState) -> bool {
    state
        .space
        .as_ref()
        .and_then(|s| s.policies.get("review"))
        .and_then(|p| p.get("auto_accept"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// The door for one space.
pub struct Door<S: Store + KeyStore> {
    vault: RwLock<Vault<S>>,
    space: SpaceId,
    ledger: DoorLedger,
    limiter: Limiter,
    packs: crate::pack::PackCache,
    builder: Arc<dyn PackBuilder>,
    approver: Arc<dyn Approver>,
    pub(crate) clock: Arc<dyn Clock>,
    tools: Vec<ToolSpec>,
    redactor: Mutex<(u64, Arc<Redactor>)>,
    pending: Mutex<Vec<GrantRequest>>,
    /// The owner locked Tabelion: every tool call is refused with `locked` (ADR-0014).
    locked: AtomicBool,
}

impl<S: Store + KeyStore> std::fmt::Debug for Door<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Door").field("space", &self.space).finish()
    }
}

impl<S> Door<S>
where
    S: Store + KeyStore + Clone + Send + Sync + 'static,
{
    /// Open the door on `vault`: verify (or create) the ledger, restore usage counts and
    /// precompute context packs for live grants. Must run inside a tokio runtime.
    pub async fn open(vault: Vault<S>, opts: DoorOptions) -> Result<Arc<Self>, DoorError> {
        let space = opts.space.unwrap_or_else(|| vault.personal_space());
        if vault.state(&space).is_none() {
            return Err(DoorError::Config("space not found".into()));
        }
        let tools = tools_v1().map_err(DoorError::Config)?;
        let (ledger, usage) = DoorLedger::open(
            vault.store().clone(),
            space,
            vault.signer().clone(),
            Arc::clone(&opts.clock),
        )
        .await?;
        let door = Arc::new(Self {
            vault: RwLock::new(vault),
            space,
            ledger,
            limiter: Limiter::with_counts(usage),
            packs: crate::pack::PackCache::default(),
            builder: opts.pack_builder,
            approver: opts.approver,
            clock: opts.clock,
            tools,
            redactor: Mutex::new((u64::MAX, Arc::new(Redactor::default()))),
            pending: Mutex::new(Vec::new()),
            locked: AtomicBool::new(false),
        });
        door.precompute_packs().await;
        Ok(door)
    }

    /// The tool contract served.
    pub fn tools(&self) -> &[ToolSpec] {
        &self.tools
    }

    /// The ledger of the served space.
    pub fn ledger(&self) -> &DoorLedger {
        &self.ledger
    }

    /// The vault (owner-side operations, tests).
    pub fn vault(&self) -> &RwLock<Vault<S>> {
        &self.vault
    }

    /// Space served.
    pub fn space(&self) -> SpaceId {
        self.space
    }

    /// Requests waiting for the owner.
    pub fn pending_requests(&self) -> Vec<GrantRequest> {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Lock or unlock the door (ADR-0014). While locked every tool call is refused with
    /// `locked` and recorded; nothing is served.
    pub fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::SeqCst);
    }

    /// Is the door locked?
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    /// Calls charged so far to a grant.
    pub fn usage(&self, grant: &GrantId) -> u64 {
        self.limiter.count(grant)
    }

    fn redactor(&self, state: &SpaceState) -> Arc<Redactor> {
        let mut r = self.redactor.lock().unwrap_or_else(|p| p.into_inner());
        if r.0 != state.head {
            *r = (state.head, Arc::new(redactor_for(state)));
        }
        Arc::clone(&r.1)
    }

    /// Build and cache packs for every agent's live read grants (and refresh stale ones).
    pub async fn precompute_packs(&self) {
        let v = self.vault.read().await;
        let Some(state) = v.state(&self.space) else {
            return;
        };
        let now = self.clock.now_millis();
        let mut keys: Vec<PackKey> = self.packs.stale_keys(&self.space, state.head);
        let agents: std::collections::BTreeSet<AgentId> =
            state.grants.values().map(|g| g.agent_id).collect();
        for a in agents {
            let live: Vec<&Grant> = state
                .grants
                .values()
                .filter(|g| g.agent_id == a && g.is_live(now) && g.ops.read)
                .collect();
            if !live.is_empty() {
                let k = pack_key(self.space, &live);
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        let redactor = self.redactor(state);
        for key in keys {
            if self.packs.get(&key, state.head).is_none() {
                let pack = build_pack(state, &key.1, self.builder.as_ref(), &redactor);
                self.packs.put(key, state.head, Arc::new(pack));
            }
        }
    }

    pub(crate) fn refresh_packs_in_background(self: &Arc<Self>) {
        let door = Arc::clone(self);
        tokio::spawn(async move { door.precompute_packs().await });
    }

    /// Wait until every ledger entry enqueued so far is durable.
    pub async fn flush(&self) -> Result<crate::ledger::LedgerHead, DoorError> {
        self.ledger.flush().await
    }

    /// Handle one tool call from `who`.
    pub async fn call(
        self: &Arc<Self>,
        who: &Identity,
        tool: &str,
        args: Option<JsonObject>,
    ) -> ToolResponse {
        self.call_session(who, None, tool, args).await
    }

    /// [`Door::call`] from a known client connection (the daemon's door connections): grant
    /// requests remember it, so the owner can "allow once" for that connection (ADR-0012).
    pub async fn call_session(
        self: &Arc<Self>,
        who: &Identity,
        session: Option<uuid::Uuid>,
        tool: &str,
        args: Option<JsonObject>,
    ) -> ToolResponse {
        if self.ledger.is_failed() {
            return ToolResponse {
                is_error: true,
                body: json!({"error": "unavailable", "reason": "ledger_unavailable"}),
            };
        }
        let Some(spec) = self.tools.iter().find(|t| t.name == tool) else {
            let code = if self.is_locked() {
                DenyReason::Locked.code()
            } else {
                DenyReason::UnknownTool.code()
            };
            return self.refuse(who, tool, code, Vec::new());
        };
        // Fail closed before identity, grants or arguments are looked at (ADR-0014).
        if self.is_locked() {
            return self.refuse(who, tool, DenyReason::Locked.code(), Vec::new());
        }
        if spec.op.is_some() && who.agent_id().is_none() {
            return self.refuse(who, tool, DenyReason::UnknownAgent.code(), Vec::new());
        }
        let args = args.unwrap_or_default();
        let t = std::time::Instant::now();
        let result = match tool {
            "search_context" => self.search_context(who, &args).await,
            "get_context_pack" => self.get_context_pack(who, &args).await,
            "remember" => self.remember(who, &args).await,
            "forget" => self.forget(who, &args).await,
            "log_action" => self.log_action(who, &args).await,
            "request_grant" => self.request_grant(who, session, &args).await,
            _ => Err(DenyReason::UnknownTool.into()),
        };
        let response = match result {
            Ok(r) => r,
            Err(Fail::Refused(reason, ids)) => self.refuse(who, tool, reason.code(), ids),
            Err(Fail::Internal) => self.refuse(who, tool, "internal_error", Vec::new()),
        };
        tracing::debug!(
            tool,
            error = response.is_error,
            micros = t.elapsed().as_micros() as u64,
            "door call"
        );
        response
    }

    pub(crate) fn record_raw(&self, r: Record) -> Result<u64, DoorError> {
        self.ledger.record(r)
    }

    fn record(&self, r: Record) -> Result<u64, Fail> {
        self.ledger.record(r).map_err(|_| Fail::Internal)
    }

    fn served(
        &self,
        who: &Identity,
        op: Op,
        object_ids: Vec<Id>,
        content_hash: Hash,
        charged: Vec<GrantId>,
        body: Value,
    ) -> Handled {
        self.record(Record {
            ts: self.clock.now_millis(),
            actor: actor(who),
            op,
            object_ids,
            content_hash,
            charged,
        })?;
        Ok(ToolResponse {
            is_error: false,
            body,
        })
    }

    /// Record a refusal the door did not produce itself: the proxy answered an in-flight call
    /// with `daemon_restarted` while no daemon was up (ADR-0012 §5). Unknown tool names are
    /// recorded as `unknown`.
    pub fn record_refusal(&self, who: &Identity, tool: &str, reason: &str) {
        let tool = if self.tools.iter().any(|t| t.name == tool) {
            tool
        } else {
            "unknown"
        };
        let _ = self.refuse(who, tool, reason, Vec::new());
    }

    /// Refusal: an `AccessDenied` ledger entry and a body with no data.
    fn refuse(&self, who: &Identity, tool: &str, code: &str, object_ids: Vec<Id>) -> ToolResponse {
        let recorded = self.ledger.record(Record {
            ts: self.clock.now_millis(),
            actor: actor(who),
            op: Op::AccessDenied,
            object_ids,
            content_hash: hash(format!("tabelion.v1/refused/{tool}/{code}").as_bytes()),
            charged: Vec::new(),
        });
        let error = match code {
            "invalid_arguments" | "unknown_tool" => "invalid_request",
            "internal_error" => "internal",
            _ => "access_denied",
        };
        tracing::info!(
            tool_known = self.tools.iter().any(|t| t.name == tool),
            reason = code,
            "door call refused"
        );
        ToolResponse {
            is_error: true,
            body: if recorded.is_ok() {
                match crate::policy::hint_for(code) {
                    Some(hint) => json!({"error": error, "reason": code, "hint": hint}),
                    None => json!({"error": error, "reason": code}),
                }
            } else {
                json!({"error": "unavailable", "reason": "ledger_unavailable"})
            },
        }
    }

    async fn search_context(&self, who: &Identity, args: &JsonObject) -> Handled {
        let a: SearchArgs = parse(args)?;
        check(chars(&a.query) <= 512 && (1..=50).contains(&a.limit))?;
        let requested = labels_arg(&a.labels, 16)?;
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let state = v.state(&self.space).ok_or(Fail::Internal)?;
        let grants = applicable(state, agent, OpKind::Read, now, &self.limiter)?;
        let wanted: Vec<Label> = requested
            .iter()
            .filter(|l| grants.iter().any(|g| g.labels.contains(l)))
            .cloned()
            .collect();
        if !a.labels.is_empty() && wanted.is_empty() {
            return Err(
                if expired_covers(state, agent, OpKind::Read, &requested, now) {
                    DenyReason::GrantExpired
                } else {
                    DenyReason::LabelNotGranted
                }
                .into(),
            );
        }
        let limit = a.limit as usize;
        let mut window = (limit * 8).max(64);
        let hits = loop {
            let found = v.search(&self.space, &wanted, &a.query, window).await?;
            let exhausted = found.len() < window || window >= 1 << 16;
            let hits: Vec<_> = found
                .into_iter()
                .filter_map(|m| {
                    let through = visible_through(m, &grants);
                    (!through.is_empty()).then_some((m, pii_allowed(&through)))
                })
                .take(limit)
                .collect();
            if hits.len() >= limit || exhausted {
                break hits;
            }
            window *= 8;
        };
        self.limiter.try_charge(&grants, now)?;
        let redactor = self.redactor(state);
        let results: Vec<Value> = hits
            .iter()
            .map(|(m, pii)| {
                let text = m.content.as_deref().unwrap_or_default();
                json!({
                    "memory_id": m.id,
                    "content": if *pii { text.to_owned() } else { redactor.redact(text) },
                    "labels": m.labels,
                    "memory_type": m.memory_type,
                    "confidence": m.confidence,
                    "provenance": {"source": m.provenance.source, "derivation": m.provenance.derivation},
                    "accepted_at": m.accepted_at,
                })
            })
            .collect();
        let ids: Vec<Id> = hits.iter().map(|(m, _)| *m.id.as_bytes()).collect();
        let body = json!({"count": results.len(), "results": results});
        let charged = grants.iter().map(|g| g.id).collect();
        self.served(
            who,
            Op::ContextSearched,
            ids,
            hash_json(&body),
            charged,
            body,
        )
    }

    async fn get_context_pack(&self, who: &Identity, args: &JsonObject) -> Handled {
        let a: PackArgs = parse(args)?;
        check(chars(&a.task) <= 1024 && (64..=32_000).contains(&a.max_tokens))?;
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let state = v.state(&self.space).ok_or(Fail::Internal)?;
        let grants = applicable(state, agent, OpKind::Read, now, &self.limiter)?;
        let key = pack_key(self.space, &grants);
        let pack = match self.packs.get(&key, state.head) {
            Some(p) => p,
            None => {
                tracing::debug!("context pack cache miss");
                let p = Arc::new(build_pack(
                    state,
                    &key.1,
                    self.builder.as_ref(),
                    &self.redactor(state),
                ));
                self.packs.put(key, state.head, Arc::clone(&p));
                p
            }
        };
        self.limiter.try_charge(&grants, now)?;
        let (text, ids) = pack.render(a.max_tokens as usize);
        let content_hash = hash_json(&json!({"task": a.task, "pack": text}));
        let body = json!({
            "pack": text,
            "memories": ids.len(),
            "tokens_estimate": crate::pack::estimate_tokens(&text),
        });
        let ids = ids.iter().map(|i| *i.as_bytes()).collect();
        let charged = grants.iter().map(|g| g.id).collect();
        self.served(who, Op::ContextPackServed, ids, content_hash, charged, body)
    }

    async fn remember(self: &Arc<Self>, who: &Identity, args: &JsonObject) -> Handled {
        let a: RememberArgs = parse(args)?;
        check(
            (1..=8192).contains(&chars(&a.content))
                && a.confidence.is_finite()
                && (0.0..=1.0).contains(&a.confidence)
                && Label::new(a.provenance.derivation.as_str()).is_ok(),
        )?;
        let labels = labels_arg(&a.labels, 16)?;
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let mut v = self.vault.write().await;
        let (charged, auto) = {
            let state = v.state(&self.space).ok_or(Fail::Internal)?;
            let grants = applicable(state, agent, OpKind::Write, now, &self.limiter)?;
            let used: Vec<&Grant> = if labels.is_empty() {
                grants
            } else {
                grants.into_iter().filter(|g| covers(g, &labels)).collect()
            };
            if used.is_empty() {
                return Err(
                    if expired_covers(state, agent, OpKind::Write, &labels, now) {
                        DenyReason::GrantExpired
                    } else {
                        DenyReason::LabelNotGranted
                    }
                    .into(),
                );
            }
            self.limiter.try_charge(&used, now)?;
            (
                used.iter().map(|g| g.id).collect::<Vec<_>>(),
                auto_accept(state),
            )
        };
        let content_hash = hash(a.content.as_bytes());
        let id = v
            .propose_memory(
                &self.space,
                NewMemory {
                    memory_type: a.memory_type.unwrap_or(MemoryType::Fact),
                    content: a.content,
                    labels,
                    provenance: Provenance {
                        source: "door".into(),
                        actor: agent.to_string(),
                        ts: now,
                        derivation: a.provenance.derivation,
                        origin_ref: None,
                        supersedes: None,
                    },
                    confidence: a.confidence,
                },
            )
            .await?;
        if auto {
            v.accept_memory(&self.space, id).await?;
        }
        drop(v);
        let body = json!({"memory_id": id, "status": if auto { "accepted" } else { "proposed" }});
        let r = self.served(
            who,
            Op::MemoryProposed,
            vec![*id.as_bytes()],
            content_hash,
            charged,
            body,
        )?;
        if auto {
            self.record(Record {
                ts: self.clock.now_millis(),
                actor: ActorId {
                    kind: ActorKind::System,
                    id: [0; 16],
                },
                op: Op::MemoryAccepted,
                object_ids: vec![*id.as_bytes()],
                content_hash,
                charged: Vec::new(),
            })?;
        }
        self.refresh_packs_in_background();
        Ok(r)
    }

    /// `forget`: a memory this agent created under a grant it still holds is forgotten
    /// directly; any other in-scope memory gets a `ForgetProposed` event for owner review
    /// (same path as `remember`).
    async fn forget(self: &Arc<Self>, who: &Identity, args: &JsonObject) -> Handled {
        let a: ForgetArgs = parse(args)?;
        let id = memory_id_arg(&a.memory_id)?;
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let mut v = self.vault.write().await;
        let (charged, direct, pending) = {
            let state = v.state(&self.space).ok_or(Fail::Internal)?;
            let grants = applicable(state, agent, OpKind::Write, now, &self.limiter)?;
            let Some(m) = state.memories.get(&id).filter(|m| !m.status.is_gone()) else {
                return Err(Fail::Refused(DenyReason::NotInScope, vec![*id.as_bytes()]));
            };
            let used: Vec<&Grant> = grants
                .into_iter()
                .filter(|g| covers(g, &m.labels))
                .collect();
            if used.is_empty() {
                return Err(Fail::Refused(DenyReason::NotInScope, vec![*id.as_bytes()]));
            }
            // Created by this agent through the door, while one of the grants it holds now
            // was already in force.
            let own = m.provenance.source == "door"
                && m.provenance.actor == agent.to_string()
                && used.iter().any(|g| g.issued_at <= m.proposed_at);
            self.limiter.try_charge(&used, now)?;
            (
                used.iter().map(|g| g.id).collect::<Vec<_>>(),
                own,
                m.forget_proposed.is_some(),
            )
        };
        let (op, status) = if direct {
            v.forget_memory(&self.space, id).await?;
            (Op::MemoryForgotten, "forgotten")
        } else {
            if !pending {
                v.propose_forget(&self.space, id, agent).await?;
            }
            (Op::ForgetProposed, "forget_proposed")
        };
        drop(v);
        let body = json!({"memory_id": id, "status": status});
        let r = self.served(
            who,
            op,
            vec![*id.as_bytes()],
            hash(id.to_string().as_bytes()),
            charged,
            body,
        )?;
        if direct {
            self.refresh_packs_in_background();
        }
        Ok(r)
    }

    async fn log_action(&self, who: &Identity, args: &JsonObject) -> Handled {
        let a: LogActionArgs = parse(args)?;
        check(
            (1..=2048).contains(&chars(&a.description))
                && a.object_ids.len() <= 64
                && a.external_ref.as_deref().map_or(0, chars) <= 512,
        )?;
        let ids = a
            .object_ids
            .iter()
            .map(|s| memory_id_arg(s))
            .collect::<Result<Vec<_>, _>>()?;
        let raw_ids: Vec<Id> = ids.iter().map(|i| *i.as_bytes()).collect();
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let state = v.state(&self.space).ok_or(Fail::Internal)?;
        let grants = applicable(state, agent, OpKind::Act, now, &self.limiter)?;
        let all_visible = ids.iter().all(|id| {
            state
                .memories
                .get(id)
                .is_some_and(|m| !visible_through(m, &grants).is_empty())
        });
        if !all_visible {
            return Err(Fail::Refused(DenyReason::NotInScope, raw_ids));
        }
        self.limiter.try_charge(&grants, now)?;
        let charged: Vec<GrantId> = grants.iter().map(|g| g.id).collect();
        drop(v);
        let content_hash =
            hash_json(&json!({"description": a.description, "external_ref": a.external_ref}));
        let seq = self.record(Record {
            ts: now,
            actor: actor(who),
            op: Op::ActionLogged,
            object_ids: raw_ids,
            content_hash,
            charged,
        })?;
        Ok(ToolResponse {
            is_error: false,
            body: json!({"logged": true, "ledger_seq": seq}),
        })
    }

    async fn request_grant(
        &self,
        who: &Identity,
        session: Option<uuid::Uuid>,
        args: &JsonObject,
    ) -> Handled {
        let a: RequestGrantArgs = parse(args)?;
        let labels = labels_arg(&a.labels, 16)?;
        check(
            !labels.is_empty()
                && (a.ops.read || a.ops.write || a.ops.act)
                && (60..=2_592_000).contains(&a.ttl)
                && a.limits.rate_per_min != Some(0)
                && a.limits.count != Some(0)
                && a.limits.budget != Some(0)
                && a.reason.as_deref().map_or(0, chars) <= 512,
        )?;
        let now = self.clock.now_millis();
        let req = GrantRequest {
            request_id: uuid::Uuid::new_v4(),
            agent_id: who.agent_id(),
            agent_name: match who {
                Identity::Known { name, .. } => Some(name.clone()),
                Identity::Unknown => None,
            },
            labels,
            ops: Ops {
                read: a.ops.read,
                write: a.ops.write,
                act: a.ops.act,
            },
            ttl_secs: a.ttl,
            limits: Limits {
                rate_per_min: a.limits.rate_per_min,
                budget: a.limits.budget,
                count: a.limits.count,
            },
            reason: a.reason,
            at: now,
            session: session.filter(|_| who.agent_id().is_some()),
        };
        let content_hash = hash_json(&json!({
            "labels": req.labels, "ops": req.ops, "ttl": req.ttl_secs, "limits": req.limits,
        }));
        let decision = match req.agent_id {
            // An unidentified caller can't hold a grant: it waits until the owner configures it.
            None => Decision::Pending,
            Some(_) => self.approver.decide(&req),
        };
        let request_id = req.request_id;
        let rid = *request_id.as_bytes();
        match (decision, req.agent_id) {
            (Decision::Approved, Some(agent_id)) => {
                let mut v = self.vault.write().await;
                let owner = v.owner();
                let gid = v
                    .issue_grant(
                        &self.space,
                        NewGrant {
                            agent_id,
                            labels: req.labels.clone(),
                            ops: req.ops,
                            ttl_secs: req.ttl_secs,
                            limits: req.limits,
                            issued_by: owner,
                        },
                    )
                    .await?;
                let expires_at = v
                    .state(&self.space)
                    .and_then(|s| s.grants.get(&gid))
                    .map(|g| g.expires_at);
                drop(v);
                let body = json!({"status": "granted", "request_id": request_id, "grant_id": gid, "expires_at": expires_at});
                let r = self.served(
                    who,
                    Op::GrantRequested,
                    vec![rid],
                    content_hash,
                    Vec::new(),
                    body,
                )?;
                self.record(Record {
                    ts: self.clock.now_millis(),
                    actor: ActorId {
                        kind: ActorKind::Member,
                        id: *owner.as_bytes(),
                    },
                    op: Op::GrantIssued,
                    object_ids: vec![*gid.as_bytes(), rid],
                    content_hash,
                    charged: Vec::new(),
                })?;
                Ok(r)
            }
            (Decision::Denied, _) => self.served(
                who,
                Op::GrantRequested,
                vec![rid],
                content_hash,
                Vec::new(),
                json!({"status": "denied", "request_id": request_id}),
            ),
            _ => {
                if req.agent_id.is_some() {
                    // Outlives this process so the owner's CLI / tray can decide it.
                    let v = self.vault.read().await;
                    match crate::requests::store_pending(&v, &self.space, &req).await {
                        Ok(true) => self.approver.pending(&req),
                        Ok(false) => return Err(DenyReason::RateLimited.into()),
                        Err(e) => {
                            tracing::error!(error = %e, "cannot persist grant request");
                            return Err(Fail::Internal);
                        }
                    }
                }
                self.pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(req);
                self.served(
                    who,
                    Op::GrantRequested,
                    vec![rid],
                    content_hash,
                    Vec::new(),
                    json!({"status": "pending", "request_id": request_id}),
                )
            }
        }
    }
}
