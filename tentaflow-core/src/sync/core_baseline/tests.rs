// =============================================================================
// Plik: sync/core_baseline/tests.rs
// Opis: Testy in-process rdzenia baseline-adopt: deterministyczna elekcja,
//       round-trip snapshotu (serialize/chunk/reassemble), oraz atomowy import
//       joinera na dwoch osobnych DbPool (dawca + joiner).
// =============================================================================

use super::*;
use crate::crypto::SettingsCipher;
use crate::db::{self, DbPool};
use rusqlite::params;

/// Deterministyczny cipher testowy. Dawca i joiner moga miec ROZNE klucze -
/// sekrety jada plaintextem w snapshocie i joiner re-encryptuje swoim.
fn test_cipher() -> SettingsCipher {
    SettingsCipher::new(&[7u8; 32])
}

/// Cipher z innym kluczem niz `test_cipher` - symuluje fakt, ze kazdy nod ma
/// wlasny master key.
fn other_cipher() -> SettingsCipher {
    SettingsCipher::new(&[42u8; 32])
}

/// Lokalny node_id joinera w testach - uzywany do zachowania wlasnego wpisu
/// `sync_nodes` przy imporcie.
const JOINER_LOCAL_NODE: &str = "joiner-local-node";

/// Tworzy goly pool i czysci seedowane domyslne dane platformowe, by fixture
/// reprezentowal pojedynczy, kontrolowany single-org nod (realny stan przed
/// pierwszym parowaniem to dokladnie jedna organizacja).
fn new_pool() -> DbPool {
    let pool = db::init(std::path::Path::new(":memory:")).expect("init test DB");
    {
        let conn = pool.write().unwrap();
        for table in [
            "node_user_assignments",
            "user_identity_keys",
            "sync_explicit_shares",
            "org_memberships",
            "sync_user_org_profiles",
            "sync_resource_acl",
            "sync_policies",
            "group_members",
            "flow_model_bindings",
            "flows",
            "user_groups",
            "sync_nodes",
            "user_accounts",
            "roles",
            "organizations",
        ] {
            conn.execute(&format!("DELETE FROM {table}"), []).unwrap();
        }
    }
    pool
}

/// Wrapper na import z domyslnymi parametrami testowymi (lokalny node + cipher).
fn import(
    joiner: &DbPool,
    snap: &BaselineSnapshot,
    donor: &str,
) -> LedgerResult<BaselineImportReport> {
    import_baseline(joiner, snap, donor, JOINER_LOCAL_NODE)
}

fn epoch(counter: u64, origin: &str) -> BaselineEpoch {
    BaselineEpoch {
        counter,
        origin_node: origin.to_string(),
    }
}

/// Wstawia organizacje + role + usera + flow tak, by snapshot byl reprezenta-
/// tywny. Czysci najpierw seedowane wiersze nieuzywane w tescie, by asercje byly
/// jednoznaczne.
fn seed_org(pool: &DbPool, org_id: &str, slug: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO organizations \
            (org_id, name, slug, status, created_at) \
         VALUES (?1, ?2, ?3, 'active', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        params![org_id, format!("Org {org_id}"), slug],
    )
    .unwrap();
}

fn seed_role(pool: &DbPool, role_id: &str, name: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO roles (role_id, name, permissions_json, created_at) \
         VALUES (?1, ?2, '[]', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        params![role_id, name],
    )
    .unwrap();
}

fn seed_user(pool: &DbPool, id: &str, username: &str, email: Option<&str>) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO user_accounts \
            (id, username, password_hash, display_name, email, is_active, is_admin, role) \
         VALUES (?1, ?2, 'hash', ?2, ?3, 1, 0, 'user')",
        params![id, username, email],
    )
    .unwrap();
}

fn seed_membership(pool: &DbPool, org_id: &str, user_id: &str, role_id: &str) {
    let conn = pool.write().unwrap();
    // org_memberships.role_id ma FK na roles(role_id) - zapewniamy istnienie roli.
    conn.execute(
        "INSERT OR IGNORE INTO roles (role_id, name, permissions_json, created_at) \
         VALUES (?1, ?1, '[]', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        params![role_id],
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO org_memberships \
            (org_id, user_id, role_id, granted_at, granted_by) \
         VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ','now'), 'seed')",
        params![org_id, user_id, role_id],
    )
    .unwrap();
}

fn seed_flow(pool: &DbPool, id: &str, name: &str, model: Option<&str>) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO flows \
            (id, name, flow_json, status, is_default, published_model_name) \
         VALUES (?1, ?2, '{}', 'active', 0, ?3)",
        params![id, name, model],
    )
    .unwrap();
}

fn seed_admin_user(pool: &DbPool, id: &str, username: &str, email: Option<&str>) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO user_accounts \
            (id, username, password_hash, display_name, email, is_active, is_admin, role) \
         VALUES (?1, ?2, 'hash', ?2, ?3, 1, 1, 'admin')",
        params![id, username, email],
    )
    .unwrap();
}

/// Seeduje role z jawnym permissions_json (np. `["org.admin"]` dla
/// uprzywilejowanej, `[]` dla zwyklej).
fn seed_role_perms(pool: &DbPool, role_id: &str, name: &str, perms_json: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO roles (role_id, name, permissions_json, created_at) \
         VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        params![role_id, name, perms_json],
    )
    .unwrap();
}

fn seed_sync_node(pool: &DbPool, node_id: &str, display: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO sync_nodes (node_id, public_key, display_name, trust_status) \
         VALUES (?1, ?1, ?2, 'trusted')",
        params![node_id, display],
    )
    .unwrap();
}

fn seed_explicit_share(pool: &DbPool, org_id: &str, subject_id: &str, granted_by: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO sync_explicit_shares \
            (org_id, addon_id, resource_type, resource_id, subject_type, subject_id, action, granted_by) \
         VALUES (?1, 'addon-x', 'rt', 'rid', 'user', ?2, 'read', ?3)",
        params![org_id, subject_id, granted_by],
    )
    .unwrap();
}

fn seed_identity_key(pool: &DbPool, key_id: &str, user_id: &str, public_key: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO user_identity_keys \
            (key_id, user_id, key_type, public_key, purpose, status) \
         VALUES (?1, ?2, 'ed25519', ?3, 'sync', 'active')",
        params![key_id, user_id, public_key],
    )
    .unwrap();
}

fn seed_node_owner(pool: &DbPool, node_id: &str, owner_user_id: &str) {
    let conn = pool.write().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO sync_nodes (node_id, public_key, display_name, trust_status, owner_user_id) \
         VALUES (?1, ?1, ?1, 'trusted', ?2)",
        params![node_id, owner_user_id],
    )
    .unwrap();
}

fn identity_key_count(pool: &DbPool, user_id: &str) -> i64 {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM user_identity_keys WHERE user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )
    .unwrap()
}

fn node_owner_of(pool: &DbPool, node_id: &str) -> Option<String> {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT owner_user_id FROM sync_nodes WHERE node_id = ?1",
        params![node_id],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
    .flatten()
}

fn share_granted_by(pool: &DbPool, subject_id: &str) -> Option<String> {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT granted_by FROM sync_explicit_shares WHERE subject_id = ?1 LIMIT 1",
        params![subject_id],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
    .flatten()
}

fn foreign_key_violations(pool: &DbPool) -> i64 {
    let conn = pool.read().unwrap();
    let mut stmt = conn.prepare("PRAGMA foreign_key_check").unwrap();
    let rows = stmt.query_map([], |_| Ok(())).unwrap();
    rows.count() as i64
}

fn set_secret(pool: &DbPool, cipher: &SettingsCipher, key: &str, value: &str) {
    let conn = pool.write().unwrap();
    let enc = cipher.encrypt(value).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        params![key, enc],
    )
    .unwrap();
}

fn get_secret(pool: &DbPool, cipher: &SettingsCipher, key: &str) -> Option<String> {
    let conn = pool.read().unwrap();
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    raw.filter(|v| !v.is_empty())
        .map(|v| cipher.decrypt(&v).unwrap())
}

fn node_exists(pool: &DbPool, node_id: &str) -> bool {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT 1 FROM sync_nodes WHERE node_id = ?1",
        params![node_id],
        |_| Ok(()),
    )
    .optional()
    .unwrap()
    .is_some()
}

fn explicit_share_count(pool: &DbPool, org_id: &str, subject_id: &str) -> i64 {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM sync_explicit_shares WHERE org_id = ?1 AND subject_id = ?2",
        params![org_id, subject_id],
        |r| r.get(0),
    )
    .unwrap()
}

fn user_exists(pool: &DbPool, id: &str) -> bool {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT 1 FROM user_accounts WHERE id = ?1",
        params![id],
        |_| Ok(()),
    )
    .optional()
    .unwrap()
    .is_some()
}

fn username_of(pool: &DbPool, id: &str) -> Option<String> {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT username FROM user_accounts WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
}

fn membership_org(pool: &DbPool, user_id: &str) -> Option<String> {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT org_id FROM org_memberships WHERE user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
}

fn count_flows_named(pool: &DbPool, name: &str) -> i64 {
    let conn = pool.read().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM flows WHERE name = ?1",
        params![name],
        |r| r.get(0),
    )
    .unwrap()
}

// =============================================================================
// 1. Elekcja dawcy
// =============================================================================

#[test]
fn decide_roles_lower_node_id_wins_donor() {
    let (donor, joiner) = decide_roles("aaaa", "bbbb", None);
    assert_eq!(donor, "aaaa");
    assert_eq!(joiner, "bbbb");
    // Symetria: kolejnosc argumentow nie zmienia wyniku.
    let (donor2, joiner2) = decide_roles("bbbb", "aaaa", None);
    assert_eq!(donor2, "aaaa");
    assert_eq!(joiner2, "bbbb");
}

#[test]
fn decide_roles_explicit_donor_respected() {
    let (donor, joiner) = decide_roles("aaaa", "bbbb", Some("bbbb"));
    assert_eq!(donor, "bbbb");
    assert_eq!(joiner, "aaaa");
}

#[test]
fn dual_initiate_converges_to_single_donor() {
    // A i B oba "inicjuja": kazdy liczy decide_roles z wlasnej perspektywy.
    let a = "node-a-1111";
    let b = "node-b-2222";
    let (donor_from_a, joiner_from_a) = decide_roles(a, b, None);
    let (donor_from_b, joiner_from_b) = decide_roles(b, a, None);

    // Obie strony zgadzaja sie kto jest dawca i kto joinerem - brak
    // A-joins-B && B-joins-A.
    assert_eq!(donor_from_a, donor_from_b);
    assert_eq!(joiner_from_a, joiner_from_b);
    assert_eq!(donor_from_a, a);
    assert_eq!(joiner_from_a, b);
}

#[test]
fn content_election_data_holder_is_donor_regardless_of_node_id() {
    // Empty node has the LOWER id but the data-holder must still be donor, so the
    // empty node adopts the content instead of wiping the peer.
    let empty = "aaaa";
    let holder = "bbbb";
    let (donor, joiner) = decide_roles_by_content(empty, 0, holder, 500);
    assert_eq!(donor, holder);
    assert_eq!(joiner, empty);
    // Same inputs from the holder's perspective converge on the same donor.
    let (donor2, joiner2) = decide_roles_by_content(holder, 500, empty, 0);
    assert_eq!(donor2, holder);
    assert_eq!(joiner2, empty);
}

#[test]
fn content_election_ties_break_on_lower_node_id() {
    let (donor, joiner) = decide_roles_by_content("aaaa", 10, "bbbb", 10);
    assert_eq!(donor, "aaaa");
    assert_eq!(joiner, "bbbb");
    let (donor2, joiner2) = decide_roles_by_content("bbbb", 10, "aaaa", 10);
    assert_eq!(donor2, "aaaa");
    assert_eq!(joiner2, "bbbb");
}

#[test]
fn joiner_supersedes_armed_donor_slot_for_same_peer_epoch() {
    let epoch = epoch(3, "peer");
    let armed_donor = BaselineAdoptState {
        role: BaselineRole::Donor,
        peer: "peer".into(),
        epoch: epoch.clone(),
        phase: BaselinePhase::Elected,
    };
    // The local node legitimately decides to PULL from the same peer: the armed
    // donor slot must yield, not wedge the single-flight gate.
    assert!(!conflicts_with(
        &armed_donor,
        BaselineRole::Joiner,
        "peer",
        &epoch
    ));
    // But an ACTIVE donor transfer (past Elected) for the same peer still conflicts.
    let active_donor = BaselineAdoptState {
        phase: BaselinePhase::Receiving,
        ..armed_donor.clone()
    };
    assert!(conflicts_with(
        &active_donor,
        BaselineRole::Joiner,
        "peer",
        &epoch
    ));
    // And an armed donor toward a DIFFERENT peer still conflicts.
    assert!(conflicts_with(
        &armed_donor,
        BaselineRole::Joiner,
        "other-peer",
        &epoch
    ));
}

#[test]
fn validate_ack_agreement_rejects_mismatch() {
    let ok = BaselineAck {
        accepted: true,
        donor: "d".into(),
        joiner: "j".into(),
        epoch: 7,
    };
    assert!(validate_ack_agreement(&ok, "d", "j", 7).is_ok());

    let wrong_epoch = BaselineAck {
        epoch: 8,
        ..ok.clone()
    };
    assert!(validate_ack_agreement(&wrong_epoch, "d", "j", 7).is_err());

    let rejected = BaselineAck {
        accepted: false,
        ..ok.clone()
    };
    assert!(validate_ack_agreement(&rejected, "d", "j", 7).is_err());

    let role_swap = BaselineAck {
        donor: "j".into(),
        joiner: "d".into(),
        ..ok
    };
    assert!(validate_ack_agreement(&role_swap, "d", "j", 7).is_err());
}

#[test]
fn begin_adopt_atomic_blocks_opposite_in_progress() {
    let pool = new_pool();
    // Nod startuje jako dawca w trakcie (faza != Completed).
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Donor,
            "peer",
            &epoch(1, "x"),
            BaselinePhase::Receiving,
        )
        .unwrap(),
        BeginOutcome::Started
    ));

    // Przeciwna rola (joiner) w trakcie - twardy blad single-flight.
    assert!(begin_adopt_atomic(
        &pool,
        BaselineRole::Joiner,
        "peer",
        &epoch(1, "x"),
        BaselinePhase::Importing,
    )
    .is_err());

    // Ta sama rola (dawca) - dozwolona (aktualizuje stan).
    assert!(begin_adopt_atomic(
        &pool,
        BaselineRole::Donor,
        "peer",
        &epoch(1, "x"),
        BaselinePhase::Receiving,
    )
    .is_ok());

    // Po `Completed` przeciwna rola jest dozwolona (nowa adopcja).
    store_adopt_state(
        &pool,
        &BaselineAdoptState {
            role: BaselineRole::Donor,
            peer: "peer".into(),
            epoch: epoch(1, "x"),
            phase: BaselinePhase::Completed,
        },
    )
    .unwrap();
    assert!(begin_adopt_atomic(
        &pool,
        BaselineRole::Joiner,
        "peer2",
        &epoch(2, "y"),
        BaselinePhase::Importing,
    )
    .is_ok());
}

#[test]
fn begin_adopt_atomic_single_flight_only_one_winner() {
    // Symulacja dwoch rownoleglych startow: pierwszy wygrywa role, drugi (rola
    // przeciwna) dostaje odmowe. Atomowy check+write w jednej transakcji na
    // wspoldzielonym polaczeniu serializuje oba wywolania.
    let pool = new_pool();
    let r1 = begin_adopt_atomic(
        &pool,
        BaselineRole::Joiner,
        "peer-a",
        &epoch(1, "a"),
        BaselinePhase::Importing,
    );
    let r2 = begin_adopt_atomic(
        &pool,
        BaselineRole::Donor,
        "peer-b",
        &epoch(1, "b"),
        BaselinePhase::Receiving,
    );
    assert!(r1.is_ok(), "pierwszy start wygrywa role");
    assert!(r2.is_err(), "drugi start (przeciwna rola) dostaje odmowe");
}

// =============================================================================
// 2. Snapshot round-trip
// =============================================================================

#[test]
fn snapshot_serialize_chunk_reassemble_roundtrip() {
    let pool = new_pool();
    seed_org(&pool, "org-donor", "donor");
    seed_role(&pool, "role-user", "user");
    seed_user(&pool, "u-donor-1", "alice", Some("alice@example.com"));
    seed_membership(&pool, "org-donor", "u-donor-1", "role-user");
    seed_flow(&pool, "f-1", "donor-flow", Some("donor/model"));

    let snap = capture_baseline_snapshot(&pool, epoch(3, "org-donor")).unwrap();
    let bytes = serialize_snapshot(&snap).unwrap();
    let header = build_baseline_header(&snap, &bytes);
    let chunks = chunk_snapshot(&bytes);
    let rebuilt_bytes = reassemble_chunks(&chunks, &header).unwrap();
    assert_eq!(rebuilt_bytes, bytes);

    let rebuilt = deserialize_snapshot(&rebuilt_bytes).unwrap();
    assert_eq!(rebuilt, snap);
    assert!(rebuilt.user_accounts.iter().any(|u| u.id == "u-donor-1"));
    assert!(rebuilt.flows.iter().any(|f| f.id == "f-1"));
}

#[test]
fn corrupted_chunk_is_detected() {
    let pool = new_pool();
    seed_org(&pool, "org-donor", "donor");
    let snap = capture_baseline_snapshot(&pool, epoch(1, "org-donor")).unwrap();
    let bytes = serialize_snapshot(&snap).unwrap();
    let header = build_baseline_header(&snap, &bytes);
    let mut chunks = chunk_snapshot(&bytes);
    assert!(!chunks.is_empty());
    // Uszkadzamy bajt w pierwszym chunku, hash zostaje stary.
    chunks[0].bytes[0] ^= 0xFF;
    let err = reassemble_chunks(&chunks, &header).expect_err("corruption must be detected");
    assert!(format!("{err}").contains("content hash mismatch"));
}

#[test]
fn sequence_gap_is_detected() {
    let bytes = vec![0u8; BASELINE_CHUNK_BYTES * 3];
    let header = BaselineHeader {
        schema_version: BASELINE_SCHEMA_VERSION,
        epoch: 1,
        tables: vec![],
        row_counts: vec![],
        total_bytes: bytes.len() as u64,
        max_bytes: BASELINE_MAX_TOTAL_BYTES,
        content_hash: *blake3::hash(&bytes).as_bytes(),
    };
    let mut chunks = chunk_snapshot(&bytes);
    assert!(chunks.len() >= 3);
    chunks.remove(1); // luka w seq
    let err = reassemble_chunks(&chunks, &header).expect_err("gap must be detected");
    assert!(format!("{err}").contains("sequence gap"));
}

#[test]
fn oversize_snapshot_is_rejected() {
    let bytes = vec![0u8; BASELINE_CHUNK_BYTES];
    let header = BaselineHeader {
        schema_version: BASELINE_SCHEMA_VERSION,
        epoch: 1,
        tables: vec![],
        row_counts: vec![],
        total_bytes: bytes.len() as u64,
        // Limit ponizej rzeczywistego rozmiaru -> odmowa.
        max_bytes: 16,
        content_hash: *blake3::hash(&bytes).as_bytes(),
    };
    let chunks = chunk_snapshot(&bytes);
    let err = reassemble_chunks(&chunks, &header).expect_err("oversize must be rejected");
    assert!(format!("{err}").contains("too large"));
}

#[test]
fn whole_snapshot_hash_mismatch_rejected() {
    // Przepisany seq + przeniesiony chunk: per-chunk hashe sa OK (przeliczone),
    // ale hash CALOSCI z naglowka juz nie pasuje -> odmowa.
    let bytes = vec![1u8; BASELINE_CHUNK_BYTES * 2 + 10];
    let header = BaselineHeader {
        schema_version: BASELINE_SCHEMA_VERSION,
        epoch: 1,
        tables: vec![],
        row_counts: vec![],
        total_bytes: bytes.len() as u64,
        max_bytes: BASELINE_MAX_TOTAL_BYTES,
        // Naglowek deklaruje hash INNEJ zawartosci (manipulacja calego strumienia).
        content_hash: *blake3::hash(b"different content").as_bytes(),
    };
    let chunks = chunk_snapshot(&bytes);
    let err =
        reassemble_chunks(&chunks, &header).expect_err("whole-snapshot tamper must be caught");
    assert!(format!("{err}").contains("whole-snapshot hash mismatch"));
}

// =============================================================================
// 3. Atomowy import (dwa osobne pule)
// =============================================================================

/// Buduje snapshot dawcy z osobnej puli i importuje go do puli joinera.
fn donor_snapshot(donor: &DbPool, epoch_counter: u64) -> BaselineSnapshot {
    capture_baseline_snapshot(donor, epoch(epoch_counter, "donor-node")).unwrap()
}

#[test]
fn import_merges_roles_without_duplicates() {
    let donor = new_pool();
    let joiner = new_pool();
    // Deterministyczny seed: ta sama rola po tym samym role_id u obu.
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-shared", "shared");
    seed_org(&joiner, "org-joiner", "joiner");
    seed_role(&joiner, "role-shared", "shared");

    let snap = donor_snapshot(&donor, 5);
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM roles WHERE role_id = 'role-shared'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "deterministyczna rola scalona po id");
}

#[test]
fn import_brings_donor_user_created_row() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor-only", "donoruser", Some("donor@x.io"));
    seed_membership(&donor, "org-donor", "u-donor-only", "role-user");
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 2);
    import(&joiner, &snap, "donor-node").unwrap();

    assert!(user_exists(&joiner, "u-donor-only"));
    assert_eq!(
        membership_org(&joiner, "u-donor-only").as_deref(),
        Some("org-donor")
    );
}

#[test]
fn import_username_collision_donor_wins_joiner_suffixed() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "shared_name", Some("donor@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    // Inny UUID, ta sama nazwa, INNY email -> nie ten sam czlowiek (joiner
    // dolaczy jako nowy czlonek org dawcy, dlatego dawca musi miec role).
    seed_user(&joiner, "u-joiner", "shared_name", Some("joiner@x.io"));

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Dawca zachowuje czysta nazwe.
    assert_eq!(
        username_of(&joiner, "u-donor").as_deref(),
        Some("shared_name")
    );
    // Joiner dostal suffix.
    let joiner_name = username_of(&joiner, "u-joiner").expect("joiner user present");
    assert!(
        joiner_name.starts_with("shared_name-"),
        "joiner username powinien byc suffixowany, jest: {joiner_name}"
    );
}

#[test]
fn import_joiner_user_other_email_becomes_member_of_donor_org() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("alice@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("bob@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Bob zostaje wlasnym userem, ale w org dawcy.
    assert!(user_exists(&joiner, "u-joiner"));
    assert_eq!(
        membership_org(&joiner, "u-joiner").as_deref(),
        Some("org-donor")
    );
}

#[test]
fn import_same_email_maps_to_donor_user() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("same@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "alice_local", Some("same@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");

    let snap = donor_snapshot(&donor, 1);
    let report = import(&joiner, &snap, "donor-node").unwrap();

    // Lokalny user joinera znika (zmapowany na usera dawcy po emailu).
    assert!(!user_exists(&joiner, "u-joiner"));
    assert!(user_exists(&joiner, "u-donor"));
    assert_eq!(report.users_merged_by_email, 1);
}

#[test]
fn import_joiner_belongs_to_donor_org_after() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_membership(&donor, "org-donor", "u-donor", "role-user");

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("b@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Zadnego czlonkostwa w org joinera nie powinno juz byc.
    let conn = joiner.read().unwrap();
    let foreign: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM org_memberships WHERE org_id <> 'org-donor'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(foreign, 0, "joiner nie ma juz wlasnej org");
}

#[test]
fn import_both_have_version_2_flow_no_unique_error_both_kept() {
    // Scenariusz z briefu: dwa nody, kazdy z flow "version 2" o tym samym
    // published_model_name ale roznych UUID. Po imporcie brak UNIQUE error,
    // oba flow zachowane.
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_flow(&donor, "f-donor", "version 2", Some("shared/model"));

    seed_org(&joiner, "org-joiner", "joiner");
    seed_flow(&joiner, "f-joiner", "version 2", Some("shared/model"));

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Oba flow zachowane (rozne UUID).
    assert_eq!(count_flows_named(&joiner, "version 2"), 2);

    // Dawca zachowuje published_model_name, joiner ma unpublish (NULL).
    let conn = joiner.read().unwrap();
    let donor_model: Option<String> = conn
        .query_row(
            "SELECT published_model_name FROM flows WHERE id = 'f-donor'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let joiner_model: Option<String> = conn
        .query_row(
            "SELECT published_model_name FROM flows WHERE id = 'f-joiner'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(donor_model.as_deref(), Some("shared/model"));
    assert_eq!(
        joiner_model, None,
        "joiner flow unpublished przy kolizji modelu"
    );
}

#[test]
fn import_is_idempotent_on_repair() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 4);
    import(&joiner, &snap, "donor-node").unwrap();
    // Drugi import tego samego dawcy+epoch jest no-opem (faza Completed).
    let report2 = import(&joiner, &snap, "donor-node").unwrap();
    assert_eq!(report2.users_merged_by_email, 0);
    assert_eq!(report2.users_joined_donor_org, 0);
    assert!(user_exists(&joiner, "u-donor"));
}

#[test]
fn import_rollback_leaves_joiner_untouched_on_injected_error() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("b@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");

    // Wstrzykniety blad: org_membership dawcy wskazuje na nieistniejaca role
    // (FK references roles(role_id)) - INSERT w transakcji importu padnie i cala
    // transakcja sie cofnie.
    let mut bad = donor_snapshot(&donor, 1);
    bad.org_memberships.push(OrgMembershipRow {
        org_id: "org-donor".into(),
        user_id: "u-donor".into(),
        role_id: "role-DOES-NOT-EXIST".into(),
        granted_by: "seed".into(),
        compliance_permissions_json: None,
    });

    let result = import(&joiner, &bad, "donor-node");
    assert!(result.is_err(), "import z bledem FK musi sie nie powiesc");

    // Joiner nietkniety: jego user i org dalej istnieja, dawcy nie wniknal.
    assert!(user_exists(&joiner, "u-joiner"));
    assert!(!user_exists(&joiner, "u-donor"));
    assert_eq!(
        membership_org(&joiner, "u-joiner").as_deref(),
        Some("org-joiner")
    );
}

#[test]
fn run_baseline_adopt_drives_full_path_from_bytes() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_membership(&donor, "org-donor", "u-donor", "role-user");
    seed_org(&joiner, "org-joiner", "joiner");

    // Pelna sciezka transportu-agnostyczna: snapshot -> chunks -> reassemble ->
    // run_baseline_adopt (deserializacja + import).
    let snap = donor_snapshot(&donor, 9);
    let bytes = serialize_snapshot(&snap).unwrap();
    let header = build_baseline_header(&snap, &bytes);
    let chunks = chunk_snapshot(&bytes);
    let rebuilt = reassemble_chunks(&chunks, &header).unwrap();

    run_baseline_adopt(
        &joiner,
        "donor-node",
        JOINER_LOCAL_NODE,
        &rebuilt,
    )
    .unwrap();
    assert!(user_exists(&joiner, "u-donor"));
    assert_eq!(
        membership_org(&joiner, "u-donor").as_deref(),
        Some("org-donor")
    );
}

// =============================================================================
// 4. Blocker fixes (Faza C codex review)
// =============================================================================

#[test]
fn multi_org_donor_snapshot_is_rejected() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-a", "a");
    seed_org(&donor, "org-b", "b"); // drugi aktywny org -> niedozwolony
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 1);
    let err = import(&joiner, &snap, "donor-node").expect_err("multi-org donor must be rejected");
    assert!(format!("{err}").contains("single-org donor"));
    // Joiner nietkniety - jego org dalej istnieje.
    let conn = joiner.read().unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM organizations WHERE org_id = 'org-joiner'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn the_default_organization_keeps_its_sync_policies_when_the_donor_has_another() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_org(&joiner, DEFAULT_ORG_ID, "default");
    // What every start seeds: an organization without core policies of its own
    // replicates by these.
    let seeded = db::repository::ensure_default_core_sync_policies(&joiner).unwrap();
    assert!(seeded > 0);

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    let kept: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_policies WHERE org_id = ?1 AND addon_id = ?2",
            params![
                DEFAULT_ORG_ID,
                crate::sync::core_registry::CORE_SYNC_ADDON_ID
            ],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        kept as usize, seeded,
        "the joiner replicates the donor's organization without waiting for its next start"
    );
}

#[test]
fn import_brings_donor_sync_nodes_keeps_local_node() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_sync_node(&donor, "donor-cluster-node", "Donor Node");

    seed_org(&joiner, "org-joiner", "joiner");
    seed_sync_node(&joiner, JOINER_LOCAL_NODE, "Joiner Local");

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Wezel dawcy zaimportowany (joiner poznaje klaster).
    assert!(node_exists(&joiner, "donor-cluster-node"));
    // Lokalny wpis joinera ZACHOWANY.
    assert!(node_exists(&joiner, JOINER_LOCAL_NODE));
}

/// The operator list travels with the baseline, in both directions of the
/// transfer: the donor puts it into the snapshot and the importer writes it out.
///
/// Without it a node that joins by adoption starts knowing zero operators, and
/// then refuses every registry operation the organization sends it until its own
/// administrator vouches for somebody locally - the exact regression the flag
/// was added to the snapshot to avoid.
#[test]
fn the_operator_list_survives_baseline_adoption() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_sync_node(&donor, "donor-operator", "Donor Operator");
    seed_sync_node(&donor, "donor-plain", "Donor Plain");
    {
        let conn = donor.write().unwrap();
        conn.execute(
            "UPDATE sync_nodes SET operator = 1 WHERE node_id = 'donor-operator'",
            [],
        )
        .unwrap();
    }
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 1);
    let captured: Vec<(String, bool)> = snap
        .sync_nodes
        .iter()
        .map(|n| (n.node_id.clone(), n.operator))
        .collect();
    assert!(
        captured.contains(&("donor-operator".to_string(), true)),
        "the donor's snapshot lost the operator flag: {captured:?}"
    );
    assert!(captured.contains(&("donor-plain".to_string(), false)));

    import(&joiner, &snap, "donor-node").unwrap();
    let conn = joiner.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT node_id, operator FROM sync_nodes ORDER BY node_id")
        .unwrap();
    let imported: Vec<(String, bool)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        imported,
        vec![
            ("donor-operator".to_string(), true),
            ("donor-plain".to_string(), false),
        ],
        "the importer lost the operator flag"
    );
}

/// The operator floor (PLAN §6.1) holds on the import path as well.
///
/// A donor whose own registry has nobody on the operator list would otherwise
/// hand the joiner an empty one - and with an empty list no registry operation
/// can be authorized on any node again, so the only way out is a person editing
/// every node by hand. The joiner falls back to being its own anchor, which is
/// the same state a fresh install starts in.
#[test]
fn baseline_import_never_leaves_the_joiner_without_an_operator() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_sync_node(&donor, "donor-plain", "Donor Plain");

    seed_org(&joiner, "org-joiner", "joiner");
    seed_sync_node(&joiner, JOINER_LOCAL_NODE, "Joiner Local");
    {
        let conn = joiner.write().unwrap();
        conn.execute(
            "UPDATE sync_nodes SET operator = 0 WHERE node_id = ?1",
            params![JOINER_LOCAL_NODE],
        )
        .unwrap();
    }

    let snap = donor_snapshot(&donor, 1);
    assert!(
        snap.sync_nodes.iter().all(|n| !n.operator),
        "this test needs a donor with an empty operator list"
    );
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT node_id FROM sync_nodes WHERE operator = 1 ORDER BY node_id")
        .unwrap();
    let operators: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        operators,
        vec![JOINER_LOCAL_NODE.to_string()],
        "the importer must leave the joiner as its own anchor"
    );
}

/// The anchor is unconditional: it holds even for a joiner that has no registry
/// row of its own yet.
///
/// It used to be an `UPDATE`, which matches nothing and reports nothing when the
/// row is absent - so the guarantee was conditional on a row nobody had checked
/// for, while the log said "restoring this node as the anchor" either way. In
/// production `ensure_local_node_in_sync_identity` has run by then; a guarantee
/// that depends on somebody else having run first is the kind this step has
/// spent three rounds pulling into the open.
#[test]
fn the_baseline_anchor_holds_even_without_a_local_row() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_sync_node(&donor, "donor-plain", "Donor Plain");
    seed_org(&joiner, "org-joiner", "joiner");
    // No `seed_sync_node` for the joiner: it has no row of its own.

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT node_id FROM sync_nodes WHERE operator = 1 ORDER BY node_id")
        .unwrap();
    let operators: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        operators,
        vec![JOINER_LOCAL_NODE.to_string()],
        "the anchor must exist even when there was no row to update"
    );
    // …and the row it created is the one boot would have created.
    let (key, kind, trust, profile): (String, String, String, String) = conn
        .query_row(
            "SELECT public_key, node_kind, trust_status, sync_profile FROM sync_nodes \
             WHERE node_id = ?1",
            params![JOINER_LOCAL_NODE],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (key.as_str(), kind.as_str(), trust.as_str(), profile.as_str()),
        (JOINER_LOCAL_NODE, "server", "trusted", "authority")
    );
}

/// …and an import that DOES bring operators leaves the joiner's own row alone.
/// The fallback above must not fire whenever it feels like it, or every adoption
/// would quietly promote the joiner.
#[test]
fn baseline_import_with_operators_does_not_promote_the_joiner() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_sync_node(&donor, "donor-operator", "Donor Operator");
    {
        let conn = donor.write().unwrap();
        conn.execute(
            "UPDATE sync_nodes SET operator = 1 WHERE node_id = 'donor-operator'",
            [],
        )
        .unwrap();
    }

    seed_org(&joiner, "org-joiner", "joiner");
    seed_sync_node(&joiner, JOINER_LOCAL_NODE, "Joiner Local");
    {
        let conn = joiner.write().unwrap();
        conn.execute(
            "UPDATE sync_nodes SET operator = 0 WHERE node_id = ?1",
            params![JOINER_LOCAL_NODE],
        )
        .unwrap();
    }

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT node_id FROM sync_nodes WHERE operator = 1 ORDER BY node_id")
        .unwrap();
    let operators: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(operators, vec!["donor-operator".to_string()]);
}

#[test]
fn import_brings_donor_explicit_shares_and_node_assignments() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_sync_node(&donor, "donor-node-1", "D1");
    seed_explicit_share(&donor, "org-donor", "u-donor", "u-donor");
    {
        let conn = donor.write().unwrap();
        conn.execute(
            "INSERT INTO node_user_assignments (node_id, user_id, assignment_mode, created_by) \
             VALUES ('donor-node-1', 'u-donor', 'primary', 'u-donor')",
            [],
        )
        .unwrap();
    }
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Explicit share dawcy obecny po imporcie i zremapowany do org dawcy.
    assert_eq!(explicit_share_count(&joiner, "org-donor", "u-donor"), 1);
    // node_user_assignment dawcy obecny.
    let conn = joiner.read().unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM node_user_assignments WHERE node_id = 'donor-node-1' AND user_id = 'u-donor'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn a_baseline_never_carries_fleet_secrets() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_org(&joiner, "org-joiner", "joiner");

    let donor_cipher = other_cipher();
    let joiner_cipher = test_cipher();
    set_secret(&donor, &donor_cipher, "hf_token", "DONOR-TOKEN");
    set_secret(&joiner, &joiner_cipher, "hf_token", "JOINER-TOKEN");

    let snap = capture_baseline_snapshot(&donor, epoch(1, "donor-node")).unwrap();
    let raw = serialize_snapshot(&snap).unwrap();
    assert!(
        !raw.windows(b"DONOR-TOKEN".len()).any(|w| w == b"DONOR-TOKEN"),
        "the donor's secret must not appear in the snapshot bytes"
    );

    import_baseline(&joiner, &snap, "donor-node", JOINER_LOCAL_NODE).unwrap();

    // Secrets arrive sealed over `SharedSecretsSync`; the import leaves them alone.
    assert_eq!(
        get_secret(&joiner, &joiner_cipher, "hf_token").as_deref(),
        Some("JOINER-TOKEN")
    );
}

#[test]
fn import_email_match_to_admin_donor_does_not_merge() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user"); // nieuprzywilejowana rola dla nowego czlonka
                                            // Donor admin (is_admin=1) z emailem X.
    seed_admin_user(&donor, "u-donor-admin", "admin", Some("shared@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    // Joiner user z TYM SAMYM emailem co donor-admin.
    seed_user(&joiner, "u-joiner", "bob", Some("shared@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");

    let snap = donor_snapshot(&donor, 1);
    let report = import(&joiner, &snap, "donor-node").unwrap();

    // NIE scalony - joiner user zostaje osobny, dolacza jako zwykly czlonek.
    assert!(
        user_exists(&joiner, "u-joiner"),
        "joiner user musi przetrwac (brak przejecia admina)"
    );
    assert_eq!(report.users_merged_by_email, 0);
    assert_eq!(report.users_joined_donor_org, 1);
    assert_eq!(
        membership_org(&joiner, "u-joiner").as_deref(),
        Some("org-donor")
    );
}

#[test]
fn import_email_match_to_admin_via_role_does_not_merge() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role_perms(&donor, "role-admin", "admin", r#"["org.admin"]"#);
    seed_role(&donor, "role-user", "user");
    // Donor user NIE is_admin, ale ma membership z rola org.admin.
    seed_user(&donor, "u-donor-priv", "priv", Some("shared2@x.io"));
    seed_membership(&donor, "org-donor", "u-donor-priv", "role-admin");

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("shared2@x.io"));

    let snap = donor_snapshot(&donor, 1);
    let report = import(&joiner, &snap, "donor-node").unwrap();

    assert!(user_exists(&joiner, "u-joiner"));
    assert_eq!(
        report.users_merged_by_email, 0,
        "match na admina-przez-role nie scala"
    );
}

#[test]
fn import_new_user_never_gets_privileged_role() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    // TYLKO uprzywilejowana rola u dawcy + zwykla.
    seed_role_perms(&donor, "role-admin", "admin", r#"["org.admin"]"#);
    seed_role_perms(&donor, "role-viewer", "viewer", r#"["org.read"]"#);

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("b@x.io"));

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Nowy user dostal NIEUPRZYWILEJOWANA role (viewer), nigdy admina.
    let conn = joiner.read().unwrap();
    let role_id: String = conn
        .query_row(
            "SELECT role_id FROM org_memberships WHERE user_id = 'u-joiner'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(role_id, "role-viewer");
}

/// Rights set for one member arrive with the donor's rows; the ones the joiner's
/// own administrator set, also under the same default organization, end with it.
/// What a built-in role allows is not the donor's to say: its list may be one
/// from before a migration that has run here.
#[test]
fn import_takes_the_donors_compliance_rights_and_drops_the_joiners() {
    use crate::services::org::DEFAULT_ORG_ID as ORG;
    let (donor, joiner) = (new_pool(), new_pool());
    let set = |pool: &DbPool, user: &str, rights: &str| {
        let changed = pool
            .write()
            .unwrap()
            .execute(
                "UPDATE org_memberships SET compliance_permissions_json = ?2 WHERE user_id = ?1",
                params![user, rights],
            )
            .unwrap();
        assert_eq!(changed, 1);
    };
    for (pool, user) in [(&donor, "u-donor"), (&joiner, "u-joiner")] {
        seed_org(pool, ORG, "default");
        seed_role_perms(pool, "role-user", "user", "[]");
        seed_user(pool, user, user, None);
        seed_membership(pool, ORG, user, "role-user");
    }
    seed_role_perms(&donor, "role-dpo", "dpo", r#"["org.read"]"#);
    let migrated = r#"["org.read","compliance.jobs.read"]"#;
    seed_role_perms(&joiner, "role-dpo", "dpo", migrated);
    set(&donor, "u-donor", r#"["compliance.jobs.read"]"#);
    set(&joiner, "u-joiner", r#"["compliance.breaches.read"]"#);

    import(&joiner, &donor_snapshot(&donor, 1), "donor-node").unwrap();

    let stored = |user: &str| -> Option<String> {
        joiner
            .read()
            .unwrap()
            .query_row(
                "SELECT compliance_permissions_json FROM org_memberships \
                 WHERE org_id = ?1 AND user_id = ?2",
                params![ORG, user],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(
        stored("u-donor").as_deref(),
        Some(r#"["compliance.jobs.read"]"#)
    );
    assert_eq!(stored("u-joiner"), None);
    let sql = "SELECT permissions_json FROM roles WHERE role_id = 'role-dpo'";
    let conn = joiner.read().unwrap();
    let officer: String = conn.query_row(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(officer, migrated);
}

#[test]
fn import_no_nonprivileged_role_refuses_membership() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    // JEDYNA rola u dawcy jest uprzywilejowana.
    seed_role_perms(&donor, "role-admin", "admin", r#"["org.admin"]"#);

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "bob", Some("b@x.io"));

    let snap = donor_snapshot(&donor, 1);
    let err = import(&joiner, &snap, "donor-node")
        .expect_err("must refuse rather than grant a privileged role");
    assert!(format!("{err}").contains("non-privileged role"));
}

#[test]
fn import_sync_policy_same_logical_key_donor_wins() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    // Joiner zna te sama org po id (realny global default-org wspoldzielony przez
    // seed migracji) - FK sync_policies.org_id -> organizations wymaga istnienia.
    seed_org(&joiner, "org-donor", "donor");
    {
        let c = donor.write().unwrap();
        c.execute(
            "INSERT INTO sync_policies (policy_id, org_id, addon_id, resource_type, resource_id, mode) \
             VALUES ('pol-donor', 'org-donor', 'core', 'rt', 'rid', 'local_only')",
            [],
        )
        .unwrap();
    }
    {
        let c = joiner.write().unwrap();
        c.execute(
            "INSERT INTO sync_policies (policy_id, org_id, addon_id, resource_type, resource_id, mode) \
             VALUES ('pol-joiner', 'org-donor', 'core', 'rt', 'rid', 'ephemeral')",
            [],
        )
        .unwrap();
    }

    let snap = donor_snapshot(&donor, 1);
    // Brak abort mimo kolizji UNIQUE(org,addon,type,id).
    import(&joiner, &snap, "donor-node").unwrap();

    let conn = joiner.read().unwrap();
    // Wiersz joinera o tym samym kluczu logicznym usuniety (donor-wins).
    let joiner_pol: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_policies WHERE policy_id = 'pol-joiner'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(joiner_pol, 0, "wiersz joinera ustapil dawcy");
    let donor_pol: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_policies WHERE policy_id = 'pol-donor'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(donor_pol, 1, "wiersz dawcy obecny");
}

#[test]
fn import_username_collision_probes_next_free_variant() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user"); // nieuprzywilejowana rola dla nowego czlonka
    seed_user(&donor, "u-donor", "shared_name", Some("donor@x.io"));

    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", "shared_name", Some("joiner@x.io"));
    // Wstaw wiersz, ktory ZAJMUJE pierwszy wariant suffixu `shared_name-<short>`,
    // by sondowanie musialo wybrac kolejny wariant.
    let short = &"u-joiner"[..8.min("u-joiner".len())];
    let first_variant = format!("shared_name-{short}");
    seed_user(&joiner, "u-occupant", &first_variant, Some("occ@x.io"));

    let snap = donor_snapshot(&donor, 1);
    import(&joiner, &snap, "donor-node").unwrap();

    // Dawca czysty.
    assert_eq!(
        username_of(&joiner, "u-donor").as_deref(),
        Some("shared_name")
    );
    // Joiner dostal kolejny wariant (nie kolidujacy z occupantem) - brak abort.
    let jn = username_of(&joiner, "u-joiner").unwrap();
    assert!(jn.starts_with("shared_name-"));
    assert_ne!(
        jn, first_variant,
        "musi sondowac dalej, occupant zajmuje pierwszy wariant"
    );
    assert!(user_exists(&joiner, "u-occupant"));
}

#[test]
fn import_resumes_after_epoch_adopt_failure_without_double_import() {
    // Symulacja awarii post-commit: recznie ustawiamy faze `Imported` (DB juz
    // scalony), potem re-pair. Wznawiacz NIE importuje drugi raz - tylko
    // dokancza do `Completed`.
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 7);
    // Pierwszy pelny import (in-process: post-commit epoch-adopt jest no-opem,
    // konczy w `Completed`). Symulujemy awarie cofajac faze do `Imported`.
    import(&joiner, &snap, "donor-node").unwrap();
    store_adopt_state(
        &joiner,
        &BaselineAdoptState {
            role: BaselineRole::Joiner,
            peer: "donor-node".into(),
            epoch: snap.epoch.clone(),
            phase: BaselinePhase::Imported,
        },
    )
    .unwrap();

    // Re-pair: wznawia tylko post-commit, NIE importuje drugi raz.
    let report = import(&joiner, &snap, "donor-node").unwrap();
    assert_eq!(report.users_merged_by_email, 0);
    assert_eq!(report.users_joined_donor_org, 0);
    assert!(user_exists(&joiner, "u-donor"));

    // Stan koncowy: Completed.
    let st = load_adopt_state(&joiner).unwrap().unwrap();
    assert_eq!(st.phase, BaselinePhase::Completed);
}

// =============================================================================
// CRITICAL 1: single-flight blokuje KAZDY rozny cel (nie tylko przeciwna role)
// =============================================================================

#[test]
fn begin_adopt_atomic_same_role_different_peer_in_progress_rejected() {
    let pool = new_pool();
    // Pierwszy start: joiner wobec peer-a, w toku (faza != Completed).
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Importing,
        )
        .unwrap(),
        BeginOutcome::Started
    ));

    // Drugi start TEJ SAMEJ roli (joiner) ale wobec INNEGO peera - single-flight
    // musi odmowic (dawniej przechodzil i nadpisywal stan).
    assert!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-b",
            &epoch(1, "b"),
            BaselinePhase::Importing,
        )
        .is_err(),
        "ten sam role lecz inny peer w toku musi byc odrzucony"
    );

    // Ta sama rola, ten sam peer, INNY epoch - tez konflikt (rozny cel).
    assert!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(2, "a"),
            BaselinePhase::Importing,
        )
        .is_err(),
        "ten sam role+peer lecz inny epoch w toku musi byc odrzucony"
    );

    // Stan single-flight nietkniety: dalej peer-a/epoch 1.
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.peer, "peer-a");
    assert_eq!(st.epoch.counter, 1);
}

#[test]
fn begin_adopt_atomic_identical_start_is_allowed_resumption() {
    let pool = new_pool();
    // Start: joiner/peer-a/epoch 1 w fazie Elected.
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));

    // Identyczny cel (role+peer+epoch) we wczesnej fazie - wznowienie, nie konflikt.
    // Posuwamy faze (Elected -> Importing): brak bledu, stan zaktualizowany.
    assert!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Importing,
        )
        .is_ok(),
        "identyczny cel musi byc dozwolony (wznowienie)"
    );
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.phase, BaselinePhase::Importing);
}

// =============================================================================
// CRITICAL 2: faza Imported zapisana ATOMOWO z merge'em (jeden commit)
// =============================================================================

#[test]
fn import_commits_imported_phase_atomically_never_leaves_importing() {
    // Po udanym imporcie DB jest scalony i faza NIGDY nie jest `Importing`:
    // `Imported` jest zapisana w tej samej transakcji co merge, a in-process
    // post-commit (no-op) dociaga do `Completed`. Gdyby zapis fazy byl po
    // commicie i padl, faza utknelaby na `Importing` przy scalonym DB.
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_org(&joiner, "org-joiner", "joiner");

    let snap = donor_snapshot(&donor, 11);
    import(&joiner, &snap, "donor-node").unwrap();

    // DB scalony.
    assert!(user_exists(&joiner, "u-donor"));
    // Faza nigdy nie zostaje na `Importing` po scaleniu.
    let st = load_adopt_state(&joiner).unwrap().unwrap();
    assert_ne!(st.phase, BaselinePhase::Importing);
    assert!(matches!(
        st.phase,
        BaselinePhase::Imported | BaselinePhase::Completed
    ));
}

#[test]
fn import_rollback_does_not_persist_imported_phase() {
    // Gdy merge cofa sie przed commitem (FK violation w trakcie upsertu dawcy),
    // ANI DB ANI faza `Imported` nie sa utrwalone - faza zostaje na `Importing`
    // (z `begin_adopt_atomic`), a re-pair zrobi pelny import. To dowodzi, ze
    // zapis `Imported` dzieli transakcje z merge'em (rollback cofa oba).
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("a@x.io"));
    seed_membership(&donor, "org-donor", "u-donor", "role-user");
    seed_org(&joiner, "org-joiner", "joiner");

    let mut snap = donor_snapshot(&donor, 12);
    // Psujemy snapshot: membership wskazuje role, ktorej snapshot NIE niesie ->
    // INSERT membership lamie FK roles(role_id) wewnatrz transakcji importu.
    for m in &mut snap.org_memberships {
        m.role_id = "role-does-not-exist".to_string();
    }

    let res = import(&joiner, &snap, "donor-node");
    assert!(res.is_err(), "import z naruszeniem FK musi zwrocic blad");

    // DB joinera nietkniety: user dawcy NIE zostal scalony (rollback).
    assert!(!user_exists(&joiner, "u-donor"));
    // Faza utknela na `Importing` (zapis `Imported` byl w cofnietej transakcji).
    let st = load_adopt_state(&joiner).unwrap().unwrap();
    assert_eq!(st.phase, BaselinePhase::Importing);
}

// =============================================================================
// HIGH 3: remap tabel security przy merge tozsamosci (brak dangling refs)
// =============================================================================

#[test]
fn merge_identity_remaps_security_tables_no_dangling_refs() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("same@x.io"));
    seed_identity_key(&donor, "k-donor", "u-donor", "DONOR_PUBKEY");

    seed_org(&joiner, "org-joiner", "joiner");
    // Joiner user z TYM SAMYM emailem (zostanie scalony z u-donor, lokalny znika).
    seed_user(&joiner, "u-joiner", "alice_local", Some("same@x.io"));
    seed_membership(&joiner, "org-joiner", "u-joiner", "role-user");
    // Lokalne wiersze security wskazujace na usera joinera (FK na user_accounts).
    seed_node_owner(&joiner, "joiner-owned-node", "u-joiner");
    seed_identity_key(&joiner, "k-joiner", "u-joiner", "JOINER_PUBKEY");
    seed_explicit_share(&joiner, "org-joiner", "u-joiner", "u-joiner");

    let snap = donor_snapshot(&donor, 1);
    let report = import(&joiner, &snap, "donor-node").unwrap();
    assert_eq!(report.users_merged_by_email, 1);

    // Lokalny user joinera usuniety; user dawcy obecny.
    assert!(!user_exists(&joiner, "u-joiner"));
    assert!(user_exists(&joiner, "u-donor"));

    // sync_nodes.owner_user_id przepiete na dawce (nie wyzerowane przez FK).
    assert_eq!(
        node_owner_of(&joiner, "joiner-owned-node").as_deref(),
        Some("u-donor")
    );

    // sync_explicit_shares: subject_id i granted_by przepiete na dawce (org_id
    // share'a nie jest remapowany - to zasob w org joinera, ktora wciaz istnieje).
    assert_eq!(explicit_share_count(&joiner, "org-joiner", "u-donor"), 1);
    assert_eq!(explicit_share_count(&joiner, "org-joiner", "u-joiner"), 0);
    assert_eq!(
        share_granted_by(&joiner, "u-donor").as_deref(),
        Some("u-donor")
    );

    // user_identity_keys: donor-wins. Klucz joinera usuniety, klucz dawcy zostaje.
    assert_eq!(
        identity_key_count(&joiner, "u-joiner"),
        0,
        "klucz joinera usuniety"
    );
    assert_eq!(
        identity_key_count(&joiner, "u-donor"),
        1,
        "klucz dawcy zachowany"
    );

    // Brak zadnych dangling refs (FK check czysty).
    assert_eq!(
        foreign_key_violations(&joiner),
        0,
        "brak naruszen FK po merge tozsamosci"
    );
}

/// Regression (W11): access the donor had taken away stayed in the joiner, and
/// the reseed after the import handed it back to the whole mesh as a new grant.
/// What hangs on a person, group or node only the joiner has stays.
#[test]
fn adoption_ends_what_the_donor_no_longer_grants() {
    use crate::services::org::DEFAULT_ORG_ID as ORG;
    use crate::services::rbac::PermissionMatrix;
    let (donor, joiner) = (new_pool(), new_pool());
    let run = |pool: &DbPool, sql: &str| pool.write().unwrap().execute_batch(sql).unwrap();
    for pool in [&donor, &joiner] {
        seed_org(pool, ORG, "default");
        seed_role_perms(pool, "role-user", "user", r#"["w11.cached"]"#);
        seed_user(pool, "w11-kept", "kept", Some("kept@x.io"));
        seed_user(pool, "w11-out", "out", None);
        seed_sync_node(pool, "n-both", "both");
        seed_membership(pool, ORG, "w11-kept", "role-user");
        run(
            pool,
            "INSERT INTO user_groups (id, name) VALUES ('g-both', 'both'); \
             INSERT INTO node_user_assignments (node_id, user_id, assignment_mode) \
             VALUES ('n-both', 'w11-kept', 'primary')",
        );
    }
    // A grant of an organization the donor has deleted is none of the one the
    // joiner adopts: neither a new one nor a reason to keep one.
    seed_org(&donor, "org-old", "old");
    seed_explicit_share(&donor, "org-old", "w11-out", "w11-kept");
    seed_explicit_share(&donor, "org-old", "w11-kept", "w11-kept");
    run(
        &donor,
        "UPDATE organizations SET status = 'deleted' WHERE org_id = 'org-old'",
    );
    // The joiner did not hear of these removals, and ended an assignment the
    // donor has active.
    seed_membership(&joiner, ORG, "w11-out", "role-user");
    seed_identity_key(&joiner, "k-out", "w11-out", "OUT");
    seed_explicit_share(&joiner, ORG, "w11-out", "w11-kept");
    run(
        &joiner,
        "INSERT INTO group_members (group_id, user_id) VALUES ('g-both', 'w11-out'); \
         INSERT INTO node_user_assignments (node_id, user_id, assignment_mode) \
         VALUES ('n-both', 'w11-out', 'primary'); \
         UPDATE node_user_assignments SET valid_until = '2026-01-01T00:00:00Z' \
         WHERE user_id = 'w11-kept'",
    );
    // Having written a legal document is no membership either.
    joiner
        .write()
        .unwrap()
        .execute(
            "INSERT INTO legal_documents (id, org_id, variant, generated_at, \
             generated_by_user_id, content_hash, pdf_path) \
             VALUES ('00000000-0000-4000-8000-000000000001', ?1, 'short', 1, 'w11-out', ?2, '')",
            params![ORG, "a".repeat(64)],
        )
        .unwrap();
    // Only the joiner knows this person, this group and the twin account of
    // `w11-kept`, whose own membership goes with the account.
    seed_user(&joiner, "w11-local", "local", None);
    seed_user(&joiner, "w11-twin", "twin", Some("kept@x.io"));
    seed_membership(&joiner, ORG, "w11-local", "role-user");
    seed_membership(&joiner, ORG, "w11-twin", "role-user");
    seed_identity_key(&joiner, "k-local", "w11-local", "LOCAL");
    seed_explicit_share(&joiner, ORG, "w11-local", "w11-kept");
    run(
        &joiner,
        "INSERT INTO user_groups (id, name) VALUES ('g-local', 'local'); \
         INSERT INTO group_members (group_id, user_id) \
         VALUES ('g-both', 'w11-local'), ('g-local', 'w11-out'), ('g-local', 'w11-twin'); \
         INSERT INTO node_user_assignments (node_id, user_id, assignment_mode) \
         VALUES ('n-both', 'w11-local', 'primary')",
    );
    let permitted = |user: &str| {
        PermissionMatrix::global()
            .has_permission(&joiner, user, ORG, "w11.cached")
            .unwrap_or(false)
    };
    assert!(permitted("w11-out"));
    let epoch_of = || crate::db::repository::get_sync_permission_epoch(&joiner, ORG).unwrap();
    let epoch_before = epoch_of();

    import(&joiner, &donor_snapshot(&donor, 2), "donor-node").unwrap();

    let still_permitted = permitted("w11-out");
    let epoch_moved = epoch_of() > epoch_before;
    crate::db::repository::reseed_core_state_from_current_rows(&joiner).unwrap();
    let mut stated: Vec<String> = {
        let conn = joiner.read().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT resource_type || ' ' || resource_id FROM __tentaflow_core_sync_captures \
                 WHERE resource_type IN ('core.group_member', 'core.org_membership', \
                       'core.user_identity_key', 'core.node_user_assignment', \
                       'core.sync_explicit_share')",
            )
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    stated.sort();
    let composite = |parts: &[&str]| crate::sync::resource_id::composite_resource_id(parts);
    let assignment = |user| composite(&["n-both", user, "primary"]);
    let share = |user| composite(&[ORG, "addon-x", "rt", "rid", "user", user, "read"]);
    let mut expected = vec![
        "core.group_member g-both:w11-local".to_string(),
        "core.group_member g-local:w11-kept".to_string(),
        "core.group_member g-local:w11-out".to_string(),
        format!("core.node_user_assignment {}", assignment("w11-kept")),
        format!("core.node_user_assignment {}", assignment("w11-local")),
        format!("core.org_membership {ORG}:w11-kept"),
        format!("core.org_membership {ORG}:w11-local"),
        format!("core.sync_explicit_share {}", share("w11-local")),
        "core.user_identity_key k-local".to_string(),
    ];
    expected.sort();
    assert_eq!(stated, expected);
    // Nor was the one of the deleted organization taken over and then ended.
    assert_eq!(explicit_share_count(&joiner, ORG, "w11-kept"), 0);
    assert!(!still_permitted, "a cached permission outlived the import");
    assert!(epoch_moved);
}

// =============================================================================
// HIGH 5: suffix-probe terminuje przy max-dlugiej bazie (nie petli do u32::MAX)
// =============================================================================

#[test]
fn import_max_length_base_collision_terminates_with_unique_value() {
    let donor = new_pool();
    let joiner = new_pool();
    seed_org(&donor, "org-donor", "donor");
    seed_role(&donor, "role-user", "user");

    // Username dawcy o MAKSYMALNEJ dlugosci (>= limit kolizji). Joiner ma user o
    // tej samej (max) nazwie -> kolizja UNIQUE wymaga suffixu mieszczacego sie w
    // limicie. Stary kod ucinalby zmienny licznik i petlil do u32::MAX.
    let long_name: String = std::iter::repeat('a').take(300).collect();
    seed_user(&donor, "u-donor", &long_name, Some("donor@x.io"));
    seed_org(&joiner, "org-joiner", "joiner");
    seed_user(&joiner, "u-joiner", &long_name, Some("joiner@x.io"));

    let snap = donor_snapshot(&donor, 1);
    // Nie petli, nie panikuje: import konczy sie sukcesem.
    import(&joiner, &snap, "donor-node").unwrap();

    // Dawca zachowuje (obcieta do limitu) nazwe, joiner dostaje INNA, unikalna,
    // mieszczaca sie w limicie dlugosci wartosc.
    let donor_name = username_of(&joiner, "u-donor").unwrap();
    let joiner_name = username_of(&joiner, "u-joiner").unwrap();
    assert_ne!(donor_name, joiner_name, "wartosci musza byc rozne");
    assert!(
        joiner_name.chars().count() <= 200,
        "suffixowana wartosc joinera musi miescic sie w limicie: {} znakow",
        joiner_name.chars().count()
    );
}

// =============================================================================
// Staleness-aware single-flight: abandoned adopt states free the slot via TTL
// =============================================================================

/// Rewrites `settings.updated_at` of the persisted adopt state with an SQLite
/// datetime modifier (e.g. "-11 minutes") or a raw literal, to simulate an
/// adopt state armed long ago by a counterpart that never came back.
fn set_adopt_state_updated_at(pool: &DbPool, value_sql: &str) {
    let conn = pool.write().unwrap();
    let changed = conn
        .execute(
            &format!("UPDATE settings SET updated_at = {value_sql} WHERE key = ?1"),
            params![BASELINE_ADOPT_STATE_KEY],
        )
        .unwrap();
    assert_eq!(changed, 1, "adopt state row must exist to backdate");
}

#[test]
fn begin_adopt_atomic_evicts_stale_elected_state() {
    let pool = new_pool();
    // Armed-only state (Elected) from an old pairing whose joiner never pulled.
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Donor,
            "ghost-peer",
            &epoch(0, "g"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    set_adopt_state_updated_at(&pool, "datetime('now','-11 minutes')");

    // A different target may now take over the slot instead of being refused.
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "live-peer",
            &epoch(3, "l"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.role, BaselineRole::Joiner);
    assert_eq!(st.peer, "live-peer");
    assert_eq!(st.epoch.counter, 3);
}

#[test]
fn begin_adopt_atomic_fresh_elected_still_refuses_different_target() {
    let pool = new_pool();
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Donor,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    // Within the armed TTL the slot still refuses any different target.
    set_adopt_state_updated_at(&pool, "datetime('now','-5 minutes')");
    assert!(begin_adopt_atomic(
        &pool,
        BaselineRole::Joiner,
        "peer-b",
        &epoch(2, "b"),
        BaselinePhase::Elected,
    )
    .is_err());
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.peer, "peer-a", "fresh state must not be evicted");
}

#[test]
fn begin_adopt_atomic_evicts_stale_active_phase() {
    let pool = new_pool();
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Receiving,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    // An active phase gets the longer TTL: 61 minutes is past it.
    set_adopt_state_updated_at(&pool, "datetime('now','-61 minutes')");
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Donor,
            "peer-b",
            &epoch(2, "b"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.peer, "peer-b");
}

#[test]
fn begin_adopt_atomic_fresh_active_phase_still_refuses() {
    let pool = new_pool();
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Receiving,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    // 30 minutes is stale for an armed slot but NOT for an active transfer.
    set_adopt_state_updated_at(&pool, "datetime('now','-30 minutes')");
    assert!(begin_adopt_atomic(
        &pool,
        BaselineRole::Donor,
        "peer-b",
        &epoch(2, "b"),
        BaselinePhase::Elected,
    )
    .is_err());
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.peer, "peer-a");
    assert_eq!(st.phase, BaselinePhase::Receiving);
}

#[test]
fn begin_adopt_atomic_same_target_resume_unaffected_by_age() {
    let pool = new_pool();
    store_adopt_state(
        &pool,
        &BaselineAdoptState {
            role: BaselineRole::Joiner,
            peer: "donor-node".into(),
            epoch: epoch(4, "d"),
            phase: BaselinePhase::Imported,
        },
    )
    .unwrap();
    // Even a very old same-target Imported state must resume, never restart:
    // the DB is already merged, only post-commit work remains.
    set_adopt_state_updated_at(&pool, "datetime('now','-2 hours')");
    match begin_adopt_atomic(
        &pool,
        BaselineRole::Joiner,
        "donor-node",
        &epoch(4, "d"),
        BaselinePhase::Receiving,
    )
    .unwrap()
    {
        BeginOutcome::Resume(st) => assert_eq!(st.phase, BaselinePhase::Imported),
        BeginOutcome::Started => panic!("same-target Imported must resume, not restart"),
    }
}

#[test]
fn begin_adopt_atomic_garbage_updated_at_treated_as_stale() {
    let pool = new_pool();
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Donor,
            "peer-a",
            &epoch(1, "a"),
            BaselinePhase::Receiving,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    // A corrupt timestamp must not wedge the slot forever -> treated as stale.
    set_adopt_state_updated_at(&pool, "'not-a-datetime'");
    assert!(matches!(
        begin_adopt_atomic(
            &pool,
            BaselineRole::Joiner,
            "peer-b",
            &epoch(2, "b"),
            BaselinePhase::Elected,
        )
        .unwrap(),
        BeginOutcome::Started
    ));
    let st = load_adopt_state(&pool).unwrap().unwrap();
    assert_eq!(st.peer, "peer-b");
}

/// The post-commit reseed restates every row through the capture journal, whose
/// `org_id` references `organizations`. A merged node must never hold a row the
/// reseed cannot attribute to an existing organization.
#[test]
fn reseed_after_import_attributes_every_row_to_an_existing_org() {
    let donor = new_pool();
    let joiner = new_pool();
    // Platform seeds (camera pipelines, ...) stay attached to the default org on
    // every real node, which is also the single org a donor snapshot carries.
    let org = crate::services::org::DEFAULT_ORG_ID;
    seed_org(&donor, org, "default");
    seed_org(&joiner, org, "default");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("alice@x.io"));
    seed_membership(&donor, org, "u-donor", "role-user");
    seed_flow(&donor, "flow-donor", "donor flow", None);

    seed_user(&joiner, "u-joiner", "bob", Some("bob@x.io"));
    seed_membership(&joiner, org, "u-joiner", "role-user");
    seed_flow(&joiner, "flow-joiner", "joiner flow", None);

    let snap = donor_snapshot(&donor, 3);
    import(&joiner, &snap, "donor-node").unwrap();

    crate::db::repository::reseed_core_state_from_current_rows(&joiner)
        .expect("reseed of a merged database");
}

/// A joiner that owned a different organization before the merge keeps that
/// organization row but loses its memberships; the reseed must still restate
/// every remaining row without a foreign-key miss.
#[test]
fn reseed_after_import_survives_a_joiner_with_its_own_organization() {
    let donor = new_pool();
    let joiner = new_pool();
    let org = crate::services::org::DEFAULT_ORG_ID;
    seed_org(&donor, org, "default");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("alice@x.io"));
    seed_membership(&donor, org, "u-donor", "role-user");

    seed_org(&joiner, org, "default");
    seed_org(&joiner, "org-joiner-own", "joiner-own");
    seed_user(&joiner, "u-joiner", "bob", Some("bob@x.io"));
    seed_membership(&joiner, "org-joiner-own", "u-joiner", "role-user");
    seed_membership(&joiner, org, "u-joiner", "role-user");
    seed_flow(&joiner, "flow-joiner", "joiner flow", None);

    let snap = donor_snapshot(&donor, 3);
    import(&joiner, &snap, "donor-node").unwrap();

    crate::db::repository::reseed_core_state_from_current_rows(&joiner)
        .expect("reseed of a merged database with a leftover joiner organization");
}

/// Memberships, identity keys and assignments are last-writer-wins, so the
/// baseline must not carry a removal of the joiner's discarded world into the
/// donor's, restate a membership under an id its live writes do not use, or
/// bring an ended assignment back as an active one.
#[test]
fn a_baseline_starts_the_order_of_memberships_over() {
    let donor = new_pool();
    let joiner = new_pool();
    let org = crate::services::org::DEFAULT_ORG_ID;
    seed_org(&donor, org, "default");
    seed_org(&joiner, org, "default");
    seed_role(&donor, "role-user", "user");
    seed_user(&donor, "u-donor", "alice", Some("alice@x.io"));
    seed_membership(&donor, org, "u-donor", "role-user");
    seed_sync_node(&donor, "n-ended", "N1");
    seed_sync_node(&donor, "n-active", "N2");
    donor
        .write()
        .unwrap()
        .execute_batch(
            "INSERT INTO node_user_assignments (node_id, user_id, assignment_mode, valid_until) \
             VALUES ('n-ended', 'u-donor', 'primary', '2026-12-01T00:00:00Z'), \
                    ('n-active', 'u-donor', 'primary', NULL)",
        )
        .unwrap();
    let ordered = [
        "core.group_member",
        "core.org_membership",
        crate::sync::core_materializer::COMPLIANCE_VERSION_RESOURCE_TYPE,
        "core.user_identity_key",
        "core.node_user_assignment",
        "core.sync_explicit_share",
        "core.flow_model_binding",
        "core.flow_version",
    ];
    for resource_type in ordered {
        joiner
            .write()
            .unwrap()
            .execute(
                "INSERT INTO core_resource_versions \
                 (resource_type, resource_id, hlc_wall, hlc_logical, hlc_node) \
                 VALUES (?1, 'g1:u-donor', ?2, 0, 'joiner-local-node')",
                rusqlite::params![resource_type, i64::MAX],
            )
            .unwrap();
    }
    let versions = |pool: &DbPool, resource_type: &str| -> Vec<String> {
        let conn = pool.read().unwrap();
        let mut stmt = conn
            .prepare("SELECT resource_id FROM core_resource_versions WHERE resource_type = ?1")
            .unwrap();
        let ids = stmt.query_map([resource_type], |r| r.get(0)).unwrap();
        ids.collect::<Result<_, _>>().unwrap()
    };

    let snap = donor_snapshot(&donor, 3);
    let assigned: Vec<_> = snap
        .node_user_assignments
        .iter()
        .map(|a| a.node_id.as_str())
        .collect();
    assert_eq!(assigned, ["n-active"]);
    import(&joiner, &snap, "donor-node").unwrap();
    for resource_type in ordered {
        assert!(versions(&joiner, resource_type).is_empty(), "{resource_type}");
    }

    crate::db::repository::reseed_core_state_from_current_rows(&donor).expect("reseed");
    assert_eq!(
        versions(&donor, "core.org_membership"),
        [format!("{org}:u-donor")]
    );
    assert_eq!(versions(&donor, "core.node_user_assignment").len(), 1);
}

/// Review of U1-U3: what this node states above a version it knows must beat that
/// version and, where it can, nothing written later. At the same instant the
/// higher node id is enough; only a lower one takes the next step of the
/// counter.
#[test]
fn a_version_stated_above_another_stays_below_a_later_write() {
    let at = |logical: u32, node: &str| HybridLogicalTimestamp {
        wall_time_ms: 1_000,
        logical,
        node_id: node.to_string(),
    };
    let stated = just_above(&at(0, "a"), "z");
    assert_eq!(stated, at(0, "z"));
    assert!(stated > at(0, "a") && stated < at(1, "c"));
    assert_eq!(just_above(&at(0, "m"), "b"), at(1, "b"));
    assert_eq!(just_above(&at(0, "b"), "b"), at(1, "b"));
}
