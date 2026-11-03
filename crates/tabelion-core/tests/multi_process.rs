//! Two vault handles on one database file stand in for two processes (the CLI while a door
//! runs). `refresh` catches up; sealed auxiliary records are bound to their slot.

mod common;

use common::*;
use tabelion_core::*;

#[tokio::test]
async fn refresh_sees_events_appended_by_another_handle() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut a = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = a.personal_space();
    let mut b = Vault::open(file_store(dir.path(), &key), &key)
        .await
        .expect("open b");
    assert!(!a.is_behind(&sp).await.expect("behind"));
    assert!(!a.refresh().await.expect("noop refresh"));

    // B (the CLI) adds and accepts a memory and issues a grant.
    let id = b
        .propose_memory(&sp, new_memory("Prefers green tea", &["food"]))
        .await
        .expect("propose");
    b.accept_memory(&sp, id).await.expect("accept");
    let owner = b.owner();
    let gid = b
        .issue_grant(
            &sp,
            NewGrant {
                agent_id: AgentId::new(),
                labels: vec![l("food")],
                ops: Ops {
                    read: true,
                    write: false,
                    act: false,
                },
                ttl_secs: 60,
                limits: Limits::default(),
                issued_by: owner,
            },
        )
        .await
        .expect("grant");

    // A (the door) is stale: it can't see them, and its next append would conflict.
    assert!(a.is_behind(&sp).await.expect("behind"));
    assert!(!a.state(&sp).expect("s").grants.contains_key(&gid));
    assert!(a.refresh().await.expect("refresh"));
    assert!(!a.is_behind(&sp).await.expect("behind"));
    let st = a.state(&sp).expect("s");
    assert!(st.grants.contains_key(&gid));
    assert_eq!(
        st.memories[&id].content.as_deref(),
        Some("Prefers green tea"),
        "object key wraps written by B are loaded"
    );
    assert_eq!(a.search(&sp, &[], "tea", 5).await.expect("q").len(), 1);
    // A can append again after catching up, and B sees A's event.
    let id2 = a
        .propose_memory(&sp, new_memory("Likes oolong", &["food"]))
        .await
        .expect("append after refresh");
    assert!(b.refresh().await.expect("b refresh"));
    assert!(b.state(&sp).expect("s").memories.contains_key(&id2));
    // Forget by A is seen by B as forgotten (content gone).
    a.forget_memory(&sp, id).await.expect("forget");
    b.refresh().await.expect("b refresh");
    assert_eq!(b.state(&sp).expect("s").memories[&id].content, None);
}

#[tokio::test]
async fn sealed_records_are_bound_to_their_slot() {
    let mut v = new_vault().await;
    let sp = v.personal_space();
    let sealed = v
        .seal_record(&sp, "requests", "pending/1", b"labels: health")
        .expect("seal");
    assert!(!sealed.ct.windows(6).any(|w| w == b"health"));
    assert_eq!(
        &v.open_record(&sp, "requests", "pending/1", &sealed)
            .expect("open")[..],
        b"labels: health"
    );
    assert!(v
        .open_record(&sp, "requests", "pending/2", &sealed)
        .is_err());
    assert!(v.open_record(&sp, "other", "pending/1", &sealed).is_err());
    assert!(v
        .open_record(&SpaceId::new(), "requests", "pending/1", &sealed)
        .is_err());
    // Still opens after the space key rotates (older generations stay held).
    v.rotate_space_key(&sp).await.expect("rotate");
    assert!(v.open_record(&sp, "requests", "pending/1", &sealed).is_ok());
}

#[tokio::test]
async fn refresh_follows_a_key_rotation_by_another_handle() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut a = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = a.personal_space();
    let before = a
        .propose_memory(&sp, new_memory("Before rotation", &["x"]))
        .await
        .expect("p");
    let mut b = Vault::open(file_store(dir.path(), &key), &key)
        .await
        .expect("open b");
    let kid = b.rotate_space_key(&sp).await.expect("rotate");
    let after = b
        .propose_memory(&sp, new_memory("After rotation", &["x"]))
        .await
        .expect("p");
    assert!(a.refresh().await.expect("refresh"));
    assert_eq!(
        a.current_kid(&sp),
        Some(kid),
        "A follows the new generation"
    );
    let st = a.state(&sp).expect("s");
    assert_eq!(
        st.memories[&before].content.as_deref(),
        Some("Before rotation")
    );
    assert_eq!(
        st.memories[&after].content.as_deref(),
        Some("After rotation")
    );
    // A seals new events under the new generation; B reads them.
    let third = a
        .propose_memory(&sp, new_memory("Third", &["x"]))
        .await
        .expect("p");
    b.refresh().await.expect("b refresh");
    assert_eq!(
        b.state(&sp).expect("s").memories[&third].content.as_deref(),
        Some("Third")
    );
    // Incremental state equals a fresh open.
    let fresh = Vault::open(file_store(dir.path(), &key), &key)
        .await
        .expect("fresh");
    assert_eq!(
        serde_json::to_value(a.state(&sp).expect("a")).expect("ser"),
        serde_json::to_value(fresh.state(&sp).expect("f")).expect("ser")
    );
}

#[tokio::test]
async fn refresh_space_catches_up_one_space_only_when_behind() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut a = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = a.personal_space();
    let mut b = Vault::open(file_store(dir.path(), &key), &key)
        .await
        .expect("open b");
    assert!(!a.refresh_space(&sp).await.expect("current"));
    let id = b
        .propose_memory(&sp, new_memory("From B", &["x"]))
        .await
        .expect("p");
    assert!(a.refresh_space(&sp).await.expect("behind"));
    assert_eq!(
        a.state(&sp).expect("s").memories[&id].content.as_deref(),
        Some("From B")
    );
    assert!(!a.refresh_space(&sp).await.expect("current again"));
    assert!(matches!(
        a.refresh_space(&SpaceId::new()).await,
        Err(CoreError::UnknownSpace)
    ));
}
