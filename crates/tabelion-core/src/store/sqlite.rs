//! SQLCipher backend (device). Pages are encrypted with AES-256 (SQLCipher 4 defaults) under a
//! raw 32-byte key; event and snapshot payloads are additionally sealed in envelopes.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};

use super::{Snapshot, Store, StoreError};
use crate::envelope::Encrypted;
use crate::event::{Event, EventKind};
use crate::ids::{MemoryId, SpaceId};
use crate::key::{DbKey, KID_LEN};
use crate::model::Label;
use crate::projection::IndexOp;

/// On-disk schema version of this store (`PRAGMA user_version`).
const STORE_SCHEMA: i64 = 1;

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

/// Quote each whitespace-separated term as an FTS5 string so user text is never parsed as
/// query syntax. Terms are implicitly AND-ed.
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// SQLCipher-backed store.
///
/// rusqlite is blocking, so every call runs on tokio's blocking pool (ADR-0005). Outside a
/// tokio runtime the call runs inline on the current thread.
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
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

    /// Open an in-memory database (tests, ephemeral use).
    pub fn open_in_memory(key: &DbKey) -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(be)?;
        Self::init(conn, key, false)
    }

    fn init(conn: Connection, key: &DbKey, wal: bool) -> Result<Self, StoreError> {
        // Raw key: no PBKDF; key derivation is the caller's responsibility (SPEC-02).
        let hex = key.to_hex();
        let pragma = zeroize::Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", hex.as_str()));
        conn.execute_batch(&pragma)
            .map_err(|_| StoreError::WrongKey)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|_| StoreError::WrongKey)?;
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
                    "BEGIN; {SCHEMA_V1} PRAGMA user_version = {STORE_SCHEMA}; COMMIT;"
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
        let first = events.first().ok_or(StoreError::EmptyAppend)?;
        if events
            .windows(2)
            .any(|w| w[1].seq != w[0].seq.wrapping_add(1))
        {
            return Err(StoreError::NonContiguous);
        }
        let tx = self
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(be)?;
        let head = head_conn(&tx, space)?;
        let expected = head.saturating_add(1);
        if first.seq != expected {
            return Err(StoreError::SeqConflict {
                expected,
                got: first.seq,
            });
        }
        let sid = space.to_string();
        {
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
        }
        tx.commit().map_err(be)?;
        let last = events.last().map(|e| e.seq).unwrap_or(head);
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
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_terms() {
        assert_eq!(fts_query("  "), None);
        assert_eq!(
            fts_query("tea OR NEAR(x)"),
            Some("\"tea\" \"OR\" \"NEAR(x)\"".into())
        );
        assert_eq!(fts_query("a\"b"), Some("\"a\"\"b\"".into()));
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
}
