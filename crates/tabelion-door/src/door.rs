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
    /// Up to 5 matching accepted memories carrying a protected label the agent lacks: the
    /// facts behind the prompt, shown to the owner only (ADR-0024 §4).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matching: Vec<MemoryId>,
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
    /// Blocking approval (ADR-0019): how long a read refused for lack of a grant, or a
    /// `request_grant`, waits for the owner's decision. `None`: no waiting (the request stays
    /// pending and the call returns at once).
    pub approval_wait: Option<std::time::Duration>,
}

impl Default for DoorOptions {
    fn default() -> Self {
        Self {
            space: None,
            clock: Arc::new(SystemClock),
            approver: Arc::new(DeferToOwner),
            pack_builder: Arc::new(TemplatePackBuilder),
            approval_wait: None,
        }
    }
}

/// Default wait for the owner (ADR-0019): under Claude Desktop's ~60 s MCP tool-call limit.
pub const DEFAULT_APPROVAL_WAIT_SECS: u64 = 50;
/// TTL asked for when the door raises the request itself (the prompt suggests shorter).
pub const ASKED_TTL_SECS: u64 = 3600;
/// Matching memories whose labels a label-less search asks for.
const ASK_FROM_MATCHES: usize = 5;

/// What became of a request (decisions from any owner channel, supersessions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestOutcome {
    /// The owner decided.
    Decided {
        /// Request.
        request_id: uuid::Uuid,
        /// A grant was issued.
        approved: bool,
    },
    /// A newer request from the same agent replaced it.
    Superseded {
        /// The replaced request.
        old: uuid::Uuid,
        /// The new one.
        new: uuid::Uuid,
    },
}

/// How a wait for the owner ended.
enum Waited {
    Approved,
    Denied,
    Away,
}

/// What [`Door::owner_rerequest`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rerequest {
    /// The agent holds the labels already: the waiting call completes.
    Completed,
    /// Replaced by a new request for the labels it lacks.
    Replaced(uuid::Uuid),
}

/// Why a handler did not serve.
enum Fail {
    Refused(DenyReason, Vec<Id>),
    /// Labels outside the canonical vocabulary (`unknown_label`, with the vocabulary as hint).
    UnknownLabels(Vec<String>),
    /// `remember` content not stored (`save_refused`, with the cause's hint; ADR-0023).
    SaveRefused(crate::writeback::Refusal),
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
    let policy = state
        .space
        .as_ref()
        .and_then(|s| s.policies.get("redaction"));
    let strings = |key: &str| -> Option<Vec<String>> {
        policy
            .and_then(|p| p.get(key))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
    };
    let r = Redactor::new(&strings("flagged").unwrap_or_default());
    // Absent: the default (`contact`); present, even empty: the owner's choice (ADR-0020).
    match strings("shown_in") {
        Some(shown) => r.with_shown_in(&shown),
        None => r,
    }
}

/// Does a door `remember` accept Locked and Ready facts at once (ADR-0022 §3)? Yes unless the
/// owner set policy `review.auto_accept` to `false` (then every save stays proposed).
fn auto_accept(state: &SpaceState) -> bool {
    state
        .space
        .as_ref()
        .and_then(|s| s.policies.get("review"))
        .and_then(|p| p.get("auto_accept"))
        .and_then(Value::as_bool)
        != Some(false)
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
    approval_wait: Option<std::time::Duration>,
    outcomes: tokio::sync::broadcast::Sender<RequestOutcome>,
    /// The owner's stored names, loaded on first use (SPEC-09 §7).
    owner_names: Mutex<Option<Vec<String>>>,
    /// Duplicate index for write-back, rebuilt when the log moves (SPEC-09 §7).
    dups: Mutex<Option<crate::writeback::DupIndex>>,
    /// One gate per agent around "is the same request pending? else store it", so concurrent
    /// calls of one agent (Claude Desktop runs two doors; the daemon serves both) raise one
    /// request, not one each (owner's Mac, 2026-11-15).
    request_gates: Mutex<std::collections::HashMap<AgentId, Arc<tokio::sync::Mutex<()>>>>,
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
            approval_wait: opts.approval_wait,
            outcomes: tokio::sync::broadcast::channel(256).0,
            owner_names: Mutex::new(None),
            dups: Mutex::new(None),
            request_gates: Mutex::new(std::collections::HashMap::new()),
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

    /// Would a grant for `labels` hide emails and phone numbers (ADR-0020)? Not when it
    /// includes `pii` or every label shows contact details.
    pub async fn contacts_hidden(&self, labels: &[Label]) -> bool {
        if labels.iter().any(|l| l.as_str() == PII_LABEL) {
            return false;
        }
        let v = self.vault.read().await;
        let Some(state) = v.state(&self.space) else {
            return true;
        };
        !self
            .redactor(state)
            .shows_contacts(labels.iter().map(Label::as_str))
    }

    /// The request as the owner's app shows it.
    pub async fn request_msg(&self, req: &GrantRequest) -> crate::ipc::RequestMsg {
        let mut m = crate::ipc::RequestMsg::from(req);
        m.contacts_hidden = self.contacts_hidden(&req.labels).await;
        m
    }

    /// Outcomes of requests as they happen (the daemon tells apps about supersessions).
    pub fn subscribe_outcomes(&self) -> tokio::sync::broadcast::Receiver<RequestOutcome> {
        self.outcomes.subscribe()
    }

    /// Tell waiting calls what became of a request.
    pub(crate) fn notify_outcome(&self, o: RequestOutcome) {
        let _ = self.outcomes.send(o);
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
        let result = self.dispatch(who, session, tool, &args).await;
        let response = match result {
            // Blocking approval (ADR-0019): a read refused for lack of access asks the owner
            // and completes when they decide.
            Err(Fail::Refused(reason, _))
                if self.approval_wait.is_some()
                    && matches!(tool, "search_context" | "get_context_pack")
                    && matches!(
                        reason,
                        DenyReason::NoGrant
                            | DenyReason::LabelNotGranted
                            | DenyReason::GrantExpired
                            | DenyReason::OpNotGranted
                    ) =>
            {
                self.ask_owner(who, session, tool, &args, reason).await
            }
            other => self.respond(who, tool, other),
        };
        tracing::debug!(
            tool,
            error = response.is_error,
            micros = t.elapsed().as_micros() as u64,
            "door call"
        );
        response
    }

    async fn dispatch(
        self: &Arc<Self>,
        who: &Identity,
        session: Option<uuid::Uuid>,
        tool: &str,
        args: &JsonObject,
    ) -> Handled {
        match tool {
            "search_context" => self.search_context(who, args).await,
            "get_context_pack" => self.get_context_pack(who, args).await,
            "remember" => self.remember(who, args).await,
            "forget" => self.forget(who, args).await,
            "log_action" => self.log_action(who, args).await,
            "request_grant" => self.request_grant(who, session, args).await,
            _ => Err(DenyReason::UnknownTool.into()),
        }
    }

    fn respond(&self, who: &Identity, tool: &str, result: Handled) -> ToolResponse {
        match result {
            Ok(r) => r,
            Err(Fail::Refused(reason, ids)) => self.refuse(who, tool, reason.code(), ids),
            Err(Fail::UnknownLabels(unknown)) => {
                let hint = unknown_label_hint(&unknown);
                self.refuse_hinted(
                    who,
                    tool,
                    DenyReason::UnknownLabel.code(),
                    Vec::new(),
                    Some(hint),
                )
            }
            Err(Fail::SaveRefused(cause)) => self.refuse_hinted(
                who,
                tool,
                DenyReason::SaveRefused.code(),
                Vec::new(),
                Some(cause.hint().to_owned()),
            ),
            Err(Fail::Internal) => self.refuse(who, tool, "internal_error", Vec::new()),
        }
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
        let hint = crate::policy::hint_for(code).map(str::to_owned);
        self.refuse_hinted(who, tool, code, object_ids, hint)
    }

    /// [`Door::refuse`] with an explicit hint (fixed text or the canonical vocabulary).
    fn refuse_hinted(
        &self,
        who: &Identity,
        tool: &str,
        code: &str,
        object_ids: Vec<Id>,
        hint: Option<String>,
    ) -> ToolResponse {
        let recorded = self.ledger.record(Record {
            ts: self.clock.now_millis(),
            actor: actor(who),
            op: Op::AccessDenied,
            object_ids,
            content_hash: hash(format!("tabelion.v1/refused/{tool}/{code}").as_bytes()),
            charged: Vec::new(),
        });
        let error = match code {
            "invalid_arguments" | "unknown_tool" | "save_refused" => "invalid_request",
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
                match hint {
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
        check(
            chars(&a.query) <= 512
                && (1..=50).contains(&a.limit)
                && a.reason.as_deref().map_or(0, chars) <= 512,
        )?;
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
        // Labels the question names ("where do I work?" → work; ADR-0025).
        let named = named_labels(&a.query);
        let mut window = (limit * 8).max(64);
        let mut hits = loop {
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
        // Then memories carrying a named label (all requested labels too), newest first.
        if hits.len() < limit && !named.is_empty() {
            let have: std::collections::HashSet<MemoryId> =
                hits.iter().map(|(m, _)| m.id).collect();
            let mut more: Vec<&tabelion_core::Memory> = state
                .accepted_memories()
                .filter(|m| !have.contains(&m.id))
                .filter(|m| m.labels.iter().any(|l| named.contains(l)))
                .filter(|m| wanted.iter().all(|w| m.labels.contains(w)))
                .collect();
            more.sort_by_key(|m| std::cmp::Reverse(m.accepted_at));
            for m in more {
                let through = visible_through(m, &grants);
                if !through.is_empty() {
                    hits.push((m, pii_allowed(&through)));
                    if hits.len() >= limit {
                        break;
                    }
                }
            }
        }
        // ADR-0021: nothing in scope, but memories outside the agent's grants match its words
        // or carry a label it names (ADR-0025). With blocking approval, ask the owner (as a
        // refusal would) instead of answering an empty list; without anything outside, the
        // empty answer stands.
        if hits.is_empty()
            && a.labels.is_empty()
            && self.approval_wait.is_some()
            && (state
                .accepted_memories()
                .any(|m| m.labels.iter().any(|l| named.contains(l)))
                || !v
                    .search(&self.space, &[], &a.query, ASK_FROM_MATCHES)
                    .await?
                    .is_empty())
        {
            return Err(DenyReason::LabelNotGranted.into());
        }
        self.limiter.try_charge(&grants, now)?;
        let redactor = self.redactor(state);
        let results: Vec<Value> = hits
            .iter()
            .map(|(m, pii)| {
                let text = m.content.as_deref().unwrap_or_default();
                json!({
                    "memory_id": m.id,
                    "content": redactor.serve(text, m.labels.iter().map(Label::as_str), *pii),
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
        check(
            chars(&a.task) <= 1024
                && (64..=32_000).contains(&a.max_tokens)
                && a.reason.as_deref().map_or(0, chars) <= 512,
        )?;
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

    /// The owner's stored names (cached; [`Door::set_owner_names`] refreshes the cache).
    pub async fn owner_names(&self) -> Result<Vec<String>, DoorError> {
        if let Some(n) = self
            .owner_names
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return Ok(n);
        }
        let v = self.vault.read().await;
        let n = crate::owner_names::load(&v, &self.space).await?;
        drop(v);
        *self.owner_names.lock().unwrap_or_else(|p| p.into_inner()) = Some(n.clone());
        Ok(n)
    }

    /// Replace the owner's stored names (cleaned; empty deletes them). Returns them. Adds an
    /// owner entry `owner_names_set` with the channel marker (ADR-0023 §2).
    pub async fn set_owner_names(
        &self,
        names: &[String],
        channel: crate::requests::Channel,
    ) -> Result<Vec<String>, DoorError> {
        let names = crate::owner_names::clean(names)?;
        let v = self.vault.write().await;
        let owner = v.owner();
        let sealed =
            crate::owner_names::save(&v, &self.space, &names, self.clock.now_millis()).await?;
        drop(v);
        let mut ids = Vec::new();
        match channel {
            crate::requests::Channel::App => ids.push(tabelion_ledger::Via::App.marker()),
            crate::requests::Channel::Cli => ids.push(tabelion_ledger::Via::Cli.marker()),
            crate::requests::Channel::System => {}
        }
        self.ledger.record(Record {
            ts: self.clock.now_millis(),
            actor: ActorId {
                kind: ActorKind::Member,
                id: *owner.as_bytes(),
            },
            op: Op::OwnerNamesSet,
            object_ids: ids,
            content_hash: crate::owner_names::digest(sealed.as_deref()),
            charged: Vec::new(),
        })?;
        *self.owner_names.lock().unwrap_or_else(|p| p.into_inner()) = Some(names.clone());
        Ok(names)
    }

    /// `remember` (SPEC-09 §7, ADR-0022): silent write-back. The content is refused, dropped
    /// as a duplicate, or placed by the import triage: Locked and Ready facts are accepted at
    /// once (policy `review.auto_accept` absent or true), Ask facts stay proposed (owner
    /// only). Labels come from the rule pass; the agent's protected labels are added.
    async fn remember(self: &Arc<Self>, who: &Identity, args: &JsonObject) -> Handled {
        use crate::writeback::{assess, status_word, DupIndex, Outcome};
        use tabelion_core::import::triage::Group;
        let a: RememberArgs = parse(args)?;
        check(
            (1..=8192).contains(&chars(&a.content))
                && a.confidence.is_finite()
                && (0.0..=1.0).contains(&a.confidence)
                && Label::new(a.provenance.derivation.as_str()).is_ok(),
        )?;
        let agent_labels = labels_arg(&a.labels, 16)?;
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let names = self.owner_names().await.map_err(|_| Fail::Internal)?;
        let now = self.clock.now_millis();
        let content_hash = hash(a.content.as_bytes());
        let mut v = self.vault.write().await;
        let (charged, auto, outcome, dup_status) = {
            let state = v.state(&self.space).ok_or(Fail::Internal)?;
            let grants = applicable(state, agent, OpKind::Write, now, &self.limiter)?;
            let outcome = {
                let mut d = self.dups.lock().unwrap_or_else(|p| p.into_inner());
                if d.as_ref().map(DupIndex::head) != Some(state.head) {
                    *d = Some(DupIndex::build(state));
                }
                let idx = d.as_ref().ok_or(Fail::Internal)?;
                assess(
                    &a.content,
                    &agent_labels,
                    a.provenance.derivation.as_str(),
                    &names,
                    idx,
                )
            };
            let (used, dup_status): (Vec<&Grant>, Option<&'static str>) = match &outcome {
                Outcome::Refused(cause) => return Err(Fail::SaveRefused(*cause)),
                // An ordinary success, whatever the saved fact's labels: the agent learns
                // nothing about it beyond what it sent (ADR-0022 §4).
                Outcome::Duplicate(id) => {
                    let m = state.memories.get(id).ok_or(Fail::Internal)?;
                    (grants, Some(status_word(m.status)))
                }
                Outcome::Place { labels, .. } => {
                    let used: Vec<&Grant> = if labels.is_empty() {
                        grants
                    } else {
                        grants.into_iter().filter(|g| covers(g, labels)).collect()
                    };
                    if used.is_empty() {
                        return Err(
                            if expired_covers(state, agent, OpKind::Write, labels, now) {
                                DenyReason::GrantExpired
                            } else {
                                DenyReason::LabelNotGranted
                            }
                            .into(),
                        );
                    }
                    (used, None)
                }
            };
            self.limiter.try_charge(&used, now)?;
            (
                used.iter().map(|g| g.id).collect::<Vec<_>>(),
                auto_accept(state),
                outcome,
                dup_status,
            )
        };
        let Outcome::Place {
            text,
            labels,
            group,
            ..
        } = outcome
        else {
            drop(v);
            let Outcome::Duplicate(id) = outcome else {
                return Err(Fail::Internal);
            };
            // Nothing stored: "tried to save something you already have" (ADR-0023 §1).
            let body = json!({"memory_id": id, "status": dup_status.unwrap_or("proposed")});
            return self.served(
                who,
                Op::MemoryAlreadyHeld,
                vec![*id.as_bytes()],
                content_hash,
                charged,
                body,
            );
        };
        let accept = auto && group != Group::Ask && group != Group::SetAside;
        let id = v
            .propose_memory(
                &self.space,
                NewMemory {
                    memory_type: a.memory_type.unwrap_or(MemoryType::Fact),
                    content: text.clone(),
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
        if accept {
            v.accept_memory(&self.space, id).await?;
        }
        if let Some(head) = v.state(&self.space).map(|s| s.head) {
            if let Some(d) = self.dups.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                d.saved(id, &text, head);
            }
        }
        drop(v);
        let body = json!({"memory_id": id, "status": if accept { "accepted" } else { "proposed" }});
        let r = self.served(
            who,
            Op::MemoryProposed,
            vec![*id.as_bytes()],
            content_hash,
            charged,
            body,
        )?;
        if accept {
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
        // Only the canonical vocabulary can be asked for (ADR-0019): no answer depends on
        // which labels the owner uses.
        let unknown: Vec<String> = labels
            .iter()
            .filter(|l| !tabelion_core::vocabulary::is_canonical(l.as_str()))
            .map(|l| l.as_str().to_owned())
            .collect();
        if !unknown.is_empty() {
            return Err(Fail::UnknownLabels(unknown));
        }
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
            matching: Vec::new(),
        };
        let content_hash = request_hash(&req);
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
            (_, None) => {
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
            (_, Some(_)) => {
                let mut rx = self.outcomes.subscribe();
                let gate = self.request_gate(req.agent_id).await;
                let rid = match self.prepare_request(&req).await? {
                    Some(existing) => existing,
                    None => {
                        self.store_request(who, req).await?;
                        request_id
                    }
                };
                drop(gate);
                let (status, hint) = match self.wait_for(rid, &mut rx).await {
                    Some(Waited::Approved) => ("granted", None),
                    Some(Waited::Denied) => ("denied", None),
                    Some(Waited::Away) => ("pending", Some(crate::policy::OWNER_AWAY_HINT)),
                    None => ("pending", None),
                };
                let mut body = json!({"status": status, "request_id": rid});
                if status == "granted" {
                    if let Some((gid, exp)) = self.granted_by(rid).await {
                        body["grant_id"] = json!(gid);
                        body["expires_at"] = json!(exp);
                    }
                }
                if let Some(h) = hint {
                    body["hint"] = json!(h);
                }
                // The request itself is the call's ledger entry (recorded when stored).
                Ok(ToolResponse {
                    is_error: false,
                    body,
                })
            }
        }
    }

    /// The grant issued for a decided request, and when it expires.
    async fn granted_by(&self, rid: uuid::Uuid) -> Option<(GrantId, Option<i64>)> {
        let v = self.vault.read().await;
        let d = crate::requests::decided(&v, &self.space).await.ok()?;
        let gid = d.iter().find(|d| d.request.request_id == rid)?.grant_id?;
        let exp = v
            .state(&self.space)
            .and_then(|s| s.grants.get(&gid))
            .map(|g| g.expires_at);
        Some((gid, exp))
    }

    /// Hold `agent`'s request gate: from [`Self::prepare_request`] until the new request is
    /// stored, so a second identical call of the same agent (any connection) finds it pending
    /// and waits on it. `None` (no agent) needs no gate.
    async fn request_gate(
        &self,
        agent: Option<AgentId>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let gate = self
            .request_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(agent?)
            .or_default()
            .clone();
        Some(gate.lock_owned().await)
    }

    /// Before storing `req` (SPEC-07.2 §4): drop this agent's expired requests; reuse a
    /// pending one with the same labels and operations (`Some(its id)`); supersede the
    /// others (op 24, actor `System`; waiting calls follow the new request).
    async fn prepare_request(&self, req: &GrantRequest) -> Result<Option<uuid::Uuid>, Fail> {
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let mine: Vec<GrantRequest> = crate::requests::pending(&v, &self.space)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "cannot list grant requests");
                Fail::Internal
            })?
            .into_iter()
            .filter(|r| r.agent_id == req.agent_id)
            .collect();
        let (expired, live): (Vec<GrantRequest>, Vec<GrantRequest>) = mine
            .into_iter()
            .partition(|r| crate::requests::expired(r, now));
        if let Some(same) = live
            .iter()
            .find(|r| r.labels == req.labels && r.ops == req.ops)
        {
            return Ok(Some(same.request_id));
        }
        let gone: Vec<uuid::Uuid> = expired
            .iter()
            .chain(live.iter())
            .map(|r| r.request_id)
            .collect();
        crate::requests::withdraw(&v, &gone).await.map_err(|e| {
            tracing::error!(error = %e, "cannot withdraw grant requests");
            Fail::Internal
        })?;
        drop(v);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|r| !gone.contains(&r.request_id));
        for old in &live {
            self.record(Record {
                ts: self.clock.now_millis(),
                actor: ActorId {
                    kind: ActorKind::System,
                    id: [0; 16],
                },
                op: Op::RequestSuperseded,
                object_ids: vec![*old.request_id.as_bytes(), *req.request_id.as_bytes()],
                content_hash: hash(
                    format!("tabelion.v1/request-superseded/{}", old.request_id).as_bytes(),
                ),
                charged: Vec::new(),
            })?;
            self.notify_outcome(RequestOutcome::Superseded {
                old: old.request_id,
                new: req.request_id,
            });
        }
        Ok(None)
    }

    /// "Not sensitive" on a prompt left nothing protected to approve (SPEC-09 §8b.5, ADR-0026):
    /// the owner never has to press Deny after saying a fact is fine. `labels`: the labels the
    /// relabelled facts now carry. If the agent already holds them all, the request is
    /// resolved and the waiting call runs again within its grants; otherwise the request is
    /// replaced (superseded) by one for the labels it lacks.
    pub async fn owner_rerequest(
        &self,
        request_id: uuid::Uuid,
        labels: Vec<Label>,
        channel: crate::requests::Channel,
    ) -> Result<Rerequest, DoorError> {
        let labels = tabelion_core::model::normalize_labels(labels);
        if labels.is_empty() {
            return Err(DoorError::Config("at least one label".into()));
        }
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let owner = v.owner();
        let req = crate::requests::pending(&v, &self.space)
            .await?
            .into_iter()
            .find(|r| r.request_id == request_id)
            .ok_or_else(|| DoorError::Config(format!("no pending request {request_id}")))?;
        let agent = req
            .agent_id
            .ok_or_else(|| DoorError::Config("request has no agent".into()))?;
        let state = v
            .state(&self.space)
            .ok_or_else(|| DoorError::Config("space not found".into()))?;
        let held = |l: &Label| {
            state.grants.values().any(|g| {
                g.agent_id == agent && g.is_live(now) && g.ops.read && g.labels.contains(l)
            })
        };
        let need: Vec<Label> = labels.into_iter().filter(|l| !held(l)).collect();
        let mut ids = vec![*request_id.as_bytes()];
        let outcome = if need.is_empty() {
            crate::requests::resolve(&v, &self.space, req, now, channel).await?;
            drop(v);
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|r| r.request_id != request_id);
            self.notify_outcome(RequestOutcome::Decided {
                request_id,
                approved: true,
            });
            Rerequest::Completed
        } else {
            let new = GrantRequest {
                request_id: uuid::Uuid::new_v4(),
                labels: need,
                at: now,
                matching: Vec::new(),
                ..req
            };
            crate::requests::withdraw(&v, &[request_id]).await?;
            crate::requests::store_pending(&v, &self.space, &new).await?;
            drop(v);
            ids.push(*new.request_id.as_bytes());
            {
                let mut p = self.pending.lock().unwrap_or_else(|p| p.into_inner());
                p.retain(|r| r.request_id != request_id);
                p.push(new.clone());
            }
            self.approver.pending(&new);
            self.notify_outcome(RequestOutcome::Superseded {
                old: request_id,
                new: new.request_id,
            });
            Rerequest::Replaced(new.request_id)
        };
        // The owner's decision, in the record: the old request and its replacement, if any.
        match channel {
            crate::requests::Channel::App => ids.push(tabelion_ledger::Via::App.marker()),
            crate::requests::Channel::Cli => ids.push(tabelion_ledger::Via::Cli.marker()),
            crate::requests::Channel::System => {}
        }
        self.ledger.record(Record {
            ts: self.clock.now_millis(),
            actor: ActorId {
                kind: ActorKind::Member,
                id: *owner.as_bytes(),
            },
            op: Op::RequestSuperseded,
            object_ids: ids,
            content_hash: hash(format!("tabelion.v1/request-rerequested/{request_id}").as_bytes()),
            charged: Vec::new(),
        })?;
        Ok(outcome)
    }

    /// Persist an identified agent's request, record it (`GrantRequested` by the agent) and
    /// tell the owner's app.
    async fn store_request(&self, who: &Identity, req: GrantRequest) -> Result<(), Fail> {
        {
            let v = self.vault.read().await;
            match crate::requests::store_pending(&v, &self.space, &req).await {
                Ok(true) => {}
                Ok(false) => return Err(DenyReason::RateLimited.into()),
                Err(e) => {
                    tracing::error!(error = %e, "cannot persist grant request");
                    return Err(Fail::Internal);
                }
            }
        }
        self.record(Record {
            ts: self.clock.now_millis(),
            actor: actor(who),
            op: Op::GrantRequested,
            object_ids: vec![*req.request_id.as_bytes()],
            content_hash: request_hash(&req),
            charged: Vec::new(),
        })?;
        self.approver.pending(&req);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(req);
        Ok(())
    }

    /// Wait for the owner's decision on `rid` (following supersessions), up to the
    /// configured wait. `None` when the door doesn't wait.
    async fn wait_for(
        &self,
        rid: uuid::Uuid,
        rx: &mut tokio::sync::broadcast::Receiver<RequestOutcome>,
    ) -> Option<Waited> {
        let wait = self.approval_wait?;
        let deadline = tokio::time::Instant::now() + wait;
        let mut current = rid;
        // Decided before we started listening?
        if let Some(w) = self.stored_outcome(current).await {
            return Some(w);
        }
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Err(_) => return Some(Waited::Away),
                Ok(Ok(RequestOutcome::Decided {
                    request_id,
                    approved,
                })) if request_id == current => {
                    return Some(if approved {
                        Waited::Approved
                    } else {
                        Waited::Denied
                    });
                }
                Ok(Ok(RequestOutcome::Superseded { old, new })) if old == current => current = new,
                Ok(Ok(_)) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    if let Some(w) = self.stored_outcome(current).await {
                        return Some(w);
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    return Some(Waited::Away)
                }
            }
        }
    }

    /// The decision on `rid` as stored, if decided.
    async fn stored_outcome(&self, rid: uuid::Uuid) -> Option<Waited> {
        let v = self.vault.read().await;
        let d = crate::requests::decided(&v, &self.space).await.ok()?;
        d.iter().find(|d| d.request.request_id == rid).map(|d| {
            if d.approved {
                Waited::Approved
            } else {
                Waited::Denied
            }
        })
    }

    /// Blocking approval (ADR-0019): `tool` was refused with `first` for lack of access. Ask
    /// the owner for the labels it needs, wait, and complete the call: results on allow, a
    /// refusal on deny (`owner_denied`) or after the wait (`owner_away`; the request stays
    /// pending). Recorded: the refusal (naming the request), the request, then the outcome.
    async fn ask_owner(
        self: &Arc<Self>,
        who: &Identity,
        session: Option<uuid::Uuid>,
        tool: &str,
        args: &JsonObject,
        first: DenyReason,
    ) -> ToolResponse {
        let (labels, reason, matching) = match self.labels_to_ask(who, tool, args).await {
            Ok(Some(x)) => x,
            Ok(None) => return self.refuse(who, tool, first.code(), Vec::new()),
            Err(f) => return self.respond(who, tool, Err(f)),
        };
        let name = match who {
            Identity::Known { name, .. } => name.clone(),
            Identity::Unknown => return self.refuse(who, tool, first.code(), Vec::new()),
        };
        let reason = reason.unwrap_or_else(|| {
            let l: Vec<&str> = labels.iter().map(Label::as_str).collect();
            format!("{name} wants to read {}", l.join(", "))
        });
        let req = GrantRequest {
            request_id: uuid::Uuid::new_v4(),
            agent_id: who.agent_id(),
            agent_name: Some(name),
            labels,
            ops: Ops {
                read: true,
                write: false,
                act: false,
            },
            ttl_secs: ASKED_TTL_SECS,
            limits: Limits::default(),
            reason: Some(reason),
            at: self.clock.now_millis(),
            session,
            matching,
        };
        let mut rx = self.outcomes.subscribe();
        let gate = self.request_gate(req.agent_id).await;
        let (rid, new) = match self.prepare_request(&req).await {
            Ok(Some(existing)) => (existing, None),
            Ok(None) => (req.request_id, Some(req)),
            Err(f) => return self.respond(who, tool, Err(f)),
        };
        let _ = self.refuse(who, tool, first.code(), vec![*rid.as_bytes()]);
        if let Some(req) = new {
            if let Err(f) = self.store_request(who, req).await {
                return self.respond(who, tool, Err(f));
            }
        }
        drop(gate);
        match self.wait_for(rid, &mut rx).await {
            Some(Waited::Approved) => {
                let r = self.dispatch(who, session, tool, args).await;
                self.respond(who, tool, r)
            }
            Some(Waited::Denied) => self.refuse(
                who,
                tool,
                DenyReason::OwnerDenied.code(),
                vec![*rid.as_bytes()],
            ),
            // ADR-0025: the owner hasn't answered. Recorded as the refusal it is, answered as a
            // pending result (not an error) that serves nothing.
            _ => {
                let r = self.refuse(
                    who,
                    tool,
                    DenyReason::OwnerAway.code(),
                    vec![*rid.as_bytes()],
                );
                if r.body["reason"] != DenyReason::OwnerAway.code() {
                    return r;
                }
                let mut body = json!({
                    "status": "pending",
                    "reason": DenyReason::OwnerAway.code(),
                    "request_id": rid,
                    "hint": crate::policy::OWNER_AWAY_HINT,
                });
                match tool {
                    "search_context" => {
                        body["results"] = json!([]);
                        body["count"] = json!(0);
                    }
                    "get_context_pack" => body["memories"] = json!(0),
                    _ => {}
                }
                ToolResponse {
                    is_error: false,
                    body,
                }
            }
        }
    }

    /// What to ask the owner for when `tool` was refused: the search's labels (canonical
    /// ones, or ones the agent already holds), else the labels of the memories matching its
    /// query; for a pack, the non-protected labels in use. `None`: nothing to ask for. With
    /// them, up to 5 matching memories carrying a protected label the agent lacks (the facts
    /// behind the prompt, owner only; ADR-0024 §4).
    #[allow(clippy::type_complexity)]
    async fn labels_to_ask(
        &self,
        who: &Identity,
        tool: &str,
        args: &JsonObject,
    ) -> Result<Option<(Vec<Label>, Option<String>, Vec<MemoryId>)>, Fail> {
        let agent = who.agent_id().ok_or(DenyReason::UnknownAgent)?;
        let now = self.clock.now_millis();
        let v = self.vault.read().await;
        let state = v.state(&self.space).ok_or(Fail::Internal)?;
        let mut labels: Vec<Label> = Vec::new();
        let mut matching: Vec<MemoryId> = Vec::new();
        let reason;
        if tool == "search_context" {
            let a: SearchArgs = parse(args)?;
            reason = a.reason;
            if !a.query.trim().is_empty() {
                let held = |l: &Label| {
                    state
                        .grants
                        .values()
                        .any(|g| g.agent_id == agent && g.is_live(now) && g.labels.contains(l))
                };
                let scope = labels_arg(&a.labels, 16).unwrap_or_default();
                for m in v
                    .search(&self.space, &scope, &a.query, ASK_FROM_MATCHES)
                    .await?
                {
                    let behind = m
                        .labels
                        .iter()
                        .any(|l| tabelion_core::vocabulary::is_protected(l.as_str()) && !held(l));
                    if behind && matching.len() < MAX_MATCHING {
                        matching.push(m.id);
                    }
                }
            }
            let requested = labels_arg(&a.labels, 16)?;
            if !requested.is_empty() {
                let held = |l: &Label| {
                    state
                        .grants
                        .values()
                        .any(|g| g.agent_id == agent && g.is_live(now) && g.labels.contains(l))
                };
                let unknown: Vec<String> = requested
                    .iter()
                    .filter(|l| !tabelion_core::vocabulary::is_canonical(l.as_str()) && !held(l))
                    .map(|l| l.as_str().to_owned())
                    .collect();
                if !unknown.is_empty() {
                    return Err(Fail::UnknownLabels(unknown));
                }
                labels = requested;
            } else if !a.query.trim().is_empty() {
                // Shown to the owner only; the agent learns nothing until they decide.
                for m in v
                    .search(&self.space, &[], &a.query, ASK_FROM_MATCHES)
                    .await?
                {
                    labels.extend(m.labels.iter().cloned());
                }
                // The labels its question names that the owner uses (ADR-0025).
                let named = named_labels(&a.query);
                let mut by_label: Vec<&tabelion_core::Memory> = state
                    .accepted_memories()
                    .filter(|m| m.labels.iter().any(|l| named.contains(l)))
                    .collect();
                by_label.sort_by_key(|m| std::cmp::Reverse(m.accepted_at));
                for l in &named {
                    if by_label.iter().any(|m| m.labels.contains(l)) {
                        labels.push(l.clone());
                    }
                }
                let held = |l: &Label| {
                    state
                        .grants
                        .values()
                        .any(|g| g.agent_id == agent && g.is_live(now) && g.labels.contains(l))
                };
                for m in by_label {
                    let behind = m.labels.iter().any(|l| {
                        named.contains(l)
                            && tabelion_core::vocabulary::is_protected(l.as_str())
                            && !held(l)
                    });
                    if behind && matching.len() < MAX_MATCHING && !matching.contains(&m.id) {
                        matching.push(m.id);
                    }
                }
            }
        } else {
            let a: PackArgs = parse(args)?;
            reason = a.reason;
            for m in state.accepted_memories() {
                labels.extend(
                    m.labels
                        .iter()
                        .filter(|l| !tabelion_core::vocabulary::is_protected(l.as_str()))
                        .cloned(),
                );
            }
        }
        labels.sort();
        labels.dedup();
        labels.truncate(16);
        Ok((!labels.is_empty()).then_some((labels, reason, matching)))
    }
}

/// The labels a query names (ADR-0025).
fn named_labels(query: &str) -> Vec<Label> {
    tabelion_core::vocabulary::labels_named(query)
        .into_iter()
        .filter_map(|l| Label::new(l).ok())
        .collect()
}

/// Most facts listed behind a prompt (SPEC-09 §5).
const MAX_MATCHING: usize = 5;

/// A request's terms, hashed into the ledger (never the reason text).
fn request_hash(req: &GrantRequest) -> Hash {
    hash_json(&json!({
        "labels": req.labels, "ops": req.ops, "ttl": req.ttl_secs, "limits": req.limits,
    }))
}

/// The hint of an `unknown_label` refusal: the labels refused (the agent's own), the
/// canonical vocabulary, and a guess. Never which labels the owner uses.
fn unknown_label_hint(unknown: &[String]) -> String {
    let guesses: Vec<String> = unknown
        .iter()
        .filter_map(|u| tabelion_core::vocabulary::suggest(u).map(|s| format!("{u} → {s}")))
        .collect();
    format!(
        "Unknown label(s): {}. Use labels from this vocabulary: {}.{}",
        unknown.join(", "),
        tabelion_core::vocabulary::CANONICAL.join(", "),
        if guesses.is_empty() {
            String::new()
        } else {
            format!(" Did you mean: {}?", guesses.join(", "))
        }
    )
}
