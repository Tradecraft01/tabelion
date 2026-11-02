mod common;

use common::*;
use proptest::prelude::*;
use tabelion_core::*;

#[tokio::test]
async fn init_creates_personal_space_with_one_owner() {
    let s = setup();
    let key = s.master_key.clone();
    let v = Vault::init(mem_store(&key), &s).await.expect("init");
    let st = v.state(&v.personal_space()).expect("state");
    let space = st.space.as_ref().expect("space");
    assert_eq!(space.kind, SpaceKind::Personal);
    assert_eq!(space.licence, Licence::Private);
    assert_eq!(space.members, vec![v.owner()]);
    assert_eq!(st.members[&v.owner()].role, Role::Owner);
    assert_eq!(st.head, 2);
}

#[tokio::test]
async fn init_twice_is_refused_and_open_requires_init() {
    let s = setup();
    let key = s.master_key.clone();
    let store = Vault::init(mem_store(&key), &s)
        .await
        .expect("init")
        .into_store();
    assert!(matches!(
        Vault::init(store, &s).await,
        Err(CoreError::AlreadyInitialised)
    ));
    assert!(matches!(
        Vault::open(mem_store(&key), &key).await,
        Err(CoreError::NotInitialised)
    ));
}

#[tokio::test]
async fn personal_space_refuses_second_member() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    assert!(matches!(
        v.add_member(&sp, Role::Member, None).await,
        Err(CoreError::Projection(_))
    ));
    assert!(matches!(
        v.revoke_member(&sp, v.owner()).await,
        Err(CoreError::Projection(_))
    ));
    assert!(matches!(
        v.add_member(&SpaceId::new(), Role::Member, None).await,
        Err(CoreError::UnknownSpace)
    ));
}

#[tokio::test]
async fn memory_lifecycle_search_and_forget() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    let id = v
        .propose_memory(
            &sp,
            new_memory("Allergic to penicillin", &["health", "health", "medical"]),
        )
        .await
        .expect("propose");
    assert_eq!(
        v.state(&sp).expect("s").memories[&id].labels,
        vec![l("health"), l("medical")]
    );
    assert!(
        v.search(&sp, &[], "penicillin", 10)
            .await
            .expect("q")
            .is_empty(),
        "proposed is not searchable"
    );
    v.accept_memory(&sp, id).await.expect("accept");
    let hits = v
        .search(&sp, &[l("health")], "penicillin", 10)
        .await
        .expect("q");
    assert_eq!(hits.iter().map(|m| m.id).collect::<Vec<_>>(), vec![id]);
    v.forget_memory(&sp, id).await.expect("forget");
    assert!(v
        .search(&sp, &[], "penicillin", 10)
        .await
        .expect("q")
        .is_empty());
    let m = &v.state(&sp).expect("s").memories[&id];
    assert_eq!(m.status, MemoryStatus::Forgotten);
    assert!(m.content.is_none());
    // The tombstone is an event; the log only grows.
    assert_eq!(v.store().head(&sp).await.expect("head"), 5);
}

#[tokio::test]
async fn invalid_commands_append_nothing() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    assert!(v.accept_memory(&sp, MemoryId::new()).await.is_err());
    assert!(v
        .propose_memory(
            &sp,
            NewMemory {
                confidence: 2.0,
                ..new_memory("x", &[])
            }
        )
        .await
        .is_err());
    assert!(v
        .set_policy(&sp, "Bad Name", serde_json::json!(1))
        .await
        .is_err());
    let bad_grant = NewGrant {
        agent_id: AgentId::new(),
        labels: vec![],
        ops: Ops {
            read: true,
            ..Ops::default()
        },
        ttl_secs: 60,
        limits: Limits::default(),
        issued_by: v.owner(),
    };
    assert!(v.issue_grant(&sp, bad_grant).await.is_err());
    assert_eq!(v.store().head(&sp).await.expect("head"), 2);
}

#[tokio::test]
async fn grants_and_policies() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    let g = v
        .issue_grant(
            &sp,
            NewGrant {
                agent_id: AgentId::new(),
                labels: vec![l("work"), l("calendar")],
                ops: Ops {
                    read: true,
                    write: false,
                    act: false,
                },
                ttl_secs: 3600,
                limits: Limits {
                    rate_per_min: Some(30),
                    budget: None,
                    count: Some(100),
                },
                issued_by: v.owner(),
            },
        )
        .await
        .expect("grant");
    let gr = &v.state(&sp).expect("s").grants[&g];
    assert_eq!(gr.labels, vec![l("calendar"), l("work")]);
    assert!(gr.is_live(gr.issued_at + 1));
    v.revoke_grant(&sp, g).await.expect("revoke");
    assert!(!v.state(&sp).expect("s").grants[&g].is_live(0));
    v.set_policy(&sp, "review", serde_json::json!({"auto_accept": false}))
        .await
        .expect("policy");
    assert!(v
        .state(&sp)
        .expect("s")
        .space
        .as_ref()
        .expect("space")
        .policies
        .contains_key("review"));
}

#[tokio::test]
async fn reopen_from_disk_with_and_without_snapshot() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = v.personal_space();
    let a = v
        .propose_memory(&sp, new_memory("alpha fact", &["x"]))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    v.snapshot().await.expect("snapshot");
    let b = v
        .propose_memory(&sp, new_memory("beta fact", &["x"]))
        .await
        .expect("p");
    v.accept_memory(&sp, b).await.expect("a");
    let expected = v.state(&sp).expect("s").clone();
    drop(v);

    let v = Vault::open(file_store(dir.path(), &key), &key)
        .await
        .expect("reopen");
    assert_eq!(v.personal_space(), sp);
    assert_eq!(
        v.state(&sp).expect("s"),
        &expected,
        "snapshot + tail == live state"
    );
    assert_eq!(
        v.search(&sp, &[l("x")], "fact", 10).await.expect("q").len(),
        2
    );
}

#[tokio::test]
async fn wrong_key_cannot_open() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    drop(
        Vault::init(file_store(dir.path(), &key), &s)
            .await
            .expect("init"),
    );
    let other = MasterKey::from_bytes([0x22; 32]);
    let err = SqliteStore::open(dir.path().join("vault.db"), &other.db_key().expect("k"))
        .expect_err("must fail");
    assert_eq!(err, StoreError::WrongKey);
}

#[tokio::test]
async fn no_plaintext_on_disk() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let marker = "zebra-marker-7f3a91";
    let mut v = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = v.personal_space();
    let id = v
        .propose_memory(&sp, new_memory(marker, &["secretlabel"]))
        .await
        .expect("p");
    v.accept_memory(&sp, id).await.expect("a");
    v.snapshot().await.expect("snap");
    drop(v);
    for entry in std::fs::read_dir(dir.path()).expect("ls") {
        let bytes = std::fs::read(entry.expect("entry").path()).expect("read");
        assert!(
            !bytes.starts_with(b"SQLite format 3"),
            "file must be SQLCipher-encrypted"
        );
        for needle in [marker.as_bytes(), b"secretlabel", b"MemoryProposed"] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "plaintext leaked to disk"
            );
        }
    }
}

#[tokio::test]
async fn stale_index_is_repaired_on_open() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    let id = v
        .propose_memory(&sp, new_memory("gamma", &[]))
        .await
        .expect("p");
    v.accept_memory(&sp, id).await.expect("a");
    let mut store = v.into_store();
    store
        .reset_index(&sp)
        .await
        .expect("simulate crash between append and index");
    let v = Vault::open(store, &key).await.expect("open");
    assert_eq!(v.store().index_seq(&sp).await.expect("iseq"), 4);
    assert_eq!(v.search(&sp, &[], "gamma", 10).await.expect("q").len(), 1);
}

#[tokio::test]
async fn corrupt_snapshot_falls_back_to_replay() {
    let s = setup();
    let key = s.master_key.clone();
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    v.set_policy(&sp, "a", serde_json::json!(1))
        .await
        .expect("p");
    let expected = v.state(&sp).expect("s").clone();
    let mut store = v.into_store();
    let mut snap = Snapshot {
        seq: 3,
        state: Encrypted::seal(&SealingKey::new([9; 32]).expect("k"), b"{}", b"x").expect("seal"),
    };
    snap.state.ct[0] ^= 1;
    store.save_snapshot(&sp, &snap).await.expect("save");
    let v = Vault::open(store, &key).await.expect("open");
    assert_eq!(v.state(&sp).expect("s"), &expected);
}

#[tokio::test]
async fn markdown_export() {
    let s = setup();
    let key = s.master_key.clone();
    let dir = tempfile::tempdir().expect("tmp");
    let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
    let sp = v.personal_space();
    let a = v
        .propose_memory(&sp, new_memory("exported one", &["b", "a"]))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    let f = v
        .propose_memory(&sp, new_memory("forgotten one", &[]))
        .await
        .expect("p");
    v.accept_memory(&sp, f).await.expect("a");
    v.forget_memory(&sp, f).await.expect("f");
    v.propose_memory(&sp, new_memory("still proposed", &[]))
        .await
        .expect("p");
    assert_eq!(v.export_markdown(&sp, dir.path()).expect("export"), 1);
    let body = std::fs::read_to_string(dir.path().join(format!("{a}.md"))).expect("read");
    assert!(body.contains(&format!("space_id: \"{sp}\"")));
    assert!(body.contains("labels: [\"a\", \"b\"]"));
    assert!(body.contains("provenance:\n  source: \"manual\""));
    assert!(body.trim_end().ends_with("exported one"));
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(format!("{a}.md")))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "export files are owner-only");
    }
}

// ---- property test: rebuild() reproduces live state exactly ----

#[derive(Clone, Debug)]
enum Cmd {
    Propose(u8, Vec<u8>, u8),
    Accept(u8),
    Forget(u8),
    Grant(Vec<u8>, u8),
    RevokeGrant(u8),
    Policy(u8, i64),
}

const LABELS: [&str; 5] = ["health", "work", "food", "family", "finance"];

fn cmd() -> impl Strategy<Value = Cmd> {
    prop_oneof![
        3 => (any::<u8>(), prop::collection::vec(0u8..5, 0..4), 0u8..=100).prop_map(|(c, l, k)| Cmd::Propose(c, l, k)),
        2 => any::<u8>().prop_map(Cmd::Accept),
        1 => any::<u8>().prop_map(Cmd::Forget),
        1 => (prop::collection::vec(0u8..5, 0..3), 0u8..8).prop_map(|(l, o)| Cmd::Grant(l, o)),
        1 => any::<u8>().prop_map(Cmd::RevokeGrant),
        1 => (0u8..4, any::<i64>()).prop_map(|(n, v)| Cmd::Policy(n, v)),
    ]
}

fn pick<T: Copy>(xs: &[T], i: u8) -> Option<T> {
    (!xs.is_empty()).then(|| xs[i as usize % xs.len()])
}

async fn run(v: &mut Vault<SqliteStore>, cmds: &[Cmd]) {
    let sp = v.personal_space();
    let mut mems = Vec::new();
    let mut grants = Vec::new();
    for c in cmds {
        // Invalid commands are expected; they must be rejected without side effects.
        let _ = match c {
            Cmd::Propose(n, ls, conf) => v
                .propose_memory(
                    &sp,
                    NewMemory {
                        content: format!("memory number {n} about {}", LABELS[*n as usize % 5]),
                        confidence: *conf as f32 / 100.0,
                        ..new_memory(
                            "",
                            &ls.iter().map(|i| LABELS[*i as usize]).collect::<Vec<_>>(),
                        )
                    },
                )
                .await
                .map(|id| mems.push(id)),
            Cmd::Accept(i) => match pick(&mems, *i) {
                Some(m) => v.accept_memory(&sp, m).await.map(drop),
                None => Ok(()),
            },
            Cmd::Forget(i) => match pick(&mems, *i) {
                Some(m) => v.forget_memory(&sp, m).await.map(drop),
                None => Ok(()),
            },
            Cmd::Grant(ls, ops) => v
                .issue_grant(
                    &sp,
                    NewGrant {
                        agent_id: AgentId::new(),
                        labels: ls.iter().map(|i| l(LABELS[*i as usize])).collect(),
                        ops: Ops {
                            read: ops & 1 != 0,
                            write: ops & 2 != 0,
                            act: ops & 4 != 0,
                        },
                        ttl_secs: 60,
                        limits: Limits::default(),
                        issued_by: v.owner(),
                    },
                )
                .await
                .map(|g| grants.push(g)),
            Cmd::RevokeGrant(i) => match pick(&grants, *i) {
                Some(g) => v.revoke_grant(&sp, g).await.map(drop),
                None => Ok(()),
            },
            Cmd::Policy(n, val) => v
                .set_policy(&sp, &format!("policy-{n}"), serde_json::json!(val))
                .await
                .map(drop),
        };
    }
}

async fn search_all(v: &Vault<SqliteStore>) -> Vec<MemoryId> {
    let sp = v.personal_space();
    let mut ids: Vec<_> = v
        .search(&sp, &[], "", usize::MAX)
        .await
        .expect("q")
        .iter()
        .map(|m| m.id)
        .collect();
    ids.sort();
    ids
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn rebuild_produces_identical_state(cmds in prop::collection::vec(cmd(), 0..80), snap_at in 0usize..80) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        rt.block_on(async {
            let s = setup();
            let key = s.master_key.clone();
            let mut v = Vault::init(mem_store(&key), &s).await.expect("init");
            let (pre, post) = cmds.split_at(snap_at.min(cmds.len()));
            run(&mut v, pre).await;
            v.snapshot().await.expect("snapshot");
            run(&mut v, post).await;
            let live: Vec<SpaceState> = v.states().cloned().collect();
            let live_index = search_all(&v).await;

            v.rebuild().await.expect("rebuild");
            let rebuilt: Vec<SpaceState> = v.states().cloned().collect();
            prop_assert_eq!(&rebuilt, &live);
            prop_assert_eq!(search_all(&v).await, live_index.clone());

            // Snapshot + tail replay must agree too.
            let v = Vault::open(v.into_store(), &key).await.expect("reopen");
            let reopened: Vec<SpaceState> = v.states().cloned().collect();
            prop_assert_eq!(&reopened, &live);
            prop_assert_eq!(search_all(&v).await, live_index);
            Ok(())
        })?;
    }
}

#[test]
fn vault_futures_are_send() {
    fn assert_send<T: Send>(_: &T) {}
    let s = setup();
    let key = s.master_key.clone();
    let init = Vault::init(mem_store(&key), &s);
    assert_send(&init);
    let rt = tokio::runtime::Runtime::new().expect("rt");
    let mut v = rt.block_on(init).expect("init");
    let sp = v.personal_space();
    let fut = v.propose_memory(&sp, new_memory("x", &[]));
    assert_send(&fut);
    drop(fut);
}
