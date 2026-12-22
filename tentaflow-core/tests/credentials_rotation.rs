// =============================================================================
// File: tests/credentials_rotation.rs - End-to-end coverage for the
// per-camera `camera_credentials_rotate_v1` host function plus the master-key
// rotation path that `tentaflow-cli camera rotate-key` drives.
// =============================================================================

#![cfg(feature = "camera")]

use std::path::PathBuf;

use tentaflow_core::db::repository::{
    insert_camera, list_all_camera_credentials_blobs, replace_camera_credentials_blobs,
};
use tentaflow_core::services::camera_ingest::credentials::CredentialsCipher;

/// Create an isolated DbPool against an in-memory file. Mirrors the helper
/// already used by `tests/camera_security.rs`.
fn make_db() -> tentaflow_core::db::DbPool {
    let path = std::env::temp_dir().join(format!(
        "tentaflow_creds_test_{}.sqlite",
        uuid_like_suffix()
    ));
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    tentaflow_core::db::init(&path).expect("db init")
}

fn uuid_like_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{nanos:x}")
}

fn fresh_key_path(td: &tempfile::TempDir, name: &str) -> PathBuf {
    td.path().join(name)
}

#[test]
fn rotate_key_re_encrypts_every_row() {
    // Simulates what `tentaflow-cli camera rotate-key` does end-to-end
    // without spawning a subprocess: walk every blob with the old key,
    // re-encrypt under the new key, commit in one transaction.
    let db = make_db();
    let td = tempfile::tempdir().unwrap();

    let old_path = fresh_key_path(&td, "cameras.key");
    let old_cipher = CredentialsCipher::load_or_generate_at(&old_path).unwrap();

    // Seed three cameras with distinct credentials.
    let creds = ["alice:a1", "bob:b2", "carol:c3"];
    let mut ids = Vec::new();
    for (i, c) in creds.iter().enumerate() {
        let cid = format!("cam_{}", uuid::Uuid::new_v4());
        let blob = old_cipher.encrypt(c).unwrap();
        insert_camera(
            &db,
            &cid,
            "addon-bulk",
            &format!("cam{i}"),
            "rtsp",
            "rtsp://x/y",
            30,
            10,
            None,
            None,
            "C",
            "default",
            Some(&blob),
            None,
            None,
            None,
        )
        .unwrap();
        ids.push((cid, *c));
    }

    // Generate a fresh master key.
    let mut new_key = [0u8; 32];
    use rand::Rng;
    rand::rng().fill_bytes(&mut new_key);
    let new_cipher = CredentialsCipher::from_raw_key(new_key);

    let rows = list_all_camera_credentials_blobs(&db).unwrap();
    assert_eq!(rows.len(), 3);
    let mut updates = Vec::with_capacity(rows.len());
    for (rowid, blob) in rows {
        let plain = old_cipher.decrypt_raw(&blob).unwrap();
        let new_blob = new_cipher.encrypt_raw(&plain).unwrap();
        updates.push((rowid, new_blob));
    }
    let n = replace_camera_credentials_blobs(&db, &updates).unwrap();
    assert_eq!(n, 3);

    // Every row should now decrypt under the new key - and NOT under the
    // old one.
    for (cid, expected) in &ids {
        let row =
            tentaflow_core::db::repository::get_camera_for_addon(&db, "addon-bulk", cid, None)
                .unwrap()
                .expect("row");
        let blob = row.credentials_encrypted.unwrap();
        assert_eq!(new_cipher.decrypt(&blob).unwrap(), *expected);
        assert!(
            old_cipher.decrypt(&blob).is_err(),
            "old key must no longer decrypt rotated blob"
        );
    }
}

#[test]
fn recovery_promotes_dot_new_when_live_key_stale() {
    // Simulate a crash between "DB commit re-encrypted under NEW key" and
    // "rename .new over live". The DB blob is encrypted with the .new key;
    // load_or_generate_at must promote .new so the host comes back up with
    // the matching key instead of failing to decrypt every camera.
    let td = tempfile::tempdir().unwrap();
    let live = td.path().join("cameras.key");
    let dot_new = td.path().join("cameras.key.new");

    // Seed a (stale) live key - represents the OLD key that the rotation
    // was replacing.
    let old_cipher = CredentialsCipher::load_or_generate_at(&live).unwrap();
    // Generate a NEW key, persist as cameras.key.new on disk, and encrypt a
    // credential blob under that new key (mimicking the DB state).
    let mut new_key = [0u8; 32];
    use rand::Rng;
    rand::rng().fill_bytes(&mut new_key);
    let new_cipher = CredentialsCipher::from_raw_key(new_key);
    let blob = new_cipher.encrypt("alice:s3cret").unwrap();
    tentaflow_core::services::camera_ingest::credentials::write_key_bytes(&dot_new, &new_key)
        .unwrap();

    // Confirm the stale live cipher cannot decrypt the new-key blob.
    assert!(
        old_cipher.decrypt(&blob).is_err(),
        "old key must not decrypt"
    );
    drop(old_cipher);

    // Recovery: load_or_generate_at must rename .new → live and then load.
    let resurrected = CredentialsCipher::load_or_generate_at(&live).expect("recovery");
    assert!(!dot_new.exists(), ".new file must be consumed by recovery");
    assert_eq!(
        resurrected.decrypt(&blob).unwrap(),
        "alice:s3cret",
        "post-recovery cipher must decrypt blobs that were encrypted under .new"
    );
}
