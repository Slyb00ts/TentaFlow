// ===== File: code_studio/vault.rs - node-local key material for Code Studio =====
//
// The registry (§5.1) says WHAT a workspace is and travels through the Sync
// Ledger. This module holds what must never travel: the git credential of a
// workspace and the provider credential of an agent CLI, encrypted with the
// per-node `SettingsCipher` key. The tables live in the instance content
// database (`code_studio::db`, plan-01 §6), not in `tentaflow.db`, so the sync
// engine cannot reach them by construction - a key encrypted with this node's
// key is meaningless anywhere else, and replicating the rows would only spread
// ciphertext nobody can open.
//
// Every function takes the pool it writes to explicitly: `local` is the
// content database, `db` (where present) is the main database holding the
// registry row whose `secret_ref` HANDLE points into the vault. The two never
// share a transaction; where both change, the content side goes first, and
// the WHY is written at each site.
//
// Where material may go: the git broker (§11) and the provider adapter (§7.5),
// both of which run OUTSIDE the sandbox. Nothing else. That is why the only
// way out of this module is `SecretMaterial` - a type whose `Debug` prints
// `<redacted>` and whose `Drop` wipes the buffer, so a stray `{:?}` in a log
// line or a leftover allocation cannot become a credential leak.
//
// A missing row is `secret_missing` / `credential_missing`, never a silent
// `None`: a workspace opened on a node that does not hold its key must say so
// instead of failing later inside git with an authentication error nobody can
// attribute.

use std::fmt;

use base64::Engine as _;
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::crypto::SettingsCipher;
use crate::db::DbPool;

/// Prefix `SettingsCipher::encrypt` puts in front of every value. `decrypt`
/// accepts an unprefixed value verbatim (a migration affordance for settings),
/// which for a vault row would silently turn tampered plaintext into "material".
/// The vault therefore checks the prefix itself.
const ENC_PREFIX: &str = "enc:";

/// Prefix of a value bound to the row it lives in (`SettingsCipher::encrypt_bound`).
/// Everything this module writes carries it; `enc:` only appears on rows written
/// before binding existed, and those are rewritten the first time they are read.
const BOUND_PREFIX: &str = "encb:";

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;
const B64_NOPAD: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD_NO_PAD;

// =============================================================================
// Errors
// =============================================================================

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    /// The handle exists in the registry but this node holds no material for
    /// it. Distinct from every other failure so the caller can tell the user
    /// "the key lives on another node" instead of "authentication failed".
    #[error("secret_missing: no credential material for '{0}' on this node")]
    SecretMissing(String),
    /// A stored row is not what this module wrote - plaintext where ciphertext
    /// belongs, or an unknown kind. Never decrypted, never used.
    #[error("vault row '{0}' is corrupt")]
    Corrupt(String),
    /// Encryption or decryption failed. The message deliberately carries no
    /// detail from the cipher: an oracle is not a diagnostic.
    #[error("vault cipher failure")]
    Cipher,
    #[error("vault database error: {0}")]
    Db(String),
    #[error("{0}")]
    Invalid(String),
}

type Result<T> = std::result::Result<T, VaultError>;

fn db_err(e: impl fmt::Display) -> VaultError {
    VaultError::Db(e.to_string())
}

// =============================================================================
// Kinds and material
// =============================================================================

/// What kind of credential a workspace secret is. The strings match the CHECK
/// constraint of `code_workspace_secrets.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    GitToken,
    SshKey,
}

impl SecretKind {
    pub fn slug(self) -> &'static str {
        match self {
            SecretKind::GitToken => "git_token",
            SecretKind::SshKey => "ssh_key",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "git_token" => Some(SecretKind::GitToken),
            "ssh_key" => Some(SecretKind::SshKey),
            _ => None,
        }
    }

    /// Value of `code_workspaces.repo_auth_kind` that corresponds to this kind.
    /// The registry column names the AUTH METHOD, the vault column names the
    /// MATERIAL; they are two vocabularies for the same choice and this is the
    /// single place that maps between them.
    pub fn repo_auth_kind(self) -> &'static str {
        match self {
            SecretKind::GitToken => "token",
            SecretKind::SshKey => "ssh_key",
        }
    }

    pub fn from_repo_auth_kind(slug: &str) -> Option<Self> {
        match slug {
            "token" => Some(SecretKind::GitToken),
            "ssh_key" => Some(SecretKind::SshKey),
            _ => None,
        }
    }
}

/// Decrypted credential material. The ONLY way material leaves this module.
///
/// `Debug` prints `<redacted>` and `Drop` wipes the buffer, so the material
/// cannot reach a log line, a panic message or a freed page that someone reads
/// later. Callers hold it for exactly one operation and drop it.
pub struct SecretMaterial {
    kind: SecretKind,
    fingerprint: String,
    material: String,
}

impl SecretMaterial {
    pub fn kind(&self) -> SecretKind {
        self.kind
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Hands the material to the git broker (§11) or the provider adapter
    /// (§7.5). There is no other legitimate caller: everything else works with
    /// the handle and the fingerprint.
    pub fn expose(&self) -> &str {
        &self.material
    }
}

impl Drop for SecretMaterial {
    fn drop(&mut self) {
        self.material.zeroize();
    }
}

impl fmt::Debug for SecretMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretMaterial")
            .field("kind", &self.kind.slug())
            .field("fingerprint", &self.fingerprint)
            .field("material", &"<redacted>")
            .finish()
    }
}

/// What a write produced: the handle the registry stores and the fingerprint
/// the UI shows. Neither is the material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSecret {
    pub secret_ref: String,
    pub fingerprint: String,
}

/// Outcome of a rotation. `superseded_ref` is still IN the vault on purpose
/// (§5.2): the previous key is only removed once the new one has proven itself
/// in a real operation, so a bad key cannot lock the workspace out of its
/// repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub secret_ref: String,
    pub fingerprint: String,
    pub superseded_ref: Option<String>,
}

/// A provider credential plus the upstream the adapter forwards to.
pub struct AgentCredential {
    pub provider_base_url: String,
    pub material: SecretMaterial,
}

impl AgentCredential {
    /// Builds the credential the adapter injects out of material that came from
    /// the account registry, and the engine's own upstream.
    ///
    /// The material is a `String` only long enough to be moved; this takes
    /// ownership of that allocation and `SecretMaterial`'s `Drop` wipes it, so
    /// the plaintext never exists in two places at once.
    pub fn new(provider_base_url: &str, material: String) -> Self {
        Self {
            provider_base_url: provider_base_url.to_string(),
            material: SecretMaterial {
                kind: SecretKind::GitToken,
                fingerprint: fingerprint_of(SecretKind::GitToken, &material),
                material,
            },
        }
    }
}

impl fmt::Debug for AgentCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentCredential")
            .field("provider_base_url", &self.provider_base_url)
            .field("material", &self.material)
            .finish()
    }
}

// =============================================================================
// Fingerprints
// =============================================================================

/// Identifies stored material WITHOUT being able to reconstruct it.
///
/// For an OpenSSH private key this is the real public-key fingerprint, byte for
/// byte what `ssh-keygen -lf` prints - the openssh-key-v1 container carries the
/// public half in the clear, so no key parsing or external binary is needed.
/// For anything else (a token, or a key in a container we cannot read) it is a
/// SHA-256 digest of the material, labelled as such so nobody mistakes it for a
/// key fingerprint.
pub fn fingerprint_of(kind: SecretKind, material: &str) -> String {
    if kind == SecretKind::SshKey {
        if let Some(blob) = openssh_public_blob(material) {
            return format!("SHA256:{}", B64_NOPAD.encode(Sha256::digest(&blob)));
        }
    }
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(material.as_bytes()))
    )
}

/// Extracts the public-key blob from an `openssh-key-v1` private key. The
/// container is: magic, ciphername, kdfname, kdfoptions, key count, then one
/// length-prefixed public key blob per key.
fn openssh_public_blob(pem: &str) -> Option<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
    const END: &str = "-----END OPENSSH PRIVATE KEY-----";
    let start = pem.find(BEGIN)? + BEGIN.len();
    let end = pem[start..].find(END)? + start;
    let body: String = pem[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let raw = B64.decode(body).ok()?;

    let mut cursor = raw.strip_prefix(b"openssh-key-v1\0".as_slice())?;
    for _ in 0..3 {
        let (_, rest) = read_ssh_string(cursor)?;
        cursor = rest;
    }
    let (count, rest) = read_ssh_u32(cursor)?;
    if count == 0 {
        return None;
    }
    let (blob, _) = read_ssh_string(rest)?;
    Some(blob.to_vec())
}

fn read_ssh_u32(buf: &[u8]) -> Option<(u32, &[u8])> {
    if buf.len() < 4 {
        return None;
    }
    let (head, rest) = buf.split_at(4);
    Some((u32::from_be_bytes(head.try_into().ok()?), rest))
}

fn read_ssh_string(buf: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = read_ssh_u32(buf)?;
    let len = len as usize;
    if rest.len() < len {
        return None;
    }
    Some(rest.split_at(len))
}

// =============================================================================
// Workspace secrets
// =============================================================================

/// Stores credential material for a workspace and returns the HANDLE the
/// registry keeps. The caller owns the plaintext it passed in - the wire buffer
/// is its responsibility, this module only guarantees what it stores itself.
pub fn put_workspace_secret(
    local: &DbPool,
    cipher: &SettingsCipher,
    workspace_id: &str,
    kind: SecretKind,
    material: &str,
    created_by: &str,
) -> Result<StoredSecret> {
    // The handle is minted BEFORE the material is sealed: the ciphertext is
    // bound to the row it is about to become, which is what stops it being
    // useful anywhere else.
    let secret_ref = new_secret_ref();
    let stored = encrypt_material(
        cipher,
        kind,
        material,
        &workspace_secret_context(workspace_id, &secret_ref),
    )?;
    insert_workspace_secret(
        local,
        workspace_id,
        &secret_ref,
        kind,
        &stored,
        created_by,
        false,
    )?;
    Ok(StoredSecret {
        secret_ref,
        fingerprint: stored.fingerprint,
    })
}

fn insert_workspace_secret(
    local: &DbPool,
    workspace_id: &str,
    secret_ref: &str,
    kind: SecretKind,
    stored: &Encrypted,
    created_by: &str,
    rotated: bool,
) -> Result<()> {
    let conn = local.write().map_err(db_err)?;
    conn.execute(
        "INSERT INTO code_workspace_secrets \
           (secret_ref, workspace_id, kind, material_enc, fingerprint, created_by, created_at, \
            rotated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, datetime('now'), \
                 CASE WHEN ?7 THEN datetime('now') ELSE NULL END)",
        params![
            secret_ref,
            workspace_id,
            kind.slug(),
            stored.ciphertext,
            stored.fingerprint,
            created_by,
            rotated
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Reads material back and stamps `last_used_at`. The stamp is not telemetry:
/// it is what makes "the new key has worked at least once" observable, and
/// `confirm_rotation` refuses to drop the previous key without it.
pub fn get_workspace_secret(
    local: &DbPool,
    cipher: &SettingsCipher,
    secret_ref: &str,
) -> Result<SecretMaterial> {
    let row: Option<(String, String, Vec<u8>, Option<String>)> = {
        let conn = local.read().map_err(db_err)?;
        conn.query_row(
            "SELECT workspace_id, kind, material_enc, fingerprint FROM code_workspace_secrets \
             WHERE secret_ref = ?1",
            params![secret_ref],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(db_err)?
    };
    let (workspace_id, kind_slug, ciphertext, fingerprint) =
        row.ok_or_else(|| VaultError::SecretMissing(secret_ref.to_string()))?;
    let kind = SecretKind::from_slug(&kind_slug)
        .ok_or_else(|| VaultError::Corrupt(secret_ref.to_string()))?;
    let context = workspace_secret_context(&workspace_id, secret_ref);
    let opened = decrypt_material(cipher, secret_ref, &ciphertext, &context)?;
    let material = opened.value;

    let conn = local.write().map_err(db_err)?;
    if !opened.bound {
        // Lazy migration: a row written before binding existed is rewritten to
        // its bound form the first time it is read, so the relocatable copy
        // stops existing at the first use rather than at the next rotation.
        let rebound = cipher
            .encrypt_bound(&material, &context)
            .map_err(|_| VaultError::Cipher)?;
        conn.execute(
            "UPDATE code_workspace_secrets SET material_enc = ?2 WHERE secret_ref = ?1",
            params![secret_ref, rebound.into_bytes()],
        )
        .map_err(db_err)?;
    }
    conn.execute(
        "UPDATE code_workspace_secrets SET last_used_at = datetime('now') WHERE secret_ref = ?1",
        params![secret_ref],
    )
    .map_err(db_err)?;

    Ok(SecretMaterial {
        kind,
        fingerprint: fingerprint.unwrap_or_else(|| fingerprint_of(kind, &material)),
        material,
    })
}

/// The handle the registry currently holds for a workspace: `Ok(None)` for a
/// workspace that stores no credential OR does not exist - the callers that
/// need the distinction ask the registry first.
fn registry_handle(db: &DbPool, workspace_id: &str) -> Result<Option<Option<String>>> {
    let conn = db.read().map_err(db_err)?;
    conn.query_row(
        "SELECT secret_ref FROM code_workspaces WHERE id = ?1",
        params![workspace_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(db_err)
}

/// Rotation, §5.2: write the new row, swap the registry handle, and LEAVE the
/// previous row in place. The order matters - swapping first would leave a
/// window where the handle points at nothing, and deleting the old row here
/// would strand a workspace whose new key turns out to be wrong.
///
/// The row lives in the content database and the handle in the main one, so
/// this is two steps rather than one transaction. Content first: a handle
/// swapped before its material exists is a workspace that cannot authenticate;
/// material written before the swap is merely a row nothing points at yet, and
/// a failed swap removes it again below.
pub fn rotate_workspace_secret(
    db: &DbPool,
    local: &DbPool,
    cipher: &SettingsCipher,
    workspace_id: &str,
    kind: SecretKind,
    material: &str,
    created_by: &str,
) -> Result<Rotation> {
    let Some(superseded) = registry_handle(db, workspace_id)? else {
        return Err(VaultError::Invalid(format!(
            "workspace '{workspace_id}' does not exist"
        )));
    };
    let secret_ref = new_secret_ref();
    let stored = encrypt_material(
        cipher,
        kind,
        material,
        &workspace_secret_context(workspace_id, &secret_ref),
    )?;
    insert_workspace_secret(
        local,
        workspace_id,
        &secret_ref,
        kind,
        &stored,
        created_by,
        superseded.is_some(),
    )?;

    if let Err(error) = swap_registry_handle(db, workspace_id, &secret_ref, kind) {
        // Compensation: material nothing points at is a key nobody can reach
        // or revoke through the workspace, so it does not stay behind.
        if let Err(cleanup) = remove_secret_row(local, &secret_ref) {
            tracing::warn!(workspace_id, error = %cleanup, "orphan vault row after a failed rotation");
        }
        return Err(error);
    }

    Ok(Rotation {
        superseded_ref: superseded.filter(|old| old != &secret_ref),
        secret_ref,
        fingerprint: stored.fingerprint,
    })
}

/// Points the registry row at `secret_ref`. The HANDLE is registry, not vault:
/// the org must learn which credential a workspace now points at, so the swap
/// is captured for the Sync Ledger. The material behind it stays on this node.
fn swap_registry_handle(
    db: &DbPool,
    workspace_id: &str,
    secret_ref: &str,
    kind: SecretKind,
) -> Result<()> {
    let mut conn = db.write().map_err(db_err)?;
    let tx = conn.transaction().map_err(db_err)?;
    let changed = tx
        .execute(
            "UPDATE code_workspaces SET secret_ref = ?2, repo_auth_kind = ?3, \
             updated_at = datetime('now') WHERE id = ?1",
            params![workspace_id, secret_ref, kind.repo_auth_kind()],
        )
        .map_err(db_err)?;
    if changed == 0 {
        return Err(VaultError::Invalid(format!(
            "workspace '{workspace_id}' does not exist"
        )));
    }
    super::sync_capture::capture_workspace(&tx, workspace_id).map_err(db_err)?;
    tx.commit().map_err(db_err)
}

fn remove_secret_row(local: &DbPool, secret_ref: &str) -> Result<()> {
    let conn = local.write().map_err(db_err)?;
    conn.execute(
        "DELETE FROM code_workspace_secrets WHERE secret_ref = ?1",
        params![secret_ref],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Drops every superseded row of a workspace, but ONLY once the current handle
/// has actually been used (`last_used_at` set by `get_workspace_secret`). Until
/// then the previous key stays available, which is the whole point of keeping
/// it. Returns how many rows were removed.
pub fn confirm_rotation(db: &DbPool, local: &DbPool, workspace_id: &str) -> Result<usize> {
    let Some(Some(current)) = registry_handle(db, workspace_id)? else {
        return Ok(0);
    };
    // The check and the delete share one transaction on the content side so a
    // concurrent rotation cannot slip a fresh, unused row in between them.
    let mut conn = local.write().map_err(db_err)?;
    let tx = conn.transaction().map_err(db_err)?;
    let used: Option<String> = tx
        .query_row(
            "SELECT last_used_at FROM code_workspace_secrets WHERE secret_ref = ?1",
            params![current],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?
        .flatten();
    if used.is_none() {
        return Ok(0);
    }
    let removed = tx
        .execute(
            "DELETE FROM code_workspace_secrets WHERE workspace_id = ?1 AND secret_ref <> ?2",
            params![workspace_id, current],
        )
        .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(removed)
}

/// Removes every piece of material a workspace owns and detaches the handle.
/// Called the moment a workspace is deleted and when its credential is cleared
/// - §13.5 gives secrets no grace period, unlike events or artifacts.
///
/// Material first, handle second. A handle detached while the material
/// survives is a key that nothing can reach and nothing will ever delete; a
/// handle still pointing at removed material answers `secret_missing`, which
/// is the honest state, and the next write of the handle heals it.
pub fn delete_workspace_secrets(db: &DbPool, local: &DbPool, workspace_id: &str) -> Result<usize> {
    let removed = {
        let conn = local.write().map_err(db_err)?;
        conn.execute(
            "DELETE FROM code_workspace_secrets WHERE workspace_id = ?1",
            params![workspace_id],
        )
        .map_err(db_err)?
    };
    let mut conn = db.write().map_err(db_err)?;
    let tx = conn.transaction().map_err(db_err)?;
    let detached = tx
        .execute(
            "UPDATE code_workspaces SET secret_ref = NULL, updated_at = datetime('now') \
             WHERE id = ?1",
            params![workspace_id],
        )
        .map_err(db_err)?;
    // No registry row (the create that wrote the material was refused, and
    // this is its compensation) means nothing to detach and nothing to sync.
    if detached > 0 {
        super::sync_capture::capture_workspace(&tx, workspace_id).map_err(db_err)?;
    }
    tx.commit().map_err(db_err)?;
    Ok(removed)
}

// =============================================================================
// Internals
// =============================================================================

struct Encrypted {
    ciphertext: Vec<u8>,
    fingerprint: String,
}

/// What a workspace secret is bound to. Anything that identifies the row and
/// nothing that can change under it: moving the ciphertext to another
/// workspace, or under another handle, has to break the tag.
fn workspace_secret_context(workspace_id: &str, secret_ref: &str) -> Vec<u8> {
    format!("code-studio/workspace-secret/v1\0{workspace_id}\0{secret_ref}").into_bytes()
}

fn encrypt_material(
    cipher: &SettingsCipher,
    kind: SecretKind,
    material: &str,
    context: &[u8],
) -> Result<Encrypted> {
    if material.trim().is_empty() {
        return Err(VaultError::Invalid("credential material is empty".into()));
    }
    let fingerprint = fingerprint_of(kind, material);
    let ciphertext = cipher
        .encrypt_bound(material, context)
        .map_err(|_| VaultError::Cipher)?
        .into_bytes();
    Ok(Encrypted {
        ciphertext,
        fingerprint,
    })
}

fn decrypt_material(
    cipher: &SettingsCipher,
    label: &str,
    ciphertext: &[u8],
    context: &[u8],
) -> Result<crate::crypto::BoundPlaintext> {
    let stored = std::str::from_utf8(ciphertext).map_err(|_| VaultError::Corrupt(label.into()))?;
    if !stored.starts_with(BOUND_PREFIX) && !stored.starts_with(ENC_PREFIX) {
        // An unprefixed value is not a legacy value here: it is a row nobody in
        // this module wrote, and it is never handed back as "material".
        return Err(VaultError::Corrupt(label.into()));
    }
    // A bound row that no longer matches its own identity - a row copied from
    // another workspace by someone with database access but no master key -
    // fails the tag and comes back as a cipher failure, not as a credential.
    cipher
        .decrypt_bound(stored, context)
        .map_err(|_| VaultError::Cipher)
}

fn new_secret_ref() -> String {
    format!("cs-secret-{}", uuid::Uuid::new_v4())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_studio::models::{
        AutonomyMode, EgressEnforcement, ExecMode, NewWorkspace, WorkspaceRecord,
    };
    use crate::code_studio::repository;

    const TOKEN: &str = "ghp_thisisnotarealtokenbutlooksdangerousenough";

    /// The registry (main DB) and the content DB are two files in production;
    /// here they are two in-memory databases, which is the same thing for
    /// every function in this module: nothing may assume they share a
    /// connection.
    fn test_db() -> (DbPool, DbPool, SettingsCipher) {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory main db");
        crate::db::migrations::run(&conn).expect("main schema");
        let db = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        (
            db,
            super::super::db::test_pool(),
            SettingsCipher::new(&[7u8; 32]),
        )
    }

    fn workspace(db: &DbPool, id: &str) -> WorkspaceRecord {
        repository::create_workspace(
            db,
            &NewWorkspace {
                id: id.to_string(),
                org_id: "org-1".into(),
                owner_user_id: "u-owner".into(),
                name: "Workspace".into(),
                slug: id.to_string(),
                node_id: "node-1".into(),
                exec_mode: ExecMode::TrustedNative,
                container_image: None,
                egress_enforcement: EgressEnforcement::Unrestricted,
                repo_kind: "git".into(),
                repo_url: Some("https://example.invalid/r.git".into()),
                repo_auth_kind: Some("none".into()),
                secret_ref: None,
                ssh_host_fingerprint: None,
                default_branch: None,
                target_branch: None,
                autonomy_ceiling: AutonomyMode::Normal,
                egress_policy: "org_approved".into(),
                index_enabled: false,
                quota_disk_bytes: None,
                quota_sessions: None,
            },
        )
        .expect("create workspace")
    }

    fn stored_blob(local: &DbPool, secret_ref: &str) -> Vec<u8> {
        let conn = local.read().unwrap();
        conn.query_row(
            "SELECT material_enc FROM code_workspace_secrets WHERE secret_ref = ?1",
            params![secret_ref],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// The round trip has to survive the cipher AND leave nothing readable on
    /// disk: a vault whose table can be grepped for `ghp_` is not a vault.
    #[test]
    fn material_round_trips_and_never_lands_in_the_table_in_the_clear() {
        let (db, local, cipher) = test_db();
        workspace(&db, "ws-1");

        let stored = put_workspace_secret(
            &local,
            &cipher,
            "ws-1",
            SecretKind::GitToken,
            TOKEN,
            "u-owner",
        )
        .expect("put");
        assert!(stored.secret_ref.starts_with("cs-secret-"));
        assert!(stored.fingerprint.starts_with("sha256:"));
        assert!(!stored.fingerprint.contains(TOKEN));

        let blob = stored_blob(&local, &stored.secret_ref);
        assert!(blob.starts_with(BOUND_PREFIX.as_bytes()));
        assert!(
            !String::from_utf8_lossy(&blob).contains(TOKEN),
            "the token is readable in the table"
        );

        let material = get_workspace_secret(&local, &cipher, &stored.secret_ref).expect("get");
        assert_eq!(material.expose(), TOKEN);
        assert_eq!(material.kind(), SecretKind::GitToken);
        assert_eq!(material.fingerprint(), stored.fingerprint);
    }

    /// `Debug` is how a secret escapes without anyone meaning to: one `{:?}` in
    /// a tracing call and the token is in the log forever.
    #[test]
    fn debug_output_never_contains_the_material() {
        let material = SecretMaterial {
            kind: SecretKind::GitToken,
            fingerprint: "sha256:abc".into(),
            material: TOKEN.into(),
        };
        let rendered = format!("{material:?}");
        assert!(!rendered.contains(TOKEN), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");

        let credential = AgentCredential {
            provider_base_url: "https://api.example.invalid".into(),
            material,
        };
        let rendered = format!("{credential:?}");
        assert!(!rendered.contains(TOKEN), "{rendered}");
    }
}
