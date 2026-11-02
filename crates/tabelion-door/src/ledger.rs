//! The door's ledger: one hash-chained, signed chain per space (tabelion-ledger), persisted in
//! the KeyStore.
//!
//! - **Write after respond** (NEVER-BREAK §3): a handler only *enqueues* its entry (seq assigned
//!   at enqueue, so order is the call order) and returns; a writer task signs and persists.
//! - **Same transaction boundary**: each batch of entries, the chain head `{seq, hash}` and the
//!   grant usage counters are written in one atomic [`KeyStore::kv_batch`].
//! - **Truncation** (ARCHITECTURE §5): on open the stored chain must verify and reach the
//!   persisted head exactly, else [`DoorError::Truncated`] / [`DoorError::HeadMismatch`].
//! - **Monotonic time**: `ts` is clamped to the previous entry's `ts`; a clamped entry carries
//!   [`CLOCK_ADJUSTED_ID`] as its last object id (`clock_adjusted = true`).
//! - **Fail closed**: if a write fails the writer stops and the door refuses further calls.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tabelion_core::{DeviceSigningKey, GrantId, KeyStore, KvOp, SpaceId};
use tabelion_ledger::{
    decode_chain, hex, ActorId, Chain, Draft, Hash, Id, LedgerEntry, Op, PublicKey,
    CLOCK_ADJUSTED_ID,
};
use tokio::sync::{mpsc, oneshot};

use crate::clock::Clock;
use crate::DoorError;

/// KeyStore namespace of the door ledger.
pub const NS_LEDGER: &str = "ledger";

/// Key of entry `seq` of `space`'s chain (zero-padded so key order is seq order).
pub fn entry_key(space: &SpaceId, seq: u64) -> String {
    format!("entry/{space}/{seq:020}")
}

/// Key of `space`'s persisted chain head.
pub fn head_key(space: &SpaceId) -> String {
    format!("head/{space}")
}

fn usage_key(grant: &GrantId) -> String {
    format!("usage/{grant}")
}

/// Persisted chain head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerHead {
    /// Seq of the last entry.
    pub seq: u64,
    /// Hash of the last entry.
    pub hash: Hash,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadRecord {
    seq: u64,
    hash: String,
}

impl LedgerHead {
    fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(&HeadRecord {
            seq: self.seq,
            hash: hex::encode(&self.hash),
        })
        .unwrap_or_default()
    }

    fn decode(b: &[u8]) -> Result<Self, DoorError> {
        let r: HeadRecord =
            serde_json::from_slice(b).map_err(|_| DoorError::Corrupt("head record"))?;
        Ok(Self {
            seq: r.seq,
            hash: hex::decode_array(&r.hash).ok_or(DoorError::Corrupt("head record"))?,
        })
    }

    fn of(chain: &Chain) -> Self {
        Self {
            seq: chain.len().saturating_sub(1) as u64,
            hash: chain.head(),
        }
    }
}

/// What a handler records (the writer fills seq, prev_hash and sig, and clamps ts).
#[derive(Clone, Debug)]
pub struct Record {
    /// Call time (unix ms) from the door's clock.
    pub ts: i64,
    /// Who.
    pub actor: ActorId,
    /// What.
    pub op: Op,
    /// Ids involved.
    pub object_ids: Vec<Id>,
    /// SHA-256 of the content involved.
    pub content_hash: Hash,
    /// Grants charged by this call (usage persisted in the same transaction).
    pub charged: Vec<GrantId>,
}

enum Cmd {
    Record(Record),
    Flush(oneshot::Sender<Option<LedgerHead>>),
}

/// Load and fully verify `space`'s chain, requiring it to reach the persisted head.
/// Returns `None` if the space has no ledger yet.
pub async fn load_chain<S: KeyStore>(
    store: &S,
    space: &SpaceId,
    pubkeys: &[PublicKey],
) -> Result<Option<Chain>, DoorError> {
    let raw = store.kv_list(NS_LEDGER, &format!("entry/{space}/")).await?;
    let head = match store.kv_get(NS_LEDGER, &head_key(space)).await? {
        Some(b) => Some(LedgerHead::decode(&b)?),
        None => None,
    };
    if raw.is_empty() {
        return match head {
            None => Ok(None),
            Some(h) => Err(DoorError::Truncated {
                expected_seq: Some(h.seq),
                found_seq: None,
            }),
        };
    }
    let mut entries = Vec::with_capacity(raw.len());
    for (_, bytes) in raw {
        match decode_chain(&bytes) {
            Ok(mut v) if v.len() == 1 => entries.extend(v.pop()),
            _ => return Err(DoorError::Corrupt("ledger entry")),
        }
    }
    let chain = Chain::from_entries(entries, pubkeys)?;
    let found = LedgerHead::of(&chain);
    match head {
        None => Err(DoorError::Truncated {
            expected_seq: None,
            found_seq: Some(found.seq),
        }),
        Some(h) if found.seq < h.seq => Err(DoorError::Truncated {
            expected_seq: Some(h.seq),
            found_seq: Some(found.seq),
        }),
        Some(h) if h != found => Err(DoorError::HeadMismatch),
        Some(_) => Ok(Some(chain)),
    }
}

fn entry_ops(space: &SpaceId, entries: &[LedgerEntry], head: LedgerHead) -> Vec<KvOp> {
    let mut ops: Vec<KvOp> = entries
        .iter()
        .map(|e| KvOp::Put {
            ns: NS_LEDGER.into(),
            key: entry_key(space, e.seq),
            value: e.to_cbor(),
        })
        .collect();
    ops.push(KvOp::Put {
        ns: NS_LEDGER.into(),
        key: head_key(space),
        value: head.encode(),
    });
    ops
}

/// Handle to the door ledger of one space.
pub struct DoorLedger {
    tx: mpsc::UnboundedSender<Cmd>,
    next_seq: Mutex<u64>,
    failed: Arc<AtomicBool>,
    pubkey: PublicKey,
    space: SpaceId,
}

impl std::fmt::Debug for DoorLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoorLedger")
            .field("space", &self.space)
            .field("failed", &self.is_failed())
            .finish()
    }
}

impl DoorLedger {
    /// Open (verify, or create with a genesis entry) the chain of `space` and start the writer.
    /// Also returns the persisted per-grant usage counts. Must run inside a tokio runtime.
    pub async fn open<S>(
        mut store: S,
        space: SpaceId,
        signer: DeviceSigningKey,
        clock: Arc<dyn Clock>,
    ) -> Result<(Self, HashMap<GrantId, u64>), DoorError>
    where
        S: KeyStore + Send + Sync + 'static,
    {
        let pubkey = signer.public_key();
        let chain = match load_chain(&store, &space, &[pubkey]).await? {
            Some(c) => c,
            None => {
                let c = Chain::new(*space.as_bytes(), clock.now_millis(), &signer)?;
                store
                    .kv_batch(entry_ops(&space, c.entries(), LedgerHead::of(&c)))
                    .await?;
                tracing::info!(space = %space, "door ledger created");
                c
            }
        };
        let mut usage = HashMap::new();
        for (k, v) in store.kv_list(NS_LEDGER, "usage/").await? {
            let id: GrantId = k
                .strip_prefix("usage/")
                .and_then(|s| s.parse().ok())
                .ok_or(DoorError::Corrupt("usage record"))?;
            let n: [u8; 8] = v
                .as_slice()
                .try_into()
                .map_err(|_| DoorError::Corrupt("usage record"))?;
            usage.insert(id, u64::from_be_bytes(n));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let failed = Arc::new(AtomicBool::new(false));
        let next = chain.len() as u64;
        tracing::info!(space = %space, entries = next, "door ledger verified");
        tokio::spawn(writer(
            store,
            space,
            chain,
            signer,
            rx,
            Arc::clone(&failed),
            usage.clone(),
        ));
        Ok((
            Self {
                tx,
                next_seq: Mutex::new(next),
                failed,
                pubkey,
                space,
            },
            usage,
        ))
    }

    /// Enqueue an entry; returns its seq. Never waits for I/O.
    pub fn record(&self, r: Record) -> Result<u64, DoorError> {
        if self.is_failed() {
            return Err(DoorError::LedgerUnavailable);
        }
        let mut next = self.next_seq.lock().unwrap_or_else(|p| p.into_inner());
        self.tx
            .send(Cmd::Record(r))
            .map_err(|_| DoorError::LedgerUnavailable)?;
        let seq = *next;
        *next += 1;
        Ok(seq)
    }

    /// Wait until everything enqueued so far is durable; returns the head.
    pub async fn flush(&self) -> Result<LedgerHead, DoorError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Flush(tx))
            .map_err(|_| DoorError::LedgerUnavailable)?;
        rx.await.ok().flatten().ok_or(DoorError::LedgerUnavailable)
    }

    /// True once a write failed (the door then refuses calls).
    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }

    /// Key that signs this chain (the device key).
    pub fn public_key(&self) -> PublicKey {
        self.pubkey
    }

    /// Space of this chain.
    pub fn space(&self) -> SpaceId {
        self.space
    }
}

async fn writer<S: KeyStore>(
    mut store: S,
    space: SpaceId,
    mut chain: Chain,
    signer: DeviceSigningKey,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
    failed: Arc<AtomicBool>,
    mut usage: HashMap<GrantId, u64>,
) {
    while let Some(first) = rx.recv().await {
        let mut cmds = vec![first];
        while let Ok(c) = rx.try_recv() {
            cmds.push(c);
        }
        let mut drafts = Vec::new();
        let mut flushes = Vec::new();
        let mut touched = Vec::new();
        let mut last_ts = chain.entries().last().map_or(i64::MIN, |e| e.ts);
        for c in cmds {
            match c {
                Cmd::Flush(s) => flushes.push(s),
                Cmd::Record(r) => {
                    let mut object_ids = r.object_ids;
                    let ts = if r.ts < last_ts {
                        object_ids.push(CLOCK_ADJUSTED_ID);
                        last_ts
                    } else {
                        r.ts
                    };
                    last_ts = ts;
                    for g in r.charged {
                        *usage.entry(g).or_default() += 1;
                        if !touched.contains(&g) {
                            touched.push(g);
                        }
                    }
                    drafts.push(Draft {
                        ts,
                        actor: r.actor,
                        op: r.op,
                        object_ids,
                        content_hash: r.content_hash,
                    });
                }
            }
        }
        if !drafts.is_empty() && !failed.load(Ordering::SeqCst) {
            let start = chain.len();
            let count = drafts.len();
            let result = match chain.record_batch(&signer, drafts) {
                Ok(()) => {
                    let mut ops =
                        entry_ops(&space, &chain.entries()[start..], LedgerHead::of(&chain));
                    for g in &touched {
                        ops.push(KvOp::Put {
                            ns: NS_LEDGER.into(),
                            key: usage_key(g),
                            value: usage.get(g).copied().unwrap_or(0).to_be_bytes().to_vec(),
                        });
                    }
                    store.kv_batch(ops).await.map_err(DoorError::from)
                }
                Err(e) => Err(e.into()),
            };
            match result {
                Ok(()) => tracing::debug!(space = %space, count, "ledger entries durable"),
                Err(e) => {
                    failed.store(true, Ordering::SeqCst);
                    tracing::error!(space = %space, error = %e, "ledger write failed; door closed");
                }
            }
        }
        let head = (!failed.load(Ordering::SeqCst)).then(|| LedgerHead::of(&chain));
        for f in flushes {
            let _ = f.send(head);
        }
    }
}
