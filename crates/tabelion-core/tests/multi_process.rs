//! Writer and reader on one database file (ADR-0011): the daemon writes, CLI read commands
//! open with `Vault::open_reader`. Sealed auxiliary records are bound to their slot.

mod common;

use common::*;
use tabelion_core::*;

#[tokio::test]
async fn reader_sees_committed_state_and_never_writes() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    let key = s.master_key.clone();
    let mut w = Vault::init(file_store(dir.path(), &key), &s)
        .await
        .expect("init");
    let sp = w.personal_space();
    let id = w
        .propose_memory(&sp, new_memory("Prefers green tea", &["food"]))
        .await
        .expect("propose");
    w.accept_memory(&sp, id).await.expect("accept");

    let mut r = Vault::open_reader(file_store(dir.path(), &key), &key)
        .await
        .expect("reader");
    assert!(r.is_reader() && !w.is_reader());
    assert_eq!(
        r.state(&sp).expect("s").memories[&id].content.as_deref(),
        Some("Prefers green tea")
    );
    assert_eq!(r.owner(), w.owner());
    let head = r.state(&sp).expect("s").head;
    assert!(matches!(
        r.propose_memory(&sp, new_memory("x", &["food"])).await,
        Err(CoreError::ReadOnly)
    ));
    assert!(matches!(
        r.forget_memory(&sp, id).await,
        Err(CoreError::ReadOnly)
    ));
    assert!(matches!(
        r.rotate_space_key(&sp).await,
        Err(CoreError::ReadOnly)
    ));
    assert!(matches!(r.snapshot().await, Err(CoreError::ReadOnly)));
    assert!(matches!(
        r.create_space(SpaceKind::Family).await,
        Err(CoreError::ReadOnly)
    ));
    assert_eq!(
        w.store().head(&sp).await.expect("head"),
        head,
        "nothing appended"
    );
    // The writer continues undisturbed.
    w.forget_memory(&sp, id).await.expect("writer forget");
}

#[tokio::test]
async fn reader_requires_an_initialised_store() {
    let s = setup();
    let key = s.master_key.clone();
    assert!(matches!(
        Vault::open_reader(mem_store(&key), &key).await,
        Err(CoreError::NotInitialised)
    ));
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
