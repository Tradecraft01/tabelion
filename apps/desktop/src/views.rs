//! What the screens show, computed from a read-only vault and `door.json`. Serializable view
//! models; the web UI only formats them.
//!
//! The record view is built from ledger entries, which hold ids, ops and times only: it never
//! carries memory text (SPEC-07 acceptance). Memory text is shown only on the Context screen,
//! when the owner opens a memory.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use tabelion_core::projection::GrantStatus;
use tabelion_core::{
    import::{adds_content, Likely, LikelyIndex},
    AgentId, Grant, GrantId, GrantScope, Label, Limits, Memory, MemoryId, MemoryStatus, Ops,
    SpaceId, SpaceState, SqliteStore, Vault,
};
use tabelion_door::{Channel, DecidedRequest, DoorConfig, NS_LEDGER};
use tabelion_ledger::{ActorKind, LedgerEntry, Op};

use crate::Error;

/// The space the app shows: `door.json`'s, else the personal space.
pub fn space(cfg: &DoorConfig, v: &Vault<SqliteStore>) -> SpaceId {
    cfg.space.unwrap_or_else(|| v.personal_space())
}

fn state<'a>(v: &'a Vault<SqliteStore>, sp: &SpaceId) -> Result<&'a SpaceState, Error> {
    v.state(sp)
        .ok_or_else(|| Error::Setup("the configured space is not in this vault".into()))
}

fn agent_names(cfg: &DoorConfig) -> BTreeMap<AgentId, String> {
    cfg.agents
        .iter()
        .map(|a| (a.agent_id, a.name.clone()))
        .collect()
}

fn agent_name(names: &BTreeMap<AgentId, String>, id: &AgentId) -> String {
    names
        .get(id)
        .cloned()
        .unwrap_or_else(|| format!("removed agent {}", &id.to_string()[..8]))
}

// ---- Requests ----

/// A decided request, for the Requests list.
#[derive(Clone, Debug, Serialize)]
pub struct DecidedView {
    /// Request.
    pub request_id: uuid::Uuid,
    /// Agent name.
    pub agent: String,
    /// Labels asked.
    pub labels: Vec<Label>,
    /// Ops asked.
    pub ops: Ops,
    /// TTL asked.
    pub ttl_secs: u64,
    /// When asked (unix ms).
    pub at: i64,
    /// Granted?
    pub approved: bool,
    /// Labels granted.
    pub granted_labels: Option<Vec<Label>>,
    /// TTL granted.
    pub granted_ttl_secs: Option<u64>,
    /// "once" for a session grant.
    pub once: bool,
    /// "Always for this app" (ADR-0024).
    pub always: bool,
    /// Nothing was left to approve after "not sensitive" (ADR-0026).
    pub resolved: bool,
    /// When decided (unix ms).
    pub decided_at: i64,
    /// Who or where: `app`, `cli`, `system`; `None` for decisions recorded before SPEC-07.1.
    pub by: Option<&'static str>,
    /// `request` (a decided request), `session_ended` (an "allow once" grant ended by
    /// Tabelion), `auto_lock` (Tabelion locked itself).
    pub kind: &'static str,
}

impl From<&DecidedRequest> for DecidedView {
    fn from(d: &DecidedRequest) -> Self {
        Self {
            request_id: d.request.request_id,
            agent: d.request.agent_name.clone().unwrap_or_default(),
            labels: d.request.labels.clone(),
            ops: d.request.ops,
            ttl_secs: d.request.ttl_secs,
            at: d.request.at,
            approved: d.approved,
            granted_labels: d
                .approved
                .then(|| d.labels.clone().unwrap_or_else(|| d.request.labels.clone())),
            granted_ttl_secs: d.ttl_secs,
            once: d.scope == GrantScope::Session,
            always: d.always,
            resolved: d.resolved,
            decided_at: d.decided_at,
            by: d.channel.map(|c| match c {
                Channel::App => "app",
                Channel::Cli => "cli",
                Channel::System => "system",
            }),
            kind: "request",
        }
    }
}

/// Decisions in the record that aren't decided requests: Tabelion's own (actor `System`:
/// "allow once" grants ended, automatic locks) and the owner's locks, unlocks and
/// revocations, by the channel marked on the entry (`app`/`cli`, ADR-0018; unmarked older
/// entries: `None`). Never memory text: the grant's agent and labels only.
fn record_decisions(
    entries: &[LedgerEntry],
    st: &SpaceState,
    names: &BTreeMap<AgentId, String>,
) -> Vec<DecidedView> {
    let row = |e: &LedgerEntry, kind: &'static str| DecidedView {
        request_id: uuid::Uuid::nil(),
        agent: String::new(),
        labels: Vec::new(),
        ops: Ops::default(),
        ttl_secs: 0,
        at: e.ts,
        approved: false,
        granted_labels: None,
        granted_ttl_secs: None,
        once: false,
        always: false,
        resolved: false,
        decided_at: e.ts,
        by: match e.actor.kind {
            ActorKind::System => Some("system"),
            _ => e.via().map(|v| v.name()),
        },
        kind,
    };
    let system = |e: &LedgerEntry| e.actor.kind == ActorKind::System;
    entries
        .iter()
        .filter(|e| matches!(e.actor.kind, ActorKind::System | ActorKind::Member))
        .filter_map(|e| match e.op {
            Op::Locked if system(e) => Some(row(e, "auto_lock")),
            Op::Locked => Some(row(e, "lock")),
            Op::Unlocked if !system(e) => Some(row(e, "unlock")),
            Op::GrantRevoked => {
                let gid = e.objects().first()?;
                let g = st
                    .grants
                    .get(&GrantId::from_uuid(uuid::Uuid::from_bytes(*gid)))?;
                Some(DecidedView {
                    agent: agent_name(names, &g.agent_id),
                    labels: g.labels.clone(),
                    ops: g.ops,
                    ttl_secs: g.ttl_secs,
                    once: g.scope == GrantScope::Session,
                    ..row(e, if system(e) { "session_ended" } else { "revoke" })
                })
            }
            _ => None,
        })
        .collect()
}

/// The most recent decisions, newest first: the owner's (app or CLI) and, from the record
/// `entries`, Tabelion's own (SPEC-07.1).
pub async fn decided(
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    entries: &[LedgerEntry],
    limit: usize,
) -> Result<Vec<DecidedView>, Error> {
    let sp = space(cfg, v);
    let d = tabelion_door::requests::decided(v, &sp).await?;
    let mut out: Vec<DecidedView> = d.iter().map(DecidedView::from).collect();
    out.extend(record_decisions(entries, state(v, &sp)?, &agent_names(cfg)));
    out.sort_by_key(|d| std::cmp::Reverse(d.decided_at));
    out.truncate(limit);
    Ok(out)
}

// ---- Record ----

/// What kind of entry, as the record counts it (SPEC-09 §13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Context served (search, pack).
    Read,
    /// Memory saved, proposed or forgotten by an agent.
    Write,
    /// `log_action`.
    Action,
    /// The owner said no: a request denied, or a call refused because they did.
    DeniedByYou,
    /// Refused automatically: no permission yet, locked, malformed, over a limit.
    Refused,
    /// The owner was asked and hasn't answered (`owner_away`).
    Unanswered,
    /// Grant requested.
    Request,
    /// The owner added a memory (remember, import proposals).
    Added,
    /// The owner accepted a memory (or Tabelion placed one in quick setup).
    Accepted,
    /// The owner rejected a proposal.
    Rejected,
    /// The owner forgot a memory.
    Forgot,
    /// The owner's other decisions: grants, locks, policies, names.
    Settings,
    /// Tabelion itself (session grants ending, genesis, keys).
    System,
}

fn kind(e: &LedgerEntry) -> Kind {
    match (e.actor.kind, e.op) {
        (_, Op::AccessDenied) => match tabelion_door::policy::refusal_of(&e.content_hash) {
            Some((_, "owner_denied")) => Kind::DeniedByYou,
            Some((_, "owner_away")) => Kind::Unanswered,
            _ => Kind::Refused,
        },
        (ActorKind::Member, Op::GrantDenied) => Kind::DeniedByYou,
        (ActorKind::Member, Op::MemoryProposed) => Kind::Added,
        (ActorKind::Member, Op::MemoryAccepted) => Kind::Accepted,
        (ActorKind::Member, Op::MemoryRejected) => Kind::Rejected,
        (ActorKind::Member, Op::MemoryForgotten) => Kind::Forgot,
        (ActorKind::Member, _) => Kind::Settings,
        (ActorKind::Agent, Op::ContextSearched | Op::ContextPackServed) => Kind::Read,
        (ActorKind::Agent, Op::ActionLogged) => Kind::Action,
        (ActorKind::Agent, Op::GrantRequested) => Kind::Request,
        (ActorKind::Agent, _) => Kind::Write,
        _ => Kind::System,
    }
}

/// Counts for a period or a row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// Context served.
    pub reads: u64,
    /// Saves, proposals and forgets by agents.
    pub writes: u64,
    /// Declared actions.
    pub actions: u64,
    /// Denied by you.
    pub denied_by_you: u64,
    /// Refused automatically (no permission yet, locked, …).
    pub refused: u64,
    /// Asked and not answered.
    pub unanswered: u64,
    /// Grant requests.
    pub requests: u64,
    /// The owner: memories added.
    pub added: u64,
    /// The owner: accepted.
    pub accepted: u64,
    /// The owner: rejected.
    pub rejected: u64,
    /// The owner: forgot.
    pub forgot: u64,
    /// The owner: settings and permissions.
    pub settings: u64,
    /// System entries.
    pub system: u64,
}

impl Counts {
    fn add(&mut self, k: Kind) {
        match k {
            Kind::Read => self.reads += 1,
            Kind::Write => self.writes += 1,
            Kind::Action => self.actions += 1,
            Kind::DeniedByYou => self.denied_by_you += 1,
            Kind::Refused => self.refused += 1,
            Kind::Unanswered => self.unanswered += 1,
            Kind::Request => self.requests += 1,
            Kind::Added => self.added += 1,
            Kind::Accepted => self.accepted += 1,
            Kind::Rejected => self.rejected += 1,
            Kind::Forgot => self.forgot += 1,
            Kind::Settings => self.settings += 1,
            Kind::System => self.system += 1,
        }
    }
}

/// One row of the record table: one actor on one (local) day.
#[derive(Clone, Debug, Serialize)]
pub struct RecordRow {
    /// `YYYY-MM-DD`, local.
    pub day: String,
    /// Stable key of the actor (for the entries drill-down).
    pub actor_key: String,
    /// Shown name: an agent's name, "You", "Tabelion", "Unidentified client".
    pub actor: String,
    /// Counts.
    pub counts: Counts,
}

/// The record screen.
#[derive(Clone, Debug, Serialize)]
pub struct RecordView {
    /// Start of the week window (unix ms).
    pub since: i64,
    /// Distinct identified agents seen this week.
    pub agents: usize,
    /// This week's counts.
    pub week: Counts,
    /// Rows, newest day first.
    pub rows: Vec<RecordRow>,
    /// Entries in the whole chain.
    pub total_entries: usize,
}

/// One entry, as shown when a row is opened: ids, op and time; never content.
#[derive(Clone, Debug, Serialize)]
pub struct EntryView {
    /// Seq.
    pub seq: u64,
    /// Unix ms.
    pub ts: i64,
    /// Op name (`context_searched`, …).
    pub op: String,
    /// What happened, in words (SPEC-09 §13); never memory text.
    pub text: String,
    /// Counted as.
    pub kind: Kind,
    /// Object ids (UUIDs).
    pub objects: Vec<String>,
    /// The writer raised `ts` to keep time non-decreasing.
    pub clock_adjusted: bool,
}

const DAY_MS: i64 = 86_400_000;

/// Days since the Unix epoch → `YYYY-MM-DD` (proleptic Gregorian; Hinnant's algorithm).
fn civil(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Local day of `ts` given the UI's UTC offset in minutes (`-getTimezoneOffset()`).
pub fn local_day(ts: i64, offset_min: i32) -> String {
    civil((ts + i64::from(offset_min) * 60_000).div_euclid(DAY_MS))
}

fn actor(e: &LedgerEntry, names: &BTreeMap<AgentId, String>) -> (String, String) {
    match e.actor.kind {
        ActorKind::Agent if e.actor.id == [0; 16] => {
            ("unidentified".into(), "Unidentified client".into())
        }
        ActorKind::Agent => {
            let id = AgentId::from_uuid(uuid::Uuid::from_bytes(e.actor.id));
            (format!("agent:{id}"), agent_name(names, &id))
        }
        ActorKind::Member => ("owner".into(), "You".into()),
        _ => ("system".into(), "Tabelion".into()),
    }
}

/// The record screen: this week's totals and per-day, per-actor rows.
pub fn record(entries: &[LedgerEntry], cfg: &DoorConfig, now: i64, offset_min: i32) -> RecordView {
    let names = agent_names(cfg);
    let since = now - 7 * DAY_MS;
    let mut week = Counts::default();
    let mut agents = BTreeSet::new();
    let mut rows: BTreeMap<(String, String), RecordRow> = BTreeMap::new();
    for e in entries
        .iter()
        .filter(|e| e.ts >= since && e.op != Op::Genesis)
    {
        let k = kind(e);
        // A call refused because the owner said no follows their denial: the week counts the
        // decision once (its row still shows the refusal).
        if !(k == Kind::DeniedByYou && e.op == Op::AccessDenied) {
            week.add(k);
        }
        if e.actor.kind == ActorKind::Agent && e.actor.id != [0; 16] {
            agents.insert(e.actor.id);
        }
        let (key, name) = actor(e, &names);
        let day = local_day(e.ts, offset_min);
        rows.entry((day.clone(), key.clone()))
            .or_insert_with(|| RecordRow {
                day,
                actor_key: key,
                actor: name,
                counts: Counts::default(),
            })
            .counts
            .add(k);
    }
    let mut rows: Vec<RecordRow> = rows.into_values().collect();
    rows.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.actor.cmp(&b.actor)));
    RecordView {
        since,
        agents: agents.len(),
        week,
        rows,
        total_entries: entries.len(),
    }
}

/// A duration in words ("10 minutes", "1 hour", "3 days").
fn duration(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s < 3_600 => ((s + 30) / 60, "minute"),
        s if s < 86_400 => ((s + 1_800) / 3_600, "hour"),
        s => ((s + 43_200) / 86_400, "day"),
    };
    let n = n.max(1);
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// What a grant lets its agent do, in words ("read contact", "read and save food, travel").
fn grant_words(g: &Grant) -> String {
    let mut verbs = Vec::new();
    if g.ops.read {
        verbs.push("read");
    }
    if g.ops.write {
        verbs.push("save");
    }
    if g.ops.act {
        verbs.push("log actions on");
    }
    let labels: Vec<&str> = g.labels.iter().map(Label::as_str).collect();
    let labels = if labels.len() == tabelion_core::vocabulary::CANONICAL.len() {
        "any label".to_owned()
    } else {
        labels.join(", ")
    };
    format!("{} {labels}", verbs.join(" and "))
}

/// One entry in words (SPEC-09 §13): ids, labels, agents and durations only, never content.
fn describe(e: &LedgerEntry, st: Option<&SpaceState>, names: &BTreeMap<AgentId, String>) -> String {
    let grant = |e: &LedgerEntry| {
        let id = e.objects().first()?;
        st?.grants
            .get(&GrantId::from_uuid(uuid::Uuid::from_bytes(*id)))
            .cloned()
    };
    let n = e.objects().len();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (e.actor.kind, e.op) {
        (ActorKind::Member, Op::GrantIssued) => match grant(e) {
            Some(g) => {
                let who = agent_name(names, &g.agent_id);
                let span = if g.scope == GrantScope::Session {
                    "once (until it disconnects)".to_owned()
                } else if g.ttl_secs >= tabelion_door::requests::ALWAYS_TTL_SECS {
                    "until you revoke it".to_owned()
                } else {
                    format!("for {}", duration(g.ttl_secs))
                };
                format!("Allowed {who} to {} {span}", grant_words(&g))
            }
            None => "Allowed an agent".into(),
        },
        (ActorKind::Member, Op::GrantDenied) => "Denied a request".into(),
        (_, Op::GrantRevoked) => match grant(e) {
            Some(g) if e.actor.kind == ActorKind::System => format!(
                "Ended {}'s “allow once” access",
                agent_name(names, &g.agent_id)
            ),
            Some(g) => format!(
                "Revoked {}'s access to {}",
                agent_name(names, &g.agent_id),
                grant_words(&g)
            ),
            None => "Revoked a grant".into(),
        },
        (_, Op::AccessDenied) => match tabelion_door::policy::refusal_of(&e.content_hash) {
            Some((_, "owner_denied")) => "Refused: you said no".into(),
            Some((_, "owner_away")) => "Asked you; no answer yet".into(),
            Some((_, "locked")) => "Refused: Tabelion was locked".into(),
            Some((
                _,
                "unknown_agent" | "no_grant" | "op_not_granted" | "label_not_granted"
                | "grant_expired" | "not_in_scope",
            )) => "Refused automatically: no permission yet".into(),
            Some((_, "rate_limited" | "count_exhausted")) => "Refused: over its limit".into(),
            Some((_, "save_refused")) => "Not saved: not a fact about you it may store".into(),
            Some((_, "daemon_restarted")) => "Interrupted: Tabelion restarted".into(),
            Some((_, r)) => format!("Refused ({})", r.replace('_', " ")),
            None => "Refused".into(),
        },
        (ActorKind::Agent, Op::ContextSearched) => {
            format!("Searched: {} shown", plural(n, "memory", "memories"))
        }
        (ActorKind::Agent, Op::ContextPackServed) => {
            format!("Read a context pack: {}", plural(n, "memory", "memories"))
        }
        (ActorKind::Agent, Op::GrantRequested) => "Asked for access".into(),
        (ActorKind::Agent, Op::ActionLogged) => "Logged an action".into(),
        (ActorKind::Agent, Op::ForgetProposed) => "Asked to forget a memory".into(),
        (ActorKind::Agent, Op::MemoryForgotten) => "Forgot a memory it saved".into(),
        (ActorKind::System, Op::MemoryAccepted) => "Kept what an agent saved".into(),
        (ActorKind::Member, Op::MemoryProposed) => "Added a memory".into(),
        (ActorKind::Member, Op::MemoryAccepted) if e.via() == Some(tabelion_ledger::Via::Quick) => {
            "Placed by Tabelion (quick setup)".into()
        }
        (ActorKind::Member, Op::MemoryAccepted) => "Accepted a memory".into(),
        (ActorKind::Member, Op::MemoryRejected) => "Rejected a proposal".into(),
        (ActorKind::Member, Op::MemoryForgotten) => "Forgot a memory".into(),
        (ActorKind::Member, Op::PolicySet) => "Changed a setting".into(),
        (ActorKind::System, Op::Locked) => "Locked automatically".into(),
        (_, Op::Locked) => "Locked Tabelion".into(),
        (_, Op::Unlocked) => "Unlocked Tabelion".into(),
        (_, Op::AttributionSet) => "Decided whose an imported source is".into(),
        (_, Op::AttributionCleared) => "Cleared the import decisions".into(),
        (_, Op::RejectionsCleared) => "Cleared rejected texts".into(),
        (_, Op::RequestSuperseded) => "A newer request replaced an older one".into(),
        _ => what(e).map_or_else(
            || {
                let o = e.op.name().replace('_', " ");
                let mut c = o.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            },
            str::to_owned,
        ),
    }
}

/// The record's words for ops whose name says too little (ADR-0023).
fn what(e: &LedgerEntry) -> Option<&'static str> {
    match (e.actor.kind, e.op) {
        (_, Op::MemoryAlreadyHeld) => Some("tried to save something you already have"),
        (_, Op::OwnerNamesSet) => Some("changed your names"),
        (_, Op::QuickSetup) => Some("chose quick setup for an import"),
        (_, Op::MemoryAccepted) if e.via() == Some(tabelion_ledger::Via::Quick) => {
            Some("placed by Tabelion (quick setup)")
        }
        (ActorKind::Agent, Op::MemoryProposed) => Some("saved a fact"),
        _ => None,
    }
}

/// Entries of one row (actor on a local day), newest first.
pub fn entries(
    entries: &[LedgerEntry],
    cfg: &DoorConfig,
    st: Option<&SpaceState>,
    actor_key: &str,
    day: &str,
    offset_min: i32,
) -> Vec<EntryView> {
    let names = agent_names(cfg);
    let mut out: Vec<EntryView> = entries
        .iter()
        .filter(|e| e.op != Op::Genesis)
        .filter(|e| local_day(e.ts, offset_min) == day && actor(e, &names).0 == actor_key)
        .map(|e| EntryView {
            seq: e.seq,
            ts: e.ts,
            op: e.op.name(),
            text: describe(e, st, &names),
            kind: kind(e),
            objects: e
                .objects()
                .iter()
                .map(|id| uuid::Uuid::from_bytes(*id).to_string())
                .collect(),
            clock_adjusted: e.clock_adjusted(),
        })
        .collect();
    out.reverse();
    out
}

// ---- Context ----

/// A memory, as the owner sees it.
#[derive(Clone, Debug, Serialize)]
pub struct MemoryView {
    /// Id.
    pub id: String,
    /// Text.
    pub content: String,
    /// Labels.
    pub labels: Vec<Label>,
    /// `fact`, `preference`, …
    pub memory_type: String,
    /// 0–1.
    pub confidence: f32,
    /// `proposed` | `accepted`.
    pub status: String,
    /// Where it came from.
    pub source: String,
    /// Who wrote it (an agent's name, "You", or the importer).
    pub actor: String,
    /// The agent that saved it through the door ("saved by <agent>", SPEC-09 §7).
    pub saved_by: Option<String>,
    /// When the source says it was said (unix ms); `None` when the source has no date (a
    /// memories file: never shown as 1970, SPEC-09 §7b.4).
    pub ts: Option<i64>,
    /// How it was derived.
    pub derivation: String,
    /// Where in the source.
    pub origin_ref: Option<String>,
    /// The memory this one replaced.
    pub supersedes: Option<String>,
    /// When accepted.
    pub accepted_at: Option<i64>,
    /// Agents whose live read grants expose it (all labels granted, ADR-0009).
    pub readable_by: Vec<String>,
    /// An agent asked to forget it.
    pub forget_requested_by: Option<String>,
    /// Close to an accepted memory (review queue only).
    pub possible_duplicate: bool,
    /// The memory it updates, repeats or conflicts with (review queue only, SPEC-09 §7b.1).
    pub other: Option<OtherView>,
}

/// The memory a proposal is close to, and how.
#[derive(Clone, Debug, Serialize)]
pub struct OtherView {
    /// Id.
    pub id: String,
    /// Its text.
    pub content: String,
    /// `update` (adds information: default replace), `duplicate` or `conflict` (default keep
    /// the old one).
    pub kind: &'static str,
}

fn status(s: MemoryStatus) -> &'static str {
    match s {
        MemoryStatus::Proposed => "proposed",
        MemoryStatus::Accepted => "accepted",
        _ => "gone",
    }
}

fn memory_view(
    m: &Memory,
    st: &SpaceState,
    names: &BTreeMap<AgentId, String>,
    now: i64,
) -> MemoryView {
    let actor = match m.provenance.source.as_str() {
        "door" => m
            .provenance
            .actor
            .parse::<AgentId>()
            .map(|a| agent_name(names, &a))
            .unwrap_or_else(|_| "an agent".into()),
        "manual" => "You".into(),
        _ => m.provenance.actor.clone(),
    };
    let mut readable_by: Vec<String> = if m.status == MemoryStatus::Accepted && !m.labels.is_empty()
    {
        st.grants
            .values()
            .filter(|g| g.status == GrantStatus::Active && g.is_live(now) && g.ops.read)
            .filter(|g| m.labels.iter().all(|l| g.labels.contains(l)))
            .map(|g| agent_name(names, &g.agent_id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    } else {
        Vec::new()
    };
    readable_by.sort();
    let saved_by = (m.provenance.source == "door").then(|| actor.clone());
    MemoryView {
        saved_by,
        id: m.id.to_string(),
        content: m.content.clone().unwrap_or_default(),
        labels: m.labels.clone(),
        memory_type: serde_json::to_value(m.memory_type)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        confidence: m.confidence,
        status: status(m.status).into(),
        source: m.provenance.source.clone(),
        actor,
        ts: (m.provenance.ts > 0).then_some(m.provenance.ts),
        derivation: m.provenance.derivation.clone(),
        origin_ref: m.provenance.origin_ref.clone(),
        supersedes: m.provenance.supersedes.map(|s| s.to_string()),
        accepted_at: m.accepted_at,
        readable_by,
        forget_requested_by: m.forget_proposed.as_ref().map(|f| agent_name(names, &f.by)),
        possible_duplicate: false,
        other: None,
    }
}

/// A label and how many accepted memories carry it.
#[derive(Clone, Debug, Serialize)]
pub struct LabelCount {
    /// Label.
    pub label: Label,
    /// Accepted memories with it.
    pub count: usize,
}

/// The context screen.
#[derive(Clone, Debug, Serialize)]
pub struct ContextView {
    /// Labels of accepted memories.
    pub labels: Vec<LabelCount>,
    /// Accepted memories (filtered by label if asked), newest first.
    pub memories: Vec<MemoryView>,
    /// Proposals waiting for review, newest first.
    pub review: Vec<MemoryView>,
}

/// The context screen, optionally filtered to one label.
pub fn context(
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    label: Option<&str>,
    now: i64,
) -> Result<ContextView, Error> {
    let st = state(v, &space(cfg, v))?;
    let names = agent_names(cfg);
    let accepted: Vec<&Memory> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Accepted)
        .collect();
    let mut counts: BTreeMap<Label, usize> = BTreeMap::new();
    for m in &accepted {
        for l in &m.labels {
            *counts.entry(l.clone()).or_default() += 1;
        }
    }
    let mut memories: Vec<MemoryView> = accepted
        .iter()
        .filter(|m| label.is_none_or(|l| m.labels.iter().any(|x| x.as_str() == l)))
        .map(|m| memory_view(m, st, &names, now))
        .collect();
    memories.sort_by_key(|m| std::cmp::Reverse(m.accepted_at));
    let mut texts = LikelyIndex::new();
    for m in &accepted {
        if let Some(t) = m.content.as_deref() {
            texts.push((m.id, t.to_owned()), t);
        }
    }
    let mut review: Vec<MemoryView> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Proposed)
        .map(|m| {
            let mut mv = memory_view(m, st, &names, now);
            mv.other =
                texts
                    .first(&mv.content)
                    .map(|(l, (id, t)): (Likely, (MemoryId, String))| OtherView {
                        id: id.to_string(),
                        kind: match l {
                            Likely::Duplicate if adds_content(&mv.content, &t) => "update",
                            Likely::Duplicate => "duplicate",
                            Likely::Conflict => "conflict",
                        },
                        content: t,
                    });
            mv.possible_duplicate = mv.other.is_some();
            mv
        })
        .collect();
    review.sort_by_key(|m| std::cmp::Reverse(m.ts));
    Ok(ContextView {
        labels: counts
            .into_iter()
            .map(|(label, count)| LabelCount { label, count })
            .collect(),
        memories,
        review,
    })
}

/// One live memory (accepted or proposed) by id; `None` if absent or gone.
pub fn memory(
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    id: &str,
    now: i64,
) -> Result<Option<MemoryView>, Error> {
    let st = state(v, &space(cfg, v))?;
    let Ok(id) = id.parse() else { return Ok(None) };
    Ok(st
        .memories
        .get(&id)
        .filter(|m| !m.status.is_gone())
        .map(|m| memory_view(m, st, &agent_names(cfg), now)))
}

/// Sensitive facts agents saved today (local day of `offset_min`), locked: accepted through the
/// door with a protected label. Shown as one quiet line; never a prompt (owner's review).
pub fn saved_locked_today(
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    now: i64,
    offset_min: i32,
) -> Result<Vec<MemoryView>, Error> {
    let st = state(v, &space(cfg, v))?;
    let names = agent_names(cfg);
    let today = local_day(now, offset_min);
    let mut out: Vec<MemoryView> = st
        .memories
        .values()
        .filter(|m| m.status == MemoryStatus::Accepted && m.provenance.source == "door")
        .filter(|m| {
            m.labels
                .iter()
                .any(|l| tabelion_core::vocabulary::is_protected(l.as_str()))
        })
        .filter(|m| local_day(m.accepted_at.unwrap_or(m.provenance.ts), offset_min) == today)
        .map(|m| memory_view(m, st, &names, now))
        .collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.accepted_at));
    Ok(out)
}

/// A memory served to an agent for the first time in the last 7 days (SPEC-09 §4).
#[derive(Clone, Debug, Serialize)]
pub struct FirstShared {
    /// The memory (accepted, still live).
    pub memory: MemoryView,
    /// When it was first served (unix ms).
    pub at: i64,
    /// To which agent.
    pub agent: String,
}

/// How long a memory stays under "Shared for the first time".
pub const FIRST_SHARED_MS: i64 = 7 * DAY_MS;

/// Memories first served to an agent within [`FIRST_SHARED_MS`] of `now`, newest first. From
/// the record: the first search or pack that named each memory.
pub fn first_shared(
    entries: &[LedgerEntry],
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    now: i64,
) -> Result<Vec<FirstShared>, Error> {
    let st = state(v, &space(cfg, v))?;
    let names = agent_names(cfg);
    let mut first: BTreeMap<[u8; 16], (i64, [u8; 16])> = BTreeMap::new();
    for e in entries.iter().filter(|e| {
        e.actor.kind == ActorKind::Agent
            && matches!(e.op, Op::ContextSearched | Op::ContextPackServed)
    }) {
        for id in e.objects() {
            first.entry(*id).or_insert((e.ts, e.actor.id));
        }
    }
    let mut out: Vec<FirstShared> = first
        .into_iter()
        .filter(|(_, (ts, _))| *ts >= now - FIRST_SHARED_MS)
        .filter_map(|(id, (ts, agent))| {
            let m = st
                .memories
                .get(&MemoryId::from_uuid(uuid::Uuid::from_bytes(id)))
                .filter(|m| m.status == MemoryStatus::Accepted)?;
            Some(FirstShared {
                memory: memory_view(m, st, &names, now),
                at: ts,
                agent: agent_name(&names, &AgentId::from_uuid(uuid::Uuid::from_bytes(agent))),
            })
        })
        .collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.at));
    Ok(out)
}

// ---- Agents ----

/// A grant on the Agents screen.
#[derive(Clone, Debug, Serialize)]
pub struct GrantView {
    /// Id.
    pub id: String,
    /// Labels.
    pub labels: Vec<Label>,
    /// Ops.
    pub ops: Ops,
    /// "Allow once".
    pub once: bool,
    /// Issued (unix ms).
    pub issued_at: i64,
    /// Expires (unix ms).
    pub expires_at: i64,
    /// Limits.
    pub limits: Limits,
    /// Calls charged so far.
    pub used: u64,
}

/// An agent on the Agents screen.
#[derive(Clone, Debug, Serialize)]
pub struct AgentView {
    /// Name.
    pub name: String,
    /// Id.
    pub agent_id: String,
    /// Registered (unix ms).
    pub created_at: Option<i64>,
    /// Live grants, soonest to expire first.
    pub grants: Vec<GrantView>,
    /// Grants that ran out (not revoked) in the last 30 days, most recent first (SPEC-07.1).
    pub expired: Vec<GrantView>,
}

/// How far back the Agents screen lists expired grants.
pub const EXPIRED_SHOWN_MS: i64 = 30 * 86_400_000;

async fn used(v: &Vault<SqliteStore>, g: &Grant) -> u64 {
    use tabelion_core::KeyStore as _;
    v.store()
        .kv_get(NS_LEDGER, &format!("usage/{}", g.id))
        .await
        .ok()
        .flatten()
        .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
        .map(u64::from_be_bytes)
        .unwrap_or(0)
}

/// The agents screen.
pub async fn agents(
    v: &Vault<SqliteStore>,
    cfg: &DoorConfig,
    now: i64,
) -> Result<Vec<AgentView>, Error> {
    let st = state(v, &space(cfg, v))?;
    let mut out = Vec::new();
    for a in &cfg.agents {
        let (mut grants, mut expired) = (Vec::new(), Vec::new());
        for g in st
            .grants
            .values()
            .filter(|g| g.agent_id == a.agent_id && g.status == GrantStatus::Active)
        {
            let live = g.is_live(now);
            if !live && g.expires_at < now - EXPIRED_SHOWN_MS {
                continue;
            }
            let view = GrantView {
                id: g.id.to_string(),
                labels: g.labels.clone(),
                ops: g.ops,
                once: g.scope == GrantScope::Session,
                issued_at: g.issued_at,
                expires_at: g.expires_at,
                limits: g.limits,
                used: used(v, g).await,
            };
            if live {
                grants.push(view);
            } else {
                expired.push(view);
            }
        }
        grants.sort_by_key(|g| g.expires_at);
        expired.sort_by_key(|g| std::cmp::Reverse(g.expires_at));
        out.push(AgentView {
            name: a.name.clone(),
            agent_id: a.agent_id.to_string(),
            created_at: a.created_at,
            grants,
            expired,
        });
    }
    Ok(out)
}

/// The redaction policy's flagged strings.
pub fn redaction(v: &Vault<SqliteStore>, cfg: &DoorConfig) -> Result<Vec<String>, Error> {
    let st = state(v, &space(cfg, v))?;
    Ok(st
        .space
        .as_ref()
        .and_then(|s| s.policies.get("redaction"))
        .and_then(|p| p.get("flagged"))
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

/// Contact details per label (ADR-0020): the labels whose emails and phone numbers agents see,
/// and the labels that can be chosen (canonical non-protected ones and those in use).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ShownIn {
    /// Chosen (default `contact`).
    pub shown: Vec<String>,
    /// Can be chosen (protected labels never).
    pub choices: Vec<String>,
}

/// The Settings view of [`ShownIn`].
pub fn shown_in(v: &Vault<SqliteStore>, cfg: &DoorConfig) -> Result<ShownIn, Error> {
    use tabelion_core::vocabulary::{is_protected, CANONICAL};
    let st = state(v, &space(cfg, v))?;
    let shown: Vec<String> = st
        .space
        .as_ref()
        .and_then(|s| s.policies.get("redaction"))
        .and_then(|p| p.get("shown_in"))
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_else(|| {
            tabelion_door::redact::DEFAULT_SHOWN_IN
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        });
    let mut choices: BTreeSet<String> = CANONICAL
        .iter()
        .filter(|l| !is_protected(l))
        .map(|l| (*l).to_owned())
        .collect();
    choices.extend(
        st.accepted_memories()
            .flat_map(|m| m.labels.iter())
            .filter(|l| !is_protected(l.as_str()))
            .map(|l| l.as_str().to_owned()),
    );
    Ok(ShownIn {
        shown: shown.into_iter().filter(|l| !is_protected(l)).collect(),
        choices: choices.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabelion_ledger::{ActorId, VIA_APP_ID, VIA_CLI_ID};

    fn entry(kind: ActorKind, op: Op, ts: i64, ids: Vec<[u8; 16]>) -> LedgerEntry {
        LedgerEntry {
            seq: 1,
            ts,
            actor: ActorId { kind, id: [0; 16] },
            op,
            object_ids: ids,
            content_hash: [0; 32],
            prev_hash: [0; 32],
            sig: [0; 64],
        }
    }

    /// Tabelion's own decisions (session grant ended, auto-lock) are `system` rows; the
    /// owner's locks, unlocks and revocations carry their channel marker (ADR-0018).
    #[test]
    fn decisions_from_the_record() {
        let agent = AgentId::new();
        let gid = GrantId::new();
        let g: Grant = serde_json::from_value(serde_json::json!({
            "id": gid, "agent_id": agent, "space_id": SpaceId::new(), "labels": ["health"],
            "ops": {"read": true, "write": false, "act": false}, "ttl_secs": 3600,
            "expires_at": 10, "limits": {}, "issued_by": tabelion_core::MemberId::new(),
            "status": "revoked", "issued_at": 0, "revoked_at": 5, "scope": "session",
        }))
        .expect("grant");
        let mut st = SpaceState::new(SpaceId::new());
        st.grants.insert(gid, g);
        let names: BTreeMap<AgentId, String> = [(agent, "claude".to_owned())].into();
        let entries = vec![
            entry(
                ActorKind::System,
                Op::GrantRevoked,
                5,
                vec![*gid.as_bytes()],
            ),
            entry(ActorKind::System, Op::Locked, 7, vec![]),
            entry(ActorKind::Member, Op::Locked, 8, vec![VIA_APP_ID]),
            entry(
                ActorKind::Member,
                Op::GrantRevoked,
                9,
                vec![*gid.as_bytes(), VIA_CLI_ID],
            ),
            entry(ActorKind::Member, Op::Unlocked, 10, vec![]),
            entry(ActorKind::Member, Op::MemoryAccepted, 11, vec![VIA_CLI_ID]),
        ];
        let d = record_decisions(&entries, &st, &names);
        assert_eq!(d.len(), 5);
        assert_eq!((d[2].kind, d[2].by), ("lock", Some("app")));
        assert_eq!(
            (d[3].kind, d[3].by, d[3].agent.as_str()),
            ("revoke", Some("cli"), "claude")
        );
        assert_eq!((d[4].kind, d[4].by), ("unlock", None), "older, unmarked");
        assert_eq!(
            (d[0].kind, d[0].by, d[0].agent.as_str(), d[0].once),
            ("session_ended", Some("system"), "claude", true)
        );
        assert_eq!(d[0].labels, vec![Label::new("health").expect("l")]);
        assert_eq!((d[1].kind, d[1].by), ("auto_lock", Some("system")));
    }

    #[test]
    fn civil_days() {
        assert_eq!(civil(0), "1970-01-01");
        assert_eq!(civil(20_759), "2026-11-02");
        assert_eq!(civil(-1), "1969-12-31");
        assert_eq!(civil(11_016), "2000-02-29");
        // 23:30 UTC on 2026-11-02 is the 3rd in UTC+1 and still the 2nd in UTC-5.
        let ts = 20_759 * DAY_MS + 23 * 3_600_000 + 30 * 60_000;
        assert_eq!(local_day(ts, 60), "2026-11-03");
        assert_eq!(local_day(ts, -300), "2026-11-02");
    }

    #[test]
    fn the_record_says_what_a_dropped_save_and_a_name_change_were() {
        let held = entry(ActorKind::Agent, Op::MemoryAlreadyHeld, 1, vec![]);
        assert_eq!(
            what(&held),
            Some("tried to save something you already have")
        );
        assert_eq!(kind(&held), Kind::Write);
        let names = entry(ActorKind::Member, Op::OwnerNamesSet, 2, vec![VIA_APP_ID]);
        assert_eq!(what(&names), Some("changed your names"));
        assert_eq!(kind(&names), Kind::Settings);
        let saved = entry(ActorKind::Agent, Op::MemoryProposed, 3, vec![[1; 16]]);
        assert_eq!(what(&saved), Some("saved a fact"));
        let placed = entry(
            ActorKind::Member,
            Op::MemoryAccepted,
            4,
            vec![[1; 16], tabelion_ledger::VIA_QUICK_ID],
        );
        assert_eq!(what(&placed), Some("placed by Tabelion (quick setup)"));
        let own = entry(ActorKind::Member, Op::MemoryProposed, 5, vec![[1; 16]]);
        assert_eq!(what(&own), None);
    }

    #[test]
    fn denied_by_you_refused_and_unanswered_are_told_apart() {
        let refusal = |reason: &str| {
            let mut e = entry(ActorKind::Agent, Op::AccessDenied, 1, vec![]);
            e.content_hash = tabelion_door::policy::refusal_hash("search_context", reason);
            e
        };
        assert_eq!(kind(&refusal("no_grant")), Kind::Refused);
        assert_eq!(kind(&refusal("locked")), Kind::Refused);
        assert_eq!(kind(&refusal("owner_away")), Kind::Unanswered);
        assert_eq!(kind(&refusal("owner_denied")), Kind::DeniedByYou);
        assert_eq!(
            kind(&entry(ActorKind::Member, Op::GrantDenied, 1, vec![])),
            Kind::DeniedByYou
        );
        assert_eq!(
            describe(&refusal("owner_away"), None, &BTreeMap::new()),
            "Asked you; no answer yet"
        );
        // One denial with its blocked call counts once in the week.
        let now = 10 * DAY_MS;
        let mut d = entry(ActorKind::Member, Op::GrantDenied, now - 1, vec![]);
        d.seq = 2;
        let mut r = refusal("owner_denied");
        r.ts = now - 1;
        let v = record(&[d, r], &DoorConfig::default(), now, 0);
        assert_eq!(v.week.denied_by_you, 1);
        for (op, k) in [
            (Op::MemoryAccepted, Kind::Accepted),
            (Op::MemoryRejected, Kind::Rejected),
            (Op::MemoryForgotten, Kind::Forgot),
            (Op::PolicySet, Kind::Settings),
        ] {
            assert_eq!(kind(&entry(ActorKind::Member, op, 1, vec![])), k);
        }
        assert_eq!(duration(600), "10 minutes");
        assert_eq!(duration(3_600), "1 hour");
        assert_eq!(duration(3 * 86_400), "3 days");
    }
}
