//! SQLCipher backend (device). Pages are encrypted with AES-256 (SQLCipher 4 defaults) under a
//! raw 32-byte key; event and snapshot payloads are additionally sealed in envelopes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};

use super::{AtomicStore, KeyStore, KvOp, Snapshot, Store, StoreError};
use crate::envelope::Encrypted;
use crate::event::{Event, EventKind};
use crate::ids::{MemoryId, SpaceId};
use crate::keys::{legacy_v0, DbKey, MasterKey, KID_LEN};
use crate::model::Label;
use crate::projection::IndexOp;

/// On-disk schema version of this store (`PRAGMA user_version`).
const STORE_SCHEMA: i64 = 2;

/// v2 (SPEC-02): erasable key records (ADR-0006).
const SCHEMA_V2: &str = r#"
CREATE TABLE key_records (
    ns TEXT NOT NULL,
    k  TEXT NOT NULL,
    v  BLOB NOT NULL,
    PRIMARY KEY (ns, k)
) WITHOUT ROWID;
"#;

const SCHEMA_V1: &str = r#"
CREATE TABLE events (
    space_id       TEXT    NOT NULL,
    seq            INTEGER NOT NULL,
    ts             INTEGER NOT NULL,
    kind           TEXT    NOT NULL,
    schema_version INTEGER NOT NULL,
    env_v          INTEGER NOT NULL,
    alg            INTEGER NOT NULL,
    kid            BLOB    NOT NULL,
    nonce          BLOB    NOT NULL,
    ct             BLOB    NOT NULL,
    PRIMARY KEY (space_id, seq)
) WITHOUT ROWID;
CREATE TRIGGER events_no_update BEFORE UPDATE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;

CREATE TABLE snapshots (
    space_id TEXT    PRIMARY KEY,
    seq      INTEGER NOT NULL,
    env_v    INTEGER NOT NULL,
    alg      INTEGER NOT NULL,
    kid      BLOB    NOT NULL,
    nonce    BLOB    NOT NULL,
    ct       BLOB    NOT NULL
);

CREATE TABLE index_state (
    space_id TEXT    PRIMARY KEY,
    seq      INTEGER NOT NULL
);
CREATE TABLE memory_index (
    id        INTEGER PRIMARY KEY,
    space_id  TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    UNIQUE (space_id, memory_id)
);
CREATE TABLE memory_labels (
    doc   INTEGER NOT NULL REFERENCES memory_index(id) ON DELETE CASCADE,
    label TEXT    NOT NULL,
    PRIMARY KEY (doc, label)
) WITHOUT ROWID;
CREATE INDEX memory_labels_by_label ON memory_labels(label, doc);
CREATE VIRTUAL TABLE memory_fts USING fts5(content, tokenize = 'unicode61 remove_diacritics 2');
INSERT INTO memory_fts(memory_fts, rank) VALUES ('secure-delete', 1);
"#;

fn be(e: rusqlite::Error) -> StoreError {
    StoreError::Backend(e.to_string())
}

fn to_i64(v: u64) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError::Backend("sequence out of range".into()))
}

fn to_u64(v: i64) -> Result<u64, StoreError> {
    u64::try_from(v).map_err(|_| StoreError::Corrupt("negative sequence"))
}

fn kid_from(v: Vec<u8>) -> Result<[u8; KID_LEN], StoreError> {
    v.try_into().map_err(|_| StoreError::Corrupt("kid length"))
}

fn env_u8(v: i64) -> Result<u8, StoreError> {
    u8::try_from(v).map_err(|_| StoreError::Corrupt("envelope header"))
}

/// Words too common to search on (EN/ES); a query made only of them keeps them.
const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "are", "was", "what", "whats", "who", "whom", "where", "when", "which",
    "how", "does", "did", "have", "has", "had", "you", "your", "our", "with", "this", "that",
    "from", "about", "can", "could", "would", "should", "tell", "please", "find", "know", "any",
    "que", "qué", "cual", "cuál", "como", "cómo", "donde", "dónde", "cuando", "cuándo", "del",
    "los", "las", "una", "unos", "unas", "por", "para", "con", "mis", "tus", "sus", "esta", "este",
    "eso", "dime", "busca",
];

/// The search terms of `text`: words split at anything that isn't a letter or digit
/// ("dentist's" → "dentist"), without words under 3 characters or too common to search on,
/// unless nothing else is left.
fn terms(text: &str) -> Vec<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let useful: Vec<String> = words
        .iter()
        .filter(|w| w.chars().count() >= 3 && !STOP_WORDS.contains(&w.as_str()))
        .cloned()
        .collect();
    if useful.is_empty() {
        words
    } else {
        useful
    }
}

/// Quote each term as an FTS5 string so user text is never parsed as query syntax. Terms are
/// OR-ed and results ranked by bm25, so a natural question ("what's my dentist's email")
/// finds the memory that has only some of its words (SPEC-07.2).
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = terms(text)
        .into_iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

/// SQLCipher-backed store.
///
/// rusqlite is blocking, so every call runs on tokio's blocking pool (ADR-0005). Outside a
/// tokio runtime the call runs inline on the current thread.
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

/// A clone is another handle to the *same* connection (calls are serialised by its mutex), so
/// a component such as the door's ledger writer can share the vault's database.
impl Clone for SqliteStore {
    fn clone(&self) -> Self {
        Self {
            conn: Arc::clone(&self.conn),
        }
    }
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SqliteStore")
    }
}

impl SqliteStore {
    /// Open (or create) an encrypted database at `path`.
    pub fn open(path: impl AsRef<Path>, key: &DbKey) -> Result<Self, StoreError> {
        let conn = Connection::open(path).map_err(be)?;
        Self::init(conn, key, true)
    }

    /// Open the vault database for `master` (key = `HKDF(master, "tabelion/v1/db")`).
    ///
    /// A database still keyed with the SPEC-01 key ([`legacy_v0::db_key`]) is re-keyed once,
    /// atomically: it is exported to a temporary file under the new key, synced, then renamed
    /// over the original. A crash at any point leaves either the old file (re-key is retried
    /// on the next open) or the new one.
    pub fn open_with_master(
        path: impl AsRef<Path>,
        master: &MasterKey,
    ) -> Result<Self, StoreError> {
        let path = path.as_ref();
        let current = master.db_key().map_err(|_| StoreError::KeyDerivation)?;
        match Self::open(path, &current) {
            Ok(s) => {
                remove_if_exists(&rekey_tmp(path))?;
                Ok(s)
            }
            Err(StoreError::WrongKey) => {
                let legacy = legacy_v0::db_key(master).map_err(|_| StoreError::KeyDerivation)?;
                rekey_file(path, &legacy, &current, None)?;
                tracing::info!("legacy database re-keyed");
                Self::open(path, &current)
            }
            Err(e) => Err(e),
        }
    }

    /// Open an in-memory database (tests, ephemeral use).
    pub fn open_in_memory(key: &DbKey) -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(be)?;
        Self::init(conn, key, false)
    }

    fn init(conn: Connection, key: &DbKey, wal: bool) -> Result<Self, StoreError> {
        apply_key(&conn, key)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")
            .map_err(be)?;
        if wal {
            conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
                .map_err(be)?;
            conn.execute_batch("PRAGMA synchronous = NORMAL;")
                .map_err(be)?;
        }
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(be)?;
        match version {
            0 => {
                conn.execute_batch(&format!(
                    "BEGIN; {SCHEMA_V1} {SCHEMA_V2} PRAGMA user_version = {STORE_SCHEMA}; COMMIT;"
                ))
                .map_err(be)?;
            }
            1 => {
                conn.execute_batch(&format!(
                    "BEGIN; {SCHEMA_V2} PRAGMA user_version = {STORE_SCHEMA}; COMMIT;"
                ))
                .map_err(be)?;
            }
            STORE_SCHEMA => {}
            other => return Err(StoreError::UnsupportedSchema(other)),
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    async fn run<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        let job = move || {
            let mut guard = conn
                .lock()
                .map_err(|_| StoreError::Backend("connection lock poisoned".into()))?;
            f(&mut guard)
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => h
                .spawn_blocking(job)
                .await
                .map_err(|_| StoreError::Backend("blocking task failed".into()))?,
            Err(_) => job(),
        }
    }
}

/// Key the connection (raw key, no PBKDF) and verify it can read the database.
fn apply_key(conn: &Connection, key: &DbKey) -> Result<(), StoreError> {
    let hex = key.to_hex();
    let pragma = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", hex.as_str()));
    conn.execute_batch(&pragma)
        .map_err(|_| StoreError::WrongKey)?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|_| StoreError::WrongKey)?;
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn rekey_tmp(path: &Path) -> PathBuf {
    sidecar(path, ".rekey")
}

fn io(e: std::io::Error) -> StoreError {
    StoreError::Backend(format!("io: {}", e.kind()))
}

fn remove_if_exists(p: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
        _ => Ok(()),
    }
}

/// Crash points for the re-key test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
enum RekeyFault {
    /// Crash while the export is half-written.
    MidExport,
    /// Crash after the export is complete and synced, before the rename.
    BeforeRename,
    /// Crash right after the rename, before the directory sync.
    AfterRename,
}

/// Re-key the database at `path` from `old` to `new` via export + atomic rename.
fn rekey_file(
    path: &Path,
    old: &DbKey,
    new: &DbKey,
    fault: Option<RekeyFault>,
) -> Result<(), StoreError> {
    let tmp = rekey_tmp(path);
    remove_if_exists(&tmp)?;
    {
        let conn = Connection::open(path).map_err(be)?;
        apply_key(&conn, old)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(be)?;
        let tmp_str = tmp
            .to_str()
            .ok_or_else(|| StoreError::Backend("non-UTF-8 path".into()))?;
        let new_key = Zeroizing::new(format!("x'{}'", new.to_hex().as_str()));
        conn.execute(
            "ATTACH DATABASE ?1 AS rekeyed KEY ?2",
            params![tmp_str, new_key.as_str()],
        )
        .map_err(be)?;
        conn.query_row("SELECT sqlcipher_export('rekeyed')", [], |_| Ok(()))
            .map_err(be)?;
        conn.execute_batch(&format!(
            "PRAGMA rekeyed.user_version = {version}; DETACH DATABASE rekeyed;"
        ))
        .map_err(be)?;
        // Fold any WAL into the old file so nothing is left beside it at rename time.
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(be)?;
    }
    if fault == Some(RekeyFault::MidExport) {
        let len = std::fs::metadata(&tmp).map_err(io)?.len();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .map_err(io)?
            .set_len(len / 2)
            .map_err(io)?;
        return Err(StoreError::Backend("injected fault".into()));
    }
    std::fs::File::open(&tmp)
        .map_err(io)?
        .sync_all()
        .map_err(io)?;
    let wal = sidecar(path, "-wal");
    if std::fs::metadata(&wal)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
    {
        return Err(StoreError::Backend(
            "legacy WAL not checkpointed; re-key aborted".into(),
        ));
    }
    remove_if_exists(&wal)?;
    remove_if_exists(&sidecar(path, "-shm"))?;
    if fault == Some(RekeyFault::BeforeRename) {
        return Err(StoreError::Backend("injected fault".into()));
    }
    std::fs::rename(&tmp, path).map_err(io)?;
    if fault == Some(RekeyFault::AfterRename) {
        return Err(StoreError::Backend("injected fault".into()));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::File::open(dir)
            .map_err(io)?
            .sync_all()
            .map_err(io)?;
    }
    Ok(())
}

fn head_conn(conn: &Connection, space: &SpaceId) -> Result<u64, StoreError> {
    let h: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE space_id = ?1",
            params![space.to_string()],
            |r| r.get(0),
        )
        .map_err(be)?;
    to_u64(h)
}

type EventRow = (i64, i64, String, i64, i64, i64, Vec<u8>, Vec<u8>, Vec<u8>);

/// The blocking implementation; [`SqliteStore`] runs these on the blocking pool.
trait Blocking {
    fn append(&mut self, space: &SpaceId, events: &[Event]) -> Result<u64, StoreError>;
    fn read_from(&self, space: &SpaceId, from_seq: u64) -> Result<Vec<Event>, StoreError>;
    fn head(&self, space: &SpaceId) -> Result<u64, StoreError>;
    fn spaces(&self) -> Result<Vec<SpaceId>, StoreError>;
    fn save_snapshot(&mut self, space: &SpaceId, s: &Snapshot) -> Result<(), StoreError>;
    fn load_snapshot(&self, space: &SpaceId) -> Result<Option<Snapshot>, StoreError>;
    fn apply_index(
        &mut self,
        space: &SpaceId,
        through_seq: u64,
        ops: &[IndexOp],
    ) -> Result<(), StoreError>;
    fn reset_index(&mut self, space: &SpaceId) -> Result<(), StoreError>;
    fn index_seq(&self, space: &SpaceId) -> Result<u64, StoreError>;
    fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> Result<Vec<MemoryId>, StoreError>;
}

impl Blocking for Connection {
    fn append(&mut self, space: &SpaceId, events: &[Event]) -> Result<u64, StoreError> {
        let tx = self
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(be)?;
        let last = append_in(&tx, space, events)?;
        tx.commit().map_err(be)?;
        tracing::debug!(space = %space, count = events.len(), head = last, "events appended");
        Ok(last)
    }

    fn read_from(&self, space: &SpaceId, from_seq: u64) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self
            .prepare_cached(
                "SELECT seq, ts, kind, schema_version, env_v, alg, kid, nonce, ct
                 FROM events WHERE space_id = ?1 AND seq >= ?2 ORDER BY seq",
            )
            .map_err(be)?;
        let rows = stmt
            .query_map(params![space.to_string(), to_i64(from_seq)?], |r| {
                Ok::<EventRow, _>((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })
            .map_err(be)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, ts, kind, sv, v, alg, kid, nonce, ct) = row.map_err(be)?;
            out.push(Event {
                seq: to_u64(seq)?,
                ts,
                kind: EventKind::parse(&kind).ok_or(StoreError::Corrupt("event kind"))?,
                schema_version: u16::try_from(sv)
                    .map_err(|_| StoreError::Corrupt("schema_version"))?,
                payload: Encrypted {
                    v: env_u8(v)?,
                    alg: env_u8(alg)?,
                    kid: kid_from(kid)?,
                    nonce,
                    ct,
                },
            });
        }
        Ok(out)
    }

    fn head(&self, space: &SpaceId) -> Result<u64, StoreError> {
        head_conn(self, space)
    }

    fn spaces(&self) -> Result<Vec<SpaceId>, StoreError> {
        let mut stmt = self
            .prepare_cached("SELECT DISTINCT space_id FROM events ORDER BY space_id")
            .map_err(be)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(be)?;
        let mut out = Vec::new();
        for r in rows {
            let s = r.map_err(be)?;
            out.push(s.parse().map_err(|_| StoreError::Corrupt("space id"))?);
        }
        Ok(out)
    }

    fn save_snapshot(&mut self, space: &SpaceId, s: &Snapshot) -> Result<(), StoreError> {
        self.execute(
            "INSERT INTO snapshots (space_id, seq, env_v, alg, kid, nonce, ct)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(space_id) DO UPDATE SET
                   seq = excluded.seq, env_v = excluded.env_v, alg = excluded.alg,
                   kid = excluded.kid, nonce = excluded.nonce, ct = excluded.ct",
            params![
                space.to_string(),
                to_i64(s.seq)?,
                s.state.v,
                s.state.alg,
                &s.state.kid[..],
                s.state.nonce,
                s.state.ct
            ],
        )
        .map_err(be)?;
        Ok(())
    }

    fn load_snapshot(&self, space: &SpaceId) -> Result<Option<Snapshot>, StoreError> {
        let row = self
            .query_row(
                "SELECT seq, env_v, alg, kid, nonce, ct FROM snapshots WHERE space_id = ?1",
                params![space.to_string()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(be)?;
        row.map(|(seq, v, alg, kid, nonce, ct)| {
            Ok(Snapshot {
                seq: to_u64(seq)?,
                state: Encrypted {
                    v: env_u8(v)?,
                    alg: env_u8(alg)?,
                    kid: kid_from(kid)?,
                    nonce,
                    ct,
                },
            })
        })
        .transpose()
    }

    fn apply_index(
        &mut self,
        space: &SpaceId,
        through_seq: u64,
        ops: &[IndexOp],
    ) -> Result<(), StoreError> {
        let sid = space.to_string();
        let tx = self
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(be)?;
        for op in ops {
            let mid = match op {
                IndexOp::Upsert { memory_id, .. } | IndexOp::Remove { memory_id } => {
                    memory_id.to_string()
                }
            };
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM memory_index WHERE space_id = ?1 AND memory_id = ?2",
                    params![sid, mid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(be)?;
            if let Some(doc) = existing {
                tx.execute("DELETE FROM memory_fts WHERE rowid = ?1", params![doc])
                    .map_err(be)?;
                tx.execute("DELETE FROM memory_index WHERE id = ?1", params![doc])
                    .map_err(be)?;
            }
            if let IndexOp::Upsert { labels, text, .. } = op {
                tx.execute(
                    "INSERT INTO memory_index (space_id, memory_id) VALUES (?1, ?2)",
                    params![sid, mid],
                )
                .map_err(be)?;
                let doc = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO memory_fts (rowid, content) VALUES (?1, ?2)",
                    params![doc, text],
                )
                .map_err(be)?;
                let mut stmt = tx
                    .prepare_cached(
                        "INSERT OR IGNORE INTO memory_labels (doc, label) VALUES (?1, ?2)",
                    )
                    .map_err(be)?;
                for l in labels {
                    stmt.execute(params![doc, l.as_str()]).map_err(be)?;
                }
            }
        }
        tx.execute(
            "INSERT INTO index_state (space_id, seq) VALUES (?1, ?2)
             ON CONFLICT(space_id) DO UPDATE SET seq = excluded.seq",
            params![sid, to_i64(through_seq)?],
        )
        .map_err(be)?;
        tx.commit().map_err(be)?;
        Ok(())
    }

    fn reset_index(&mut self, space: &SpaceId) -> Result<(), StoreError> {
        let sid = space.to_string();
        let tx = self
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(be)?;
        tx.execute(
            "DELETE FROM memory_fts WHERE rowid IN (SELECT id FROM memory_index WHERE space_id = ?1)",
            params![sid],
        )
        .map_err(be)?;
        tx.execute("DELETE FROM memory_index WHERE space_id = ?1", params![sid])
            .map_err(be)?;
        tx.execute("DELETE FROM index_state WHERE space_id = ?1", params![sid])
            .map_err(be)?;
        tx.commit().map_err(be)?;
        Ok(())
    }

    fn index_seq(&self, space: &SpaceId) -> Result<u64, StoreError> {
        let s: Option<i64> = self
            .query_row(
                "SELECT seq FROM index_state WHERE space_id = ?1",
                params![space.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(be)?;
        to_u64(s.unwrap_or(0))
    }

    fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> Result<Vec<MemoryId>, StoreError> {
        let mut labels: Vec<&str> = labels.iter().map(Label::as_str).collect();
        labels.sort_unstable();
        labels.dedup();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);

        let mut args: Vec<rusqlite::types::Value> = vec![space.to_string().into()];
        let query = fts_query(text);
        let mut sql = String::from("SELECT mi.memory_id FROM memory_index mi ");
        if query.is_some() {
            sql.push_str("JOIN memory_fts ON memory_fts.rowid = mi.id ");
        }
        sql.push_str("WHERE mi.space_id = ?1 ");
        if let Some(q) = query.clone() {
            args.push(q.into());
            sql.push_str(&format!("AND memory_fts MATCH ?{} ", args.len()));
        }
        if !labels.is_empty() {
            let start = args.len() + 1;
            let ph: Vec<String> = (start..start + labels.len())
                .map(|i| format!("?{i}"))
                .collect();
            for l in &labels {
                args.push((*l).to_string().into());
            }
            sql.push_str(&format!(
                "AND (SELECT COUNT(*) FROM memory_labels ml WHERE ml.doc = mi.id AND ml.label IN ({})) = {} ",
                ph.join(", "),
                labels.len()
            ));
        }
        sql.push_str(if query.is_some() {
            "ORDER BY bm25(memory_fts), mi.memory_id "
        } else {
            "ORDER BY mi.memory_id "
        });
        args.push(limit.into());
        sql.push_str(&format!("LIMIT ?{}", args.len()));

        let mut stmt = self.prepare(&sql).map_err(be)?;
        let rows = stmt
            .query_map(params_from_iter(args.iter()), |r| r.get::<_, String>(0))
            .map_err(be)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(
                r.map_err(be)?
                    .parse()
                    .map_err(|_| StoreError::Corrupt("memory id"))?,
            );
        }
        Ok(out)
    }
}

/// Insert `events` inside an open transaction (checks contiguity and the head). Returns the new
/// head.
fn append_in(tx: &Connection, space: &SpaceId, events: &[Event]) -> Result<u64, StoreError> {
    let first = events.first().ok_or(StoreError::EmptyAppend)?;
    if events
        .windows(2)
        .any(|w| w[1].seq != w[0].seq.wrapping_add(1))
    {
        return Err(StoreError::NonContiguous);
    }
    let head = head_conn(tx, space)?;
    let expected = head.saturating_add(1);
    if first.seq != expected {
        return Err(StoreError::SeqConflict {
            expected,
            got: first.seq,
        });
    }
    let sid = space.to_string();
    let mut stmt = tx
        .prepare_cached(
            "INSERT INTO events (space_id, seq, ts, kind, schema_version, env_v, alg, kid, nonce, ct)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .map_err(be)?;
    for e in events {
        stmt.execute(params![
            sid,
            to_i64(e.seq)?,
            e.ts,
            e.kind.as_str(),
            e.schema_version,
            e.payload.v,
            e.payload.alg,
            &e.payload.kid[..],
            e.payload.nonce,
            e.payload.ct,
        ])
        .map_err(be)?;
    }
    Ok(events.last().map_or(head, |e| e.seq))
}

/// Apply KeyStore ops inside an open transaction.
fn kv_in(tx: &Connection, ops: &[KvOp]) -> Result<(), StoreError> {
    let mut put = tx
        .prepare_cached(
            "INSERT INTO key_records (ns, k, v) VALUES (?1, ?2, ?3)
             ON CONFLICT(ns, k) DO UPDATE SET v = excluded.v",
        )
        .map_err(be)?;
    let mut del = tx
        .prepare_cached("DELETE FROM key_records WHERE ns = ?1 AND k = ?2")
        .map_err(be)?;
    for op in ops {
        match op {
            KvOp::Put { ns, key, value } => put.execute(params![ns, key, value]),
            KvOp::Delete { ns, key } => del.execute(params![ns, key]),
        }
        .map_err(be)?;
    }
    Ok(())
}

impl Store for SqliteStore {
    async fn append(&mut self, space: &SpaceId, events: &[Event]) -> Result<u64, StoreError> {
        let (space, events) = (*space, events.to_vec());
        self.run(move |c| Blocking::append(c, &space, &events))
            .await
    }
    async fn read_from(&self, space: &SpaceId, from_seq: u64) -> Result<Vec<Event>, StoreError> {
        let space = *space;
        self.run(move |c| Blocking::read_from(c, &space, from_seq))
            .await
    }
    async fn head(&self, space: &SpaceId) -> Result<u64, StoreError> {
        let space = *space;
        self.run(move |c| Blocking::head(c, &space)).await
    }
    async fn spaces(&self) -> Result<Vec<SpaceId>, StoreError> {
        self.run(|c| Blocking::spaces(c)).await
    }
    async fn save_snapshot(&mut self, space: &SpaceId, s: &Snapshot) -> Result<(), StoreError> {
        let (space, s) = (*space, s.clone());
        self.run(move |c| Blocking::save_snapshot(c, &space, &s))
            .await
    }
    async fn load_snapshot(&self, space: &SpaceId) -> Result<Option<Snapshot>, StoreError> {
        let space = *space;
        self.run(move |c| Blocking::load_snapshot(c, &space)).await
    }
    async fn apply_index(
        &mut self,
        space: &SpaceId,
        through_seq: u64,
        ops: &[IndexOp],
    ) -> Result<(), StoreError> {
        let (space, ops) = (*space, ops.to_vec());
        self.run(move |c| Blocking::apply_index(c, &space, through_seq, &ops))
            .await
    }
    async fn reset_index(&mut self, space: &SpaceId) -> Result<(), StoreError> {
        let space = *space;
        self.run(move |c| Blocking::reset_index(c, &space)).await
    }
    async fn index_seq(&self, space: &SpaceId) -> Result<u64, StoreError> {
        let space = *space;
        self.run(move |c| Blocking::index_seq(c, &space)).await
    }
    async fn search(
        &self,
        space: &SpaceId,
        labels: &[Label],
        text: &str,
        limit: usize,
    ) -> Result<Vec<MemoryId>, StoreError> {
        let (space, labels, text) = (*space, labels.to_vec(), text.to_owned());
        self.run(move |c| Blocking::search(c, &space, &labels, &text, limit))
            .await
    }
}

#[cfg(test)]
impl SqliteStore {
    /// Test helper: does any value in any table (including FTS shadow tables) contain `needle`?
    /// Reads through SQLCipher, i.e. with the database key in hand.
    pub(crate) fn any_value_contains(&self, needle: &[u8]) -> bool {
        let c = self.conn.lock().expect("lock");
        let tables: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .expect("prepare")
            .query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let hit = |b: &[u8]| b.windows(needle.len()).any(|w| w == needle);
        for t in tables {
            let mut stmt = c
                .prepare(&format!("SELECT * FROM \"{t}\""))
                .expect("select");
            let n = stmt.column_count();
            let mut rows = stmt.query([]).expect("rows");
            while let Some(row) = rows.next().expect("row") {
                for i in 0..n {
                    match row.get_ref(i).expect("col") {
                        rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b)
                            if hit(b) =>
                        {
                            return true
                        }
                        _ => {}
                    }
                }
            }
        }
        false
    }
}

impl KeyStore for SqliteStore {
    async fn kv_put(&mut self, ns: &str, key: &str, value: &[u8]) -> Result<(), StoreError> {
        let (ns, key, value) = (ns.to_owned(), key.to_owned(), value.to_vec());
        self.run(move |c| {
            c.execute(
                "INSERT INTO key_records (ns, k, v) VALUES (?1, ?2, ?3)
                 ON CONFLICT(ns, k) DO UPDATE SET v = excluded.v",
                params![ns, key, value],
            )
            .map(drop)
            .map_err(be)
        })
        .await
    }

    async fn kv_get(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let (ns, key) = (ns.to_owned(), key.to_owned());
        self.run(move |c| {
            c.query_row(
                "SELECT v FROM key_records WHERE ns = ?1 AND k = ?2",
                params![ns, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(be)
        })
        .await
    }

    async fn kv_list(&self, ns: &str, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        let (ns, prefix) = (ns.to_owned(), prefix.to_owned());
        self.run(move |c| {
            let mut stmt = c
                .prepare_cached(
                    "SELECT k, v FROM key_records
                     WHERE ns = ?1 AND substr(k, 1, length(?2)) = ?2 ORDER BY k",
                )
                .map_err(be)?;
            let rows = stmt
                .query_map(params![ns, prefix], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(be)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(be)
        })
        .await
    }

    async fn kv_delete(&mut self, ns: &str, key: &str) -> Result<bool, StoreError> {
        let (ns, key) = (ns.to_owned(), key.to_owned());
        self.run(move |c| {
            c.execute(
                "DELETE FROM key_records WHERE ns = ?1 AND k = ?2",
                params![ns, key],
            )
            .map(|n| n > 0)
            .map_err(be)
        })
        .await
    }

    async fn kv_batch(&mut self, ops: Vec<KvOp>) -> Result<(), StoreError> {
        self.run(move |c| {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(be)?;
            kv_in(&tx, &ops)?;
            tx.commit().map_err(be)
        })
        .await
    }

    async fn purge(&mut self) -> Result<(), StoreError> {
        // secure_delete is on, so freed cells are zeroed; checkpoint so no older page image
        // survives in the WAL.
        self.run(|c| {
            c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .map_err(be)
        })
        .await
    }
}

impl AtomicStore for SqliteStore {
    async fn append_with_kv(
        &mut self,
        space: &SpaceId,
        events: &[Event],
        ops: Vec<KvOp>,
    ) -> Result<u64, StoreError> {
        let (space, events) = (*space, events.to_vec());
        self.run(move |c| {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(be)?;
            let last = append_in(&tx, &space, &events)?;
            kv_in(&tx, &ops)?;
            tx.commit().map_err(be)?;
            Ok(last)
        })
        .await
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl SqliteStore {
    /// Run raw SQL on this store's connection. **Tests only** (fault injection, e.g. a trigger
    /// that aborts a write to simulate a crash inside a transaction). Enabled by the
    /// `test-hooks` feature, never in release builds.
    pub fn exec_test_sql(&self, sql: &str) -> Result<(), StoreError> {
        self.conn
            .lock()
            .map_err(|_| StoreError::Backend("connection lock poisoned".into()))?
            .execute_batch(sql)
            .map_err(be)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_terms() {
        assert_eq!(fts_query("  "), None);
        assert_eq!(
            fts_query("tea OR NEAR(x)"),
            Some("\"tea\" OR \"near\"".into()),
            "no query syntax survives"
        );
        assert_eq!(
            fts_query("what's my dentist's email?"),
            Some("\"dentist\" OR \"email\"".into())
        );
        assert_eq!(
            fts_query("¿Cuál es el email de mi dentista?"),
            Some("\"email\" OR \"dentista\"".into())
        );
        assert_eq!(
            fts_query("my"),
            Some("\"my\"".into()),
            "only short words: kept"
        );
    }

    #[test]
    fn events_table_is_append_only() {
        let s = SqliteStore::open_in_memory(&DbKey::from_bytes([1; 32])).expect("open");
        s.conn
            .lock()
            .expect("lock")
            .execute(
                "INSERT INTO events VALUES ('s', 1, 0, 'PolicySet', 1, 1, 1, x'00', x'00', x'00')",
                [],
            )
            .expect("insert");
        assert!(s
            .conn
            .lock()
            .expect("lock")
            .execute("UPDATE events SET ts = 5", [])
            .is_err());
        assert!(s
            .conn
            .lock()
            .expect("lock")
            .execute("DELETE FROM events", [])
            .is_err());
    }

    #[test]
    fn newer_store_schema_is_rejected() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("db");
        let k = DbKey::from_bytes([1; 32]);
        {
            let s = SqliteStore::open(&p, &k).expect("open");
            s.conn
                .lock()
                .expect("lock")
                .execute_batch("PRAGMA user_version = 99;")
                .expect("bump");
        }
        assert_eq!(
            SqliteStore::open(&p, &k).err(),
            Some(StoreError::UnsupportedSchema(99))
        );
    }

    #[tokio::test]
    async fn v1_store_upgrades_to_v2() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("db");
        let k = DbKey::from_bytes([1; 32]);
        {
            let s = SqliteStore::open(&p, &k).expect("open");
            s.conn
                .lock()
                .expect("lock")
                .execute_batch("DROP TABLE key_records; PRAGMA user_version = 1;")
                .expect("downgrade");
        }
        let mut s = SqliteStore::open(&p, &k).expect("upgrade");
        s.kv_put("n", "k", b"v").await.expect("put");
        assert_eq!(s.kv_get("n", "k").await.expect("get"), Some(b"v".to_vec()));
    }

    #[tokio::test]
    async fn kv_batch_is_atomic() {
        let mut s = SqliteStore::open_in_memory(&DbKey::from_bytes([1; 32])).expect("open");
        s.kv_put("a", "old", b"0").await.expect("put");
        let put = |k: &str, v: &[u8]| KvOp::Put {
            ns: "a".into(),
            key: k.into(),
            value: v.to_vec(),
        };
        s.kv_batch(vec![
            put("x", b"1"),
            put("y", b"2"),
            KvOp::Delete {
                ns: "a".into(),
                key: "old".into(),
            },
            KvOp::Delete {
                ns: "a".into(),
                key: "absent".into(),
            },
        ])
        .await
        .expect("batch");
        assert_eq!(s.kv_list("a", "").await.expect("list").len(), 2);

        // A failing op aborts the whole batch.
        s.conn
            .lock()
            .expect("lock")
            .execute_batch(
                "CREATE TEMP TRIGGER boom BEFORE INSERT ON key_records WHEN NEW.k = 'boom'
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .expect("trigger");
        assert!(s
            .kv_batch(vec![put("z", b"3"), put("x", b"9"), put("boom", b"!")])
            .await
            .is_err());
        assert_eq!(s.kv_get("a", "z").await.expect("get"), None);
        assert_eq!(s.kv_get("a", "x").await.expect("get"), Some(b"1".to_vec()));

        // Clones share the connection.
        let mut c = s.clone();
        c.kv_put("a", "via-clone", b"c").await.expect("put");
        assert!(s.kv_get("a", "via-clone").await.expect("get").is_some());
    }

    #[tokio::test]
    async fn key_records_crud_and_prefix() {
        let mut s = SqliteStore::open_in_memory(&DbKey::from_bytes([1; 32])).expect("open");
        s.kv_put("a", "x/1", b"1").await.expect("put");
        s.kv_put("a", "x/2", b"2").await.expect("put");
        s.kv_put("a", "y/1", b"3").await.expect("put");
        s.kv_put("b", "x/1", b"4").await.expect("put");
        s.kv_put("a", "x/1", b"5").await.expect("replace");
        let xs = s.kv_list("a", "x/").await.expect("list");
        assert_eq!(
            xs,
            vec![("x/1".into(), b"5".to_vec()), ("x/2".into(), b"2".to_vec())]
        );
        assert_eq!(s.kv_list("a", "").await.expect("all").len(), 3);
        assert_eq!(s.kv_list("a", "%").await.expect("no wildcard").len(), 0);
        assert!(s.kv_delete("a", "x/1").await.expect("del"));
        assert!(!s.kv_delete("a", "x/1").await.expect("del again"));
        assert_eq!(s.kv_get("a", "x/1").await.expect("get"), None);
        s.purge().await.expect("purge");
    }

    // ---- re-key from the SPEC-01 (legacy_v0) database key ----

    fn master() -> MasterKey {
        MasterKey::from_bytes([0x5a; 32])
    }

    /// A file keyed with the legacy key holding events, key records, a snapshot and index rows.
    async fn legacy_db(path: &Path) -> (SpaceId, Vec<Event>, MemoryId) {
        let legacy = legacy_v0::db_key(&master()).expect("legacy");
        let mut s = SqliteStore::open(path, &legacy).expect("open legacy");
        let space = SpaceId::new();
        let k = crate::keys::SealingKey::new([3; 32]).expect("k");
        let events: Vec<Event> = (1..=20u64)
            .map(|seq| {
                let p = crate::event::EventPayload::PolicySet(crate::event::PolicySet {
                    name: "p".into(),
                    value: serde_json::json!(seq),
                });
                Event::seal(&space, seq, seq as i64, &p, &k).expect("seal")
            })
            .collect();
        s.append(&space, &events).await.expect("append");
        s.kv_put("ns", "rec", b"wrapped").await.expect("kv");
        let mem = MemoryId::new();
        s.apply_index(
            &space,
            20,
            &[IndexOp::Upsert {
                memory_id: mem,
                labels: vec![Label::new("x").expect("l")],
                text: "rekey survivor".into(),
            }],
        )
        .await
        .expect("index");
        (space, events, mem)
    }

    async fn assert_intact(path: &Path, space: SpaceId, events: &[Event], mem: MemoryId) {
        let s = SqliteStore::open_with_master(path, &master()).expect("reopen cleanly");
        assert_eq!(
            s.read_from(&space, 1).await.expect("read"),
            events,
            "no event lost"
        );
        assert_eq!(
            s.kv_get("ns", "rec").await.expect("kv"),
            Some(b"wrapped".to_vec())
        );
        assert_eq!(s.index_seq(&space).await.expect("iseq"), 20);
        assert_eq!(
            s.search(&space, &[Label::new("x").expect("l")], "survivor", 5)
                .await
                .expect("q"),
            vec![mem]
        );
        let c = s.conn.lock().expect("lock");
        assert!(
            c.execute("DELETE FROM events", []).is_err(),
            "append-only triggers survive"
        );
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("v");
        assert_eq!(v, STORE_SCHEMA);
        drop(c);
        drop(s);
        // Now keyed with the HKDF key only.
        let legacy = legacy_v0::db_key(&master()).expect("legacy");
        assert_eq!(
            SqliteStore::open(path, &legacy).err(),
            Some(StoreError::WrongKey)
        );
        assert!(SqliteStore::open(path, &master().db_key().expect("db")).is_ok());
        assert!(!rekey_tmp(path).exists(), "temporary export cleaned up");
    }

    #[tokio::test]
    async fn legacy_database_is_rekeyed_on_first_open() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("vault.db");
        let (space, events, mem) = legacy_db(&path).await;
        assert_intact(&path, space, &events, mem).await;
        // Idempotent: a second open is a plain open.
        assert_intact(&path, space, &events, mem).await;
    }

    #[tokio::test]
    async fn interrupted_rekey_reopens_cleanly_without_data_loss() {
        for fault in [
            RekeyFault::MidExport,
            RekeyFault::BeforeRename,
            RekeyFault::AfterRename,
        ] {
            let dir = tempfile::tempdir().expect("tmp");
            let path = dir.path().join("vault.db");
            let (space, events, mem) = legacy_db(&path).await;
            let legacy = legacy_v0::db_key(&master()).expect("legacy");
            let current = master().db_key().expect("db");
            let err =
                rekey_file(&path, &legacy, &current, Some(fault)).expect_err("crash injected");
            assert_eq!(
                err,
                StoreError::Backend("injected fault".into()),
                "{fault:?}"
            );
            // Whatever state the crash left, the next open recovers it.
            assert_intact(&path, space, &events, mem).await;
        }
    }
}
