// =============================================================================
// File: s3/key_bundle.rs - backup and restore of the keys of an S3 instance
//       (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md, owner decision P9).
//
//       The KEKs (SSE-S3) and STS keys live sealed with the node's settings
//       cipher; a volume moved to a new node, or a node rebuilt from
//       scratch, needs them back, or every SSE-S3 object is unreadable. An
//       administrator exports them as a bundle sealed with a passphrase and
//       imports it on the other node. Both are admin requests with
//       permission checks and audit rows naming key ids only.
//
//       Bundle, format version 1 (armored as base64 between
//       `-----BEGIN TENTAFLOW S3 KEY BUNDLE-----` and the END line):
//
//         0..6    magic "TFS3KB"
//         6       format version (1)
//         7       KDF (1 = Argon2id, version 0x13)
//         8..12   memory cost, KiB, u32 big-endian
//         12..16  time cost (passes), u32 big-endian
//         16..20  parallelism, u32 big-endian
//         20..36  salt, 16 random bytes
//         36..48  nonce, 12 random bytes
//         48..    AES-256-GCM(Argon2id(passphrase, salt), nonce,
//                 aad = bytes 0..48)(CBOR plaintext) || tag (16 bytes)
//
//       The plaintext names the source instance, the export time and every
//       key (kind, id, created, retired, 32 key bytes). KDF parameters are
//       read from the header but bounded before the KDF runs, so a crafted
//       bundle cannot make the node spend gigabytes or minutes; changing
//       them breaks the tag. No key material reaches a log, `Debug` output
//       or the audit.
// =============================================================================

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::db::repository::{self, s3 as repo};
use crate::db::DbPool;

use super::security::{self, KIND_KEK, KIND_STS};

const MAGIC: &[u8; 6] = b"TFS3KB";
const FORMAT_VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const HEADER_LEN: usize = 48;
const BEGIN: &str = "-----BEGIN TENTAFLOW S3 KEY BUNDLE-----";
const END: &str = "-----END TENTAFLOW S3 KEY BUNDLE-----";

/// Shortest passphrase accepted (characters).
pub const MIN_PASSPHRASE_CHARS: usize = 12;
const MAX_PASSPHRASE_BYTES: usize = 1024;
/// Largest bundle text accepted.
const MAX_BUNDLE_LEN: usize = 1 << 20;

/// Argon2id cost of a new bundle: 64 MiB, 3 passes, 1 lane (above the
/// OWASP minimum of 19 MiB and 2 passes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

pub const DEFAULT_KDF: KdfParams = KdfParams {
    m_kib: 64 * 1024,
    t: 3,
    p: 1,
};

/// What a bundle header may ask for: never cheaper than 8 MiB and 1 pass,
/// never more than 1 GiB, 10 passes or 8 lanes.
const MIN_M_KIB: u32 = 8 * 1024;
const MAX_M_KIB: u32 = 1024 * 1024;
const MAX_T: u32 = 10;
const MAX_P: u32 = 8;

/// One key in a bundle. `Debug` shows no key bytes; they are wiped on drop.
#[derive(Clone, Serialize, Deserialize)]
pub struct BundleKey {
    pub kind: String,
    pub key_id: String,
    pub created_at: i64,
    pub retired_at: Option<i64>,
    key: Vec<u8>,
}

impl Drop for BundleKey {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl std::fmt::Debug for BundleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BundleKey")
            .field("kind", &self.kind)
            .field("key_id", &self.key_id)
            .field("created_at", &self.created_at)
            .field("retired_at", &self.retired_at)
            .finish_non_exhaustive()
    }
}

impl BundleKey {
    pub fn new(
        kind: &str,
        key_id: &str,
        created_at: i64,
        retired_at: Option<i64>,
        key: &[u8; 32],
    ) -> Self {
        Self {
            kind: kind.to_string(),
            key_id: key_id.to_string(),
            created_at,
            retired_at,
            key: key.to_vec(),
        }
    }

    fn bytes(&self) -> Result<Zeroizing<[u8; 32]>> {
        let arr: [u8; 32] = self
            .key
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("key {} in the bundle is not 32 bytes", self.key_id))?;
        Ok(Zeroizing::new(arr))
    }
}

/// The opened contents of a bundle.
#[derive(Debug, Serialize, Deserialize)]
pub struct Bundle {
    pub instance_id: String,
    pub exported_ms: i64,
    pub keys: Vec<BundleKey>,
}

fn check_passphrase(p: &str) -> Result<()> {
    if p.chars().count() < MIN_PASSPHRASE_CHARS {
        bail!("the passphrase needs at least {MIN_PASSPHRASE_CHARS} characters");
    }
    if p.len() > MAX_PASSPHRASE_BYTES {
        bail!("the passphrase is too long");
    }
    Ok(())
}

fn derive(passphrase: &str, salt: &[u8], k: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    let params = argon2::Params::new(k.m_kib, k.t, k.p, Some(32))
        .map_err(|e| anyhow!("key bundle KDF parameters: {e}"))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut out[..])
        .map_err(|e| anyhow!("key bundle KDF: {e}"))?;
    Ok(out)
}

/// Seals a bundle with the passphrase (default KDF cost).
pub fn seal(bundle: &Bundle, passphrase: &str) -> Result<String> {
    seal_with(bundle, passphrase, DEFAULT_KDF)
}

pub(crate) fn seal_with(bundle: &Bundle, passphrase: &str, k: KdfParams) -> Result<String> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    check_passphrase(passphrase)?;
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut salt).map_err(|e| anyhow!("random: {e}"))?;
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("random: {e}"))?;
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.push(FORMAT_VERSION);
    header.push(KDF_ARGON2ID);
    header.extend_from_slice(&k.m_kib.to_be_bytes());
    header.extend_from_slice(&k.t.to_be_bytes());
    header.extend_from_slice(&k.p.to_be_bytes());
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce);
    debug_assert_eq!(header.len(), HEADER_LEN);
    let mut plain = Zeroizing::new(Vec::new());
    ciborium::ser::into_writer(bundle, &mut *plain).context("key bundle encoding")?;
    let key = derive(passphrase, &salt, k)?;
    let cipher = aes_gcm::Aes256Gcm::new((&*key).into());
    let ct = cipher
        .encrypt(
            aes_gcm::Nonce::from_slice(&nonce),
            Payload {
                msg: &plain,
                aad: &header,
            },
        )
        .map_err(|_| anyhow!("key bundle sealing failed"))?;
    header.extend_from_slice(&ct);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&header);
    let mut out = String::with_capacity(b64.len() + 100);
    out.push_str(BEGIN);
    out.push('\n');
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
        out.push('\n');
    }
    out.push_str(END);
    out.push('\n');
    Ok(out)
}

/// Opens a bundle. A wrong passphrase and a damaged bundle give the same
/// error (nothing tells them apart without the passphrase).
pub fn open(text: &str, passphrase: &str) -> Result<Bundle> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    if text.len() > MAX_BUNDLE_LEN {
        bail!("the key bundle is too large");
    }
    if passphrase.len() > MAX_PASSPHRASE_BYTES {
        bail!("the passphrase is too long");
    }
    let body = text
        .trim()
        .strip_prefix(BEGIN)
        .and_then(|t| t.trim_end().strip_suffix(END))
        .ok_or_else(|| anyhow!("not a TentaFlow S3 key bundle"))?;
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| anyhow!("the key bundle is not valid base64"))?;
    if raw.len() < HEADER_LEN + 16 || &raw[..6] != MAGIC {
        bail!("not a TentaFlow S3 key bundle");
    }
    if raw[6] != FORMAT_VERSION {
        bail!(
            "key bundle format {} is not supported (this node reads {FORMAT_VERSION})",
            raw[6]
        );
    }
    if raw[7] != KDF_ARGON2ID {
        bail!("key bundle KDF {} is not supported", raw[7]);
    }
    let u32_at = |i: usize| u32::from_be_bytes(raw[i..i + 4].try_into().expect("4 bytes"));
    let k = KdfParams {
        m_kib: u32_at(8),
        t: u32_at(12),
        p: u32_at(16),
    };
    if !(MIN_M_KIB..=MAX_M_KIB).contains(&k.m_kib)
        || !(1..=MAX_T).contains(&k.t)
        || !(1..=MAX_P).contains(&k.p)
    {
        bail!("key bundle KDF parameters out of range");
    }
    let (header, ct) = raw.split_at(HEADER_LEN);
    let key = derive(passphrase, &header[20..36], k)?;
    let cipher = aes_gcm::Aes256Gcm::new((&*key).into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                aes_gcm::Nonce::from_slice(&header[36..48]),
                Payload {
                    msg: ct,
                    aad: header,
                },
            )
            .map_err(|_| anyhow!("wrong passphrase or damaged key bundle"))?,
    );
    let bundle: Bundle =
        ciborium::de::from_reader(plain.as_slice()).context("key bundle contents")?;
    for k in &bundle.keys {
        valid_key(k)?;
    }
    Ok(bundle)
}

fn valid_key(k: &BundleKey) -> Result<()> {
    let ok_id = match k.kind.as_str() {
        KIND_KEK => {
            (1..=64).contains(&k.key_id.len())
                && k.key_id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        }
        KIND_STS => {
            k.key_id.len() == 4
                && k.key_id
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c))
        }
        _ => false,
    };
    if !ok_id || k.key.len() != 32 {
        bail!(
            "the key bundle holds an invalid key ({} {})",
            k.kind,
            k.key_id
        );
    }
    Ok(())
}

/// Exports every key of the instance as a bundle sealed with `passphrase`;
/// audit `s3.keys.export` with the key ids. Every key must open on this
/// node (export from a node where they do). Returns the bundle and the ids.
pub fn export(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    passphrase: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<(String, Vec<String>)> {
    check_passphrase(passphrase)?;
    let rows = repo::s3_instance_key_list(db, Some(instance_id))?;
    if rows.is_empty() {
        bail!("the instance has no keys yet");
    }
    let mut keys = Vec::with_capacity(rows.len());
    for row in &rows {
        let k = security::open_key(cipher, row).ok_or_else(|| {
            anyhow!(
                "{} key {} does not open on this node; export from a node where it does",
                row.kind,
                row.key_id
            )
        })?;
        keys.push(BundleKey::new(
            &row.kind,
            &row.key_id,
            row.created_at,
            row.retired_at,
            &k.0,
        ));
    }
    let ids: Vec<String> = keys
        .iter()
        .map(|k| format!("{}:{}", k.kind, k.key_id))
        .collect();
    let bundle = Bundle {
        instance_id: instance_id.to_string(),
        exported_ms: chrono::Utc::now().timestamp_millis(),
        keys,
    };
    let text = seal(&bundle, passphrase)?;
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        "s3.keys.export",
        Some(&format!("s3_instance:{instance_id}")),
        Some(&serde_json::json!({ "keys": ids, "format": FORMAT_VERSION }).to_string()),
        None,
        Some(node_id),
    )?;
    Ok((text, ids))
}

/// What an import did (key ids as `kind:id`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub source_instance_id: String,
    pub imported: Vec<String>,
    pub replaced: Vec<String>,
    pub already_present: Vec<String>,
}

/// Imports the keys of a bundle into `instance_id`, sealed with this node's
/// cipher; audit `s3.keys.import`. A key held here that opens is kept (a
/// different key under the same id refuses the whole import, nothing is
/// written); one that does not open here is replaced by the bundle's. A
/// bundle key never becomes the current key of a kind that already has one
/// here: it is stored retired (still read, its data keys re-wrapped).
pub fn import(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    text: &str,
    passphrase: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<ImportReport> {
    let bundle = open(text, passphrase)?;
    let held = repo::s3_instance_key_list(db, Some(instance_id))?;
    let now = chrono::Utc::now().timestamp_millis();
    let has_current = |kind: &str| {
        held.iter()
            .any(|r| r.kind == kind && r.retired_at.is_none())
    };
    let mut report = ImportReport {
        source_instance_id: bundle.instance_id.clone(),
        ..Default::default()
    };
    // Decide everything first: a conflict writes nothing.
    enum Step {
        Insert(repo::DbS3InstanceKey),
        Replace(repo::DbS3InstanceKey),
    }
    let mut steps = Vec::new();
    for k in &bundle.keys {
        let name = format!("{}:{}", k.kind, k.key_id);
        let bytes = k.bytes()?;
        let seal = |retired_at: Option<i64>| -> Result<repo::DbS3InstanceKey> {
            let hex = Zeroizing::new(hex::encode(&bytes[..]));
            Ok(repo::DbS3InstanceKey {
                instance_id: instance_id.to_string(),
                kind: k.kind.clone(),
                key_id: k.key_id.clone(),
                encrypted_key: cipher.encrypt_bound(
                    &hex,
                    &repo::instance_key_context(instance_id, &k.kind, &k.key_id),
                )?,
                created_at: k.created_at,
                retired_at,
            })
        };
        match held
            .iter()
            .find(|r| r.kind == k.kind && r.key_id == k.key_id)
        {
            Some(row) => match security::open_key(cipher, row) {
                Some(mine) if *mine.0 == *bytes => report.already_present.push(name),
                Some(_) => bail!("{name} is held here with other key bytes; nothing was imported"),
                None => {
                    steps.push(Step::Replace(seal(row.retired_at)?));
                    report.replaced.push(name);
                }
            },
            None => {
                let retired_at = match k.retired_at {
                    Some(at) => Some(at),
                    None if has_current(&k.kind) => Some(now),
                    None => None,
                };
                steps.push(Step::Insert(seal(retired_at)?));
                report.imported.push(name);
            }
        }
    }
    for step in &steps {
        match step {
            Step::Insert(row) => {
                repo::s3_instance_key_adopt(db, row)?;
            }
            Step::Replace(row) => {
                repo::s3_instance_key_replace_sealed(db, row)?;
            }
        }
    }
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        "s3.keys.import",
        Some(&format!("s3_instance:{instance_id}")),
        Some(
            &serde_json::json!({
                "source_instance": report.source_instance_id,
                "exported_ms": bundle.exported_ms,
                "imported": report.imported,
                "replaced": report.replaced,
                "already_present": report.already_present,
            })
            .to_string(),
        ),
        None,
        Some(node_id),
    )?;
    repo::bump_s3_generation();
    if let Some(run) = super::running(instance_id) {
        run.rewrap.notify_one();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: KdfParams = KdfParams {
        m_kib: MIN_M_KIB,
        t: 1,
        p: 1,
    };
    const PASS: &str = "correct horse battery";

    fn sample() -> Bundle {
        Bundle {
            instance_id: "s3-src".into(),
            exported_ms: 5,
            keys: vec![
                BundleKey::new(KIND_KEK, "kek-0011", 1, Some(2), &[1; 32]),
                BundleKey::new(KIND_KEK, "kek-0022", 2, None, &[2; 32]),
                BundleKey::new(KIND_STS, "AB23", 3, None, &[3; 32]),
            ],
        }
    }

    fn raw_of(text: &str) -> Vec<u8> {
        let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
        base64::engine::general_purpose::STANDARD
            .decode(body)
            .unwrap()
    }

    fn armor(raw: &[u8]) -> String {
        format!(
            "{BEGIN}\n{}\n{END}\n",
            base64::engine::general_purpose::STANDARD.encode(raw)
        )
    }

    /// Round trip; a wrong passphrase, a changed header or ciphertext, an
    /// unknown version and out-of-range KDF parameters are refused; no key
    /// bytes in `Debug` or in the sealed text.
    #[test]
    fn bundles_round_trip_and_refuse_tampering() {
        let text = seal_with(&sample(), PASS, FAST).unwrap();
        assert!(text.starts_with(BEGIN));
        let b = open(&text, PASS).unwrap();
        assert_eq!(b.instance_id, "s3-src");
        assert_eq!(b.keys.len(), 3);
        assert_eq!(*b.keys[1].bytes().unwrap(), [2; 32]);
        assert_eq!(b.keys[0].retired_at, Some(2));

        assert!(open(&text, "correct horse batterY").is_err());
        assert!(seal_with(&sample(), "short", FAST).is_err());

        let raw = raw_of(&text);
        // Memory cost raised in the header: still in range, but the tag
        // binds the header.
        let mut m = raw.clone();
        m[8..12].copy_from_slice(&(MIN_M_KIB * 2).to_be_bytes());
        assert!(open(&armor(&m), PASS).is_err());
        let mut c = raw.clone();
        let last = c.len() - 1;
        c[last] ^= 1;
        assert!(open(&armor(&c), PASS).is_err());
        let mut v = raw.clone();
        v[6] = 2;
        assert!(open(&armor(&v), PASS)
            .unwrap_err()
            .to_string()
            .contains("not supported"));
        // Out of range before the KDF runs (no 4 GiB allocation).
        let mut huge = raw.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(open(&armor(&huge), PASS)
            .unwrap_err()
            .to_string()
            .contains("out of range"));
        let mut cheap = raw;
        cheap[12..16].copy_from_slice(&0u32.to_be_bytes());
        assert!(open(&armor(&cheap), PASS).is_err());

        let shown = format!("{:?}", sample());
        assert!(!shown.contains("[1, 1, 1"), "{shown}");
        assert!(!text.contains(&base64::engine::general_purpose::STANDARD.encode([2u8; 32])));
    }

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    fn audit_rows(db: &DbPool, action: &str) -> Vec<String> {
        let conn = db.read().unwrap();
        let mut st = conn
            .prepare("SELECT COALESCE(details, '') FROM audit_log WHERE action = ?1")
            .unwrap();
        st.query_map([action], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// Export on one node, import on another (another cipher): the keys
    /// open there with the same bytes, a held key is kept, one that does not
    /// open is replaced, a bundle key never displaces the current one, and
    /// the audit rows name key ids only.
    #[test]
    fn export_and_import_move_the_keys_between_nodes() {
        let a = crate::crypto::SettingsCipher::new(&[1u8; 32]);
        let b = crate::crypto::SettingsCipher::new(&[2u8; 32]);
        let src = db();
        security::create_first(&src, &a, "s3-x", KIND_KEK).unwrap();
        security::create_first(&src, &a, "s3-x", KIND_STS).unwrap();
        let keys_a = security::load_keys(&src, &a, "s3-x").unwrap();
        assert!(export(&src, &a, "s3-x", "short", "root", "n1").is_err());
        let (text, ids) = export(&src, &a, "s3-x", PASS, "root", "n1").unwrap();
        assert_eq!(ids.len(), 2);
        let rows = audit_rows(&src, "s3.keys.export");
        assert_eq!(rows.len(), 1);
        for k in &keys_a {
            let hexed = hex::encode(&k.key.as_ref().unwrap().0[..]);
            assert!(!rows[0].contains(&hexed));
            assert!(rows[0].contains(&k.id));
        }

        // A fresh node: everything imported, current as on the source.
        let dst = db();
        let r = import(&dst, &b, "s3-x", &text, PASS, "root", "n2").unwrap();
        assert_eq!(r.imported.len(), 2);
        assert_eq!(r.source_instance_id, "s3-x");
        let keys_b = security::load_keys(&dst, &b, "s3-x").unwrap();
        for k in &keys_a {
            let got = keys_b.iter().find(|x| x.id == k.id).unwrap();
            assert_eq!(*got.key.as_ref().unwrap().0, *k.key.as_ref().unwrap().0);
            assert_eq!(got.retired_at, None);
        }
        // Again: already present.
        let again = import(&dst, &b, "s3-x", &text, PASS, "root", "n2").unwrap();
        assert_eq!(again.already_present.len(), 2);
        assert!(again.imported.is_empty());
        assert!(import(&dst, &b, "s3-x", &text, "wrong passphrase!", "root", "n2").is_err());

        // A node that already made its own KEK keeps it current; one whose
        // copy does not open gets the bundle's bytes.
        let third = db();
        security::create_first(&third, &b, "s3-x", KIND_KEK).unwrap();
        let own = security::current(&security::load_keys(&third, &b, "s3-x").unwrap(), KIND_KEK)
            .unwrap()
            .id
            .clone();
        let sts_id = keys_a
            .iter()
            .find(|k| k.kind == KIND_STS)
            .unwrap()
            .id
            .clone();
        let mut broken = repo::s3_instance_key_list(&src, Some("s3-x"))
            .unwrap()
            .into_iter()
            .find(|k| k.key_id == sts_id)
            .unwrap();
        broken.encrypted_key = a
            .encrypt_bound("00", &repo::instance_key_context("s3-x", KIND_STS, &sts_id))
            .unwrap();
        repo::s3_instance_key_adopt(&third, &broken).unwrap();
        let r = import(&third, &b, "s3-x", &text, PASS, "root", "n3").unwrap();
        assert_eq!(r.replaced, vec![format!("sts:{sts_id}")]);
        assert_eq!(r.imported.len(), 1);
        let keys_c = security::load_keys(&third, &b, "s3-x").unwrap();
        assert_eq!(security::current(&keys_c, KIND_KEK).unwrap().id, own);
        assert!(keys_c.iter().all(|k| k.key.is_some()));
        let imported_kek = keys_a.iter().find(|k| k.kind == KIND_KEK).unwrap();
        assert!(keys_c
            .iter()
            .find(|k| k.id == imported_kek.id)
            .unwrap()
            .retired_at
            .is_some());
        let rows = audit_rows(&third, "s3.keys.import");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("s3-x"));

        // Same id, other bytes: refused, nothing written.
        let fourth = db();
        let mut clash = repo::s3_instance_key_list(&src, Some("s3-x"))
            .unwrap()
            .into_iter()
            .find(|k| k.key_id == sts_id)
            .unwrap();
        clash.encrypted_key = b
            .encrypt_bound(
                &hex::encode([9u8; 32]),
                &repo::instance_key_context("s3-x", KIND_STS, &sts_id),
            )
            .unwrap();
        repo::s3_instance_key_adopt(&fourth, &clash).unwrap();
        assert!(import(&fourth, &b, "s3-x", &text, PASS, "root", "n4").is_err());
        assert_eq!(
            repo::s3_instance_key_list(&fourth, Some("s3-x"))
                .unwrap()
                .len(),
            1
        );
    }
}
