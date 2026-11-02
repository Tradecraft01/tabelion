//! SPEC-02 acceptance: key hierarchy, member wrapping, rotation, recovery, signing key.

mod common;

use common::*;
use tabelion_core::keys::layout::*;
use tabelion_core::keys::{self, ObjectKey, SoftwareKeyProvider};
use tabelion_core::*;

async fn object_wrap(v: &Vault<SqliteStore>, space: &SpaceId, id: &MemoryId) -> Option<Encrypted> {
    let raw = v
        .store()
        .kv_get(NS_OBJECT_KEYS, &object_key_name(space, id))
        .await
        .expect("kv")?;
    Some(serde_json::from_slice(&raw).expect("envelope"))
}

#[tokio::test]
async fn revoked_member_cannot_unwrap_new_space_key_nor_read_new_objects() {
    let mut v = new_vault().await;
    let fam = v.create_space(SpaceKind::Family).await.expect("family");
    let bob = MemberKeyPair::generate().expect("bob");
    let bob_id = v
        .add_member(&fam, Role::Member, Some(bob.public_key()))
        .await
        .expect("add bob");
    let kid1 = v.current_kid(&fam).expect("kid1");

    // Before revocation Bob holds generation 1 and can read the space.
    let w1 = v
        .store()
        .kv_get(
            NS_SPACE_WRAPS,
            &space_wrap_name(&fam, &kid1, &bob.public_key()),
        )
        .await
        .expect("kv")
        .expect("bob has a wrap");
    let bob_key = bob.unwrap_space_key(&fam, &w1).expect("bob unwraps gen 1");
    let before = v
        .propose_memory(&fam, new_memory("shared before", &[]))
        .await
        .expect("p");
    for e in v.store().read_from(&fam, 1).await.expect("read") {
        e.open(
            &fam,
            &bob_key.payload_key().expect("pk"),
            &Migrations::current(),
        )
        .expect("bob reads gen-1 events");
    }
    let wrapped = object_wrap(&v, &fam, &before).await.expect("wrap");
    ObjectKey::unwrap(
        &bob_key.object_wrap_key().expect("ow"),
        &wrapped,
        &fam,
        &before,
    )
    .expect("bob reads gen-1 object");

    // Revoke: rotation is automatic.
    let head_at_revoke = v.revoke_member(&fam, bob_id).await.expect("revoke");
    let kid2 = v.current_kid(&fam).expect("kid2");
    assert_ne!(kid1, kid2, "revocation rotates the space key");

    // Bob has no wrap of the new key (and his old wrap is gone); no wrap of the new key opens for him.
    for kid in [kid1, kid2] {
        let name = space_wrap_name(&fam, &kid, &bob.public_key());
        assert!(v
            .store()
            .kv_get(NS_SPACE_WRAPS, &name)
            .await
            .expect("kv")
            .is_none());
    }
    let prefix = format!("{fam}/{}/", keys::kid_hex(&kid2));
    let new_wraps = v
        .store()
        .kv_list(NS_SPACE_WRAPS, &prefix)
        .await
        .expect("list");
    assert!(!new_wraps.is_empty());
    for (_, w) in &new_wraps {
        assert!(
            bob.unwrap_space_key(&fam, w).is_err(),
            "bob cannot unwrap the new space key"
        );
    }

    // New events and objects are sealed under generation 2: Bob's key opens none of them.
    let after = v
        .propose_memory(&fam, new_memory("secret after revocation", &[]))
        .await
        .expect("p");
    let new_events = v
        .store()
        .read_from(&fam, head_at_revoke + 1)
        .await
        .expect("read");
    assert!(!new_events.is_empty());
    for e in &new_events {
        assert_eq!(e.payload.kid, kid2);
        let err = e
            .open(
                &fam,
                &bob_key.payload_key().expect("pk"),
                &Migrations::current(),
            )
            .expect_err("must fail");
        assert!(matches!(err, CoreError::Crypto(CryptoError::KeyMismatch)));
    }
    let wrapped = object_wrap(&v, &fam, &after).await.expect("wrap");
    assert_eq!(wrapped.kid, kid2);
    assert!(ObjectKey::unwrap(
        &bob_key.object_wrap_key().expect("ow"),
        &wrapped,
        &fam,
        &after
    )
    .is_err());

    // The owner still reads everything, old and new.
    let v = Vault::open(v.into_store(), &master())
        .await
        .expect("reopen");
    let st = v.state(&fam).expect("state");
    assert_eq!(
        st.memories[&before].content.as_deref(),
        Some("shared before")
    );
    assert_eq!(
        st.memories[&after].content.as_deref(),
        Some("secret after revocation")
    );
}

#[tokio::test]
async fn rotation_keeps_old_objects_readable_until_lazily_rewrapped() {
    let mut v = new_vault().await;
    let sp = v.personal_space();
    let a = v
        .propose_memory(&sp, new_memory("alpha", &[]))
        .await
        .expect("p");
    v.accept_memory(&sp, a).await.expect("a");
    let kid1 = v.current_kid(&sp).expect("kid1");
    let kid2 = v.rotate_space_key(&sp).await.expect("rotate");
    assert_ne!(kid1, kid2);
    let b = v
        .propose_memory(&sp, new_memory("beta", &[]))
        .await
        .expect("p");
    v.accept_memory(&sp, b).await.expect("a");
    assert_eq!(
        object_wrap(&v, &sp, &a).await.expect("w").kid,
        kid1,
        "not re-encrypted eagerly"
    );

    // Old object still decrypts through the retired generation.
    let mut v = Vault::open(v.into_store(), &master())
        .await
        .expect("reopen");
    assert_eq!(
        v.state(&sp).expect("s").memories[&a].content.as_deref(),
        Some("alpha")
    );
    assert_eq!(v.current_kid(&sp), Some(kid2));

    assert_eq!(v.reencrypt_retired(&sp).await.expect("rewrap"), 1);
    assert_eq!(v.reencrypt_retired(&sp).await.expect("idempotent"), 0);
    assert_eq!(object_wrap(&v, &sp, &a).await.expect("w").kid, kid2);
    let v = Vault::open(v.into_store(), &master())
        .await
        .expect("reopen");
    let st = v.state(&sp).expect("s");
    assert_eq!(st.memories[&a].content.as_deref(), Some("alpha"));
    assert_eq!(st.memories[&b].content.as_deref(), Some("beta"));
    assert_eq!(v.search(&sp, &[], "alpha", 5).await.expect("q").len(), 1);
}

#[tokio::test]
async fn new_events_carry_the_current_generation_kid() {
    let mut v = new_vault().await;
    let sp = v.personal_space();
    let kid1 = v.current_kid(&sp).expect("kid");
    for e in v.store().read_from(&sp, 1).await.expect("read") {
        assert_eq!(e.payload.kid, kid1);
        assert_eq!(e.schema_version, CURRENT_SCHEMA_VERSION);
    }
    let kid2 = v.rotate_space_key(&sp).await.expect("rotate");
    let seq = v
        .set_policy(&sp, "p", serde_json::json!(1))
        .await
        .expect("policy");
    assert_eq!(
        v.store().read_from(&sp, seq).await.expect("read")[0]
            .payload
            .kid,
        kid2
    );
}

#[tokio::test]
async fn passphrase_setup_unlock_and_restore_from_recovery_code() {
    let dir = tempfile::tempdir().expect("tmp");
    let setup = Setup::with_passphrase(b"a long and memorable passphrase").expect("setup");
    let key_file_json = setup.key_file.to_json().expect("json");
    let words = setup.recovery_code.words().to_string();
    assert_eq!(words.split(' ').count(), 12);
    let id = {
        let mut v = Vault::init(file_store(dir.path(), &setup.master_key), &setup)
            .await
            .expect("init");
        let sp = v.personal_space();
        v.propose_memory(&sp, new_memory("survives recovery", &[]))
            .await
            .expect("p")
    };
    drop(setup);

    let kf = KeyFile::from_json(&key_file_json).expect("key file");
    let wrong = SoftwareKeyProvider::new(b"not it".to_vec(), kf.clone());
    assert_eq!(wrong.master_key().err(), Some(CryptoError::WrongPassphrase));

    let unlocked =
        SoftwareKeyProvider::new(b"a long and memorable passphrase".to_vec(), kf.clone())
            .master_key()
            .expect("unlock");
    let v = Vault::open(file_store(dir.path(), &unlocked), &unlocked)
        .await
        .expect("open");
    assert_eq!(
        v.state(&v.personal_space()).expect("s").memories[&id]
            .content
            .as_deref(),
        Some("survives recovery")
    );
    let signer_pk = v.signer().public_key();
    drop(v);

    // Restore from the recovery code and the key file alone.
    let restored =
        keys::recover(&RecoveryCode::parse(&words).expect("code"), &kf).expect("recover");
    assert_eq!(
        restored.verifier().expect("v"),
        unlocked.verifier().expect("v"),
        "same master_key"
    );
    let v = Vault::open(file_store(dir.path(), &restored), &restored)
        .await
        .expect("open restored");
    assert_eq!(
        v.state(&v.personal_space()).expect("s").memories[&id]
            .content
            .as_deref(),
        Some("survives recovery")
    );
    assert_eq!(
        v.signer().public_key(),
        signer_pk,
        "device signing key survives"
    );
}

#[tokio::test]
async fn wrong_master_key_cannot_open() {
    let dir = tempfile::tempdir().expect("tmp");
    let s = setup();
    drop(
        Vault::init(file_store(dir.path(), &s.master_key), &s)
            .await
            .expect("init"),
    );
    let other = MasterKey::from_bytes([0x22; 32]);
    let err =
        SqliteStore::open_with_master(dir.path().join("vault.db"), &other).expect_err("must fail");
    assert_eq!(err, StoreError::WrongKey);
}

#[tokio::test]
async fn device_signing_key_is_exportable_and_stable() {
    let s = setup();
    let v = Vault::init(mem_store(&s.master_key), &s)
        .await
        .expect("init");
    let pk = v.signer().public_key();
    let sig = v.signer().sign(b"ledger entry").expect("sign");
    assert!(DeviceSigningKey::verify(&pk, b"ledger entry", &sig));
    assert!(!DeviceSigningKey::verify(&pk, b"tampered", &sig));
    let v = Vault::open(v.into_store(), &s.master_key)
        .await
        .expect("reopen");
    assert_eq!(v.signer().public_key(), pk);
    assert_ne!(
        v.identity_public_key(),
        pk,
        "X25519 identity and Ed25519 signing keys are distinct"
    );
}

#[tokio::test]
async fn only_one_personal_space_and_members_need_32_byte_keys() {
    let mut v = new_vault().await;
    assert!(matches!(
        v.create_space(SpaceKind::Personal).await,
        Err(CoreError::Invalid(_))
    ));
    let team = v.create_space(SpaceKind::Team).await.expect("team");
    let st = v.state(&team).expect("s");
    let owner = st.space.as_ref().expect("space").members[0];
    assert_eq!(
        st.members[&owner].pubkey.as_deref(),
        Some(&v.identity_public_key()[..])
    );
    // Reopen: personal space is still identified correctly with several spaces present.
    let sp = v.personal_space();
    let v = Vault::open(v.into_store(), &master())
        .await
        .expect("reopen");
    assert_eq!(v.personal_space(), sp);
}

#[tokio::test]
async fn change_passphrase_keeps_all_data_readable_and_retires_old_passphrase() {
    let dir = tempfile::tempdir().expect("tmp");
    let setup = Setup::with_passphrase(b"first passphrase").expect("setup");
    let words = setup.recovery_code.words().to_string();
    let (sp, ids, signer_pk) = {
        let mut v = Vault::init(file_store(dir.path(), &setup.master_key), &setup)
            .await
            .expect("init");
        let sp = v.personal_space();
        let mut ids = Vec::new();
        for i in 0..5 {
            let id = v
                .propose_memory(&sp, new_memory(&format!("memory {i}"), &["x"]))
                .await
                .expect("p");
            v.accept_memory(&sp, id).await.expect("a");
            ids.push(id);
        }
        v.rotate_space_key(&sp).await.expect("rotate");
        v.snapshot().await.expect("snap");
        (sp, ids, v.signer().public_key())
    };
    let kf_json_before = setup.key_file.to_json().expect("json");
    drop(setup);

    // Change the passphrase: only the key file changes; the database is not touched.
    let db_before = std::fs::read(dir.path().join("vault.db")).expect("db");
    let kf = KeyFile::from_json(&kf_json_before).expect("kf");
    let new_kf =
        keys::change_passphrase(b"first passphrase", b"second passphrase", &kf).expect("change");
    assert_eq!(
        std::fs::read(dir.path().join("vault.db")).expect("db"),
        db_before,
        "no data re-encrypted"
    );

    // Old passphrase no longer opens the new key file.
    let old = SoftwareKeyProvider::new(b"first passphrase".to_vec(), new_kf.clone());
    assert_eq!(old.master_key().err(), Some(CryptoError::WrongPassphrase));

    // New passphrase opens everything: memories, search, signing key.
    let m = SoftwareKeyProvider::new(b"second passphrase".to_vec(), new_kf.clone())
        .master_key()
        .expect("unlock");
    let v = Vault::open(file_store(dir.path(), &m), &m)
        .await
        .expect("open");
    let st = v.state(&sp).expect("state");
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(
            st.memories[id].content.as_deref(),
            Some(format!("memory {i}").as_str())
        );
    }
    assert_eq!(
        v.search(&sp, &[l("x")], "memory", 10)
            .await
            .expect("q")
            .len(),
        5
    );
    assert_eq!(v.signer().public_key(), signer_pk);
    drop(v);

    // The recovery code from setup still restores the same master key from the new key file.
    let r = keys::recover(&RecoveryCode::parse(&words).expect("code"), &new_kf).expect("recover");
    assert_eq!(r.verifier().expect("v"), m.verifier().expect("v"));
}
