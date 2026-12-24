// =============================================================================
// Plik: crypto/mod.rs
// Opis: Modul szyfrowania sekretow AES-256-GCM z HKDF key derivation.
//       Zapewnia szyfrowanie/deszyfrowanie wartosci z automatyczna detekcja
//       zaszyfrowanych danych na podstawie prefixu "enc:".
// Przyklad: SecretsCipher::new(hex_key)?.encrypt("tajne_haslo")
// =============================================================================

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

/// Stala sol dla HKDF - zapobiega atakom z precomputed tables
const HKDF_SALT: &[u8] = b"tentaflow-v1";

/// Prefix zaszyfrowanych wartosci - jednoznaczna identyfikacja bez heurystyki
const ENCRYPTED_PREFIX: &str = "enc:";

/// Dekoduje 64-znakowy hex string na tablice 32 bajtow
fn decode_hex_32(hex_str: &str) -> anyhow::Result<[u8; 32]> {
    if hex_str.len() != 64 {
        anyhow::bail!(
            "Oczekiwano 64 znaki hex (32 bajty), otrzymano {}",
            hex_str.len()
        );
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex_str[i * 2..i * 2 + 2], 16)
            .map_err(|e| anyhow::anyhow!("Nieprawidłowy hex: {}", e))?;
    }
    Ok(out)
}

pub(crate) fn generate_signing_key() -> anyhow::Result<ed25519_dalek::SigningKey> {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut())
        .map_err(|error| anyhow::anyhow!("Nie udało się wylosować klucza Ed25519: {error}"))?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&seed))
}

/// Generuje losowy 32-bajtowy klucz jako hex string (VULN-025: OsRng zamiast thread_rng)
pub fn generate_master_key() -> String {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).expect("OS RNG fill_bytes");
    let mut hex = String::with_capacity(64);
    for b in &key {
        use std::fmt::Write;
        let _ = write!(hex, "{:02x}", b);
    }
    key.zeroize();
    hex
}

pub struct SecretsCipher {
    cipher: Aes256Gcm,
}

impl SecretsCipher {
    /// Tworzy nowy cipher z master key (hex string 64 znaki = 32 bajty)
    pub fn new(master_key_hex: &str) -> anyhow::Result<Self> {
        let master_key = Zeroizing::new(
            decode_hex_32(master_key_hex)
                .map_err(|e| anyhow::anyhow!("Nieprawidłowy master key hex: {}", e))?,
        );

        // HKDF-SHA256 key derivation z sol
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), master_key.as_ref());
        let mut derived_key = Zeroizing::new([0u8; 32]);
        hk.expand(b"tentaflow-secrets-v1", derived_key.as_mut())
            .map_err(|e| anyhow::anyhow!("HKDF expand error: {}", e))?;

        let cipher = Aes256Gcm::new_from_slice(derived_key.as_ref())
            .map_err(|e| anyhow::anyhow!("AES init error: {}", e))?;

        Ok(Self { cipher })
    }

    /// Szyfruje plaintext -> "enc:" + base64(nonce_12B || ciphertext || tag_16B)
    /// VULN-025: OsRng zamiast thread_rng dla materialu kryptograficznego
    pub fn encrypt(&self, plaintext: &str) -> anyhow::Result<String> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes).expect("OS RNG fill_bytes");
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = self
            .cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|e| anyhow::anyhow!("Błąd szyfrowania: {}", e))?;

        // nonce (12B) || ciphertext+tag
        let mut combined = Vec::with_capacity(12 + ciphertext.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);

        let mut result = String::with_capacity(4 + ((12 + ciphertext.len()) * 4 / 3 + 4));
        result.push_str(ENCRYPTED_PREFIX);
        B64.encode_string(&combined, &mut result);
        Ok(result)
    }

    /// Deszyfruje "enc:" + base64(nonce_12B || ciphertext || tag_16B) -> plaintext
    pub fn decrypt(&self, encrypted_value: &str) -> anyhow::Result<String> {
        let b64_part = encrypted_value
            .strip_prefix(ENCRYPTED_PREFIX)
            .unwrap_or(encrypted_value);

        let decoded = B64
            .decode(b64_part)
            .map_err(|e| anyhow::anyhow!("Nieprawidłowy base64: {}", e))?;

        if decoded.len() < 28 {
            anyhow::bail!("Zaszyfrowane dane za krótkie (min 28 bajtów)");
        }

        let (nonce_bytes, ciphertext) = decoded.split_at(12);
        let nonce = Nonce::from_slice(nonce_bytes);

        let plaintext_bytes = self
            .cipher
            .decrypt(nonce, ciphertext)
            .map_err(|e| anyhow::anyhow!("Błąd deszyfrowania: {}", e))?;

        match String::from_utf8(plaintext_bytes) {
            Ok(s) => Ok(s),
            Err(e) => {
                let mut bytes = e.into_bytes();
                bytes.zeroize();
                anyhow::bail!("Odszyfrowane dane nie są UTF-8")
            }
        }
    }

    /// Sprawdza czy wartosc jest zaszyfrowana na podstawie prefixu "enc:"
    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(ENCRYPTED_PREFIX)
    }

    /// Odszyfruj jesli zaszyfrowane, w przeciwnym razie zwroc oryginalna wartosc
    pub fn decrypt_if_encrypted<'a>(&self, value: &'a str) -> std::borrow::Cow<'a, str> {
        if value.is_empty() || value == "***" {
            return std::borrow::Cow::Borrowed(value);
        }
        if !Self::is_encrypted(value) {
            return std::borrow::Cow::Borrowed(value);
        }
        match self.decrypt(value) {
            Ok(plaintext) => std::borrow::Cow::Owned(plaintext),
            Err(e) => {
                tracing::warn!(
                    "Deszyfrowanie nie powiodlo sie dla wartosci z prefixem enc: - {}",
                    e
                );
                std::borrow::Cow::Borrowed(value)
            }
        }
    }
}

// =============================================================================
// SettingsCipher - szyfrowanie sekretow w tabeli settings
// Master key z pliku na dysku (~/.tentaflow/master.key)
// =============================================================================

const MASTER_KEY_PATH: &str = ".tentaflow/master.key";

/// Lista kluczy settings ktore MUSZA byc szyfrowane
const ENCRYPTED_SETTING_KEYS: &[&str] = &[
    "jwt_secret",
    "encryption_master_key",
    "node_private_key",
    "node_x25519_private_key",
    "ngc_api_key",
    "hf_token",
    "vision_bundle_api_key",
];

/// Okresla sciezke do master key - priorytet: custom_dir, TENTAFLOW_HOME,
/// (iOS) document_dir, home_dir, data_dir.
pub fn master_key_path(custom_dir: Option<&std::path::Path>) -> anyhow::Result<std::path::PathBuf> {
    if let Some(dir) = custom_dir {
        return Ok(dir.join("master.key"));
    }
    if let Ok(home) = std::env::var("TENTAFLOW_HOME") {
        return Ok(std::path::PathBuf::from(home).join("master.key"));
    }
    // iOS only: home_dir is the sandbox root and the app may write solely inside
    // Documents/. Everywhere else Documents is the folder cloud sync (iCloud
    // Drive, OneDrive) uploads, which is no place for the key to every secret.
    if cfg!(target_os = "ios") {
        if let Some(path) = documents_master_key_path() {
            return Ok(path);
        }
    }
    if let Some(home) = dirs::home_dir() {
        return Ok(home.join(MASTER_KEY_PATH));
    }
    if let Some(data) = dirs::data_dir() {
        return Ok(data.join("tentaflow").join("master.key"));
    }
    anyhow::bail!("Nie można określić katalogu na master key (brak home_dir i data_dir)")
}

fn documents_master_key_path() -> Option<std::path::PathBuf> {
    dirs::document_dir().map(|docs| docs.join("tentaflow-ai").join("master.key"))
}

/// One-time move of a master key out of the Documents folder, where every
/// platform used to keep it before that location was narrowed to iOS.
///
/// The Documents key is the one the installation has been encrypting with, so
/// it wins: a file already at `target` predates the Documents era and decrypts
/// nothing current. It is set aside under a dated name rather than deleted,
/// because a key is the one file nobody can regenerate.
fn move_master_key_out_of_documents(
    legacy: &std::path::Path,
    target: &std::path::Path,
) -> anyhow::Result<bool> {
    if legacy == target || !legacy.exists() {
        return Ok(false);
    }
    let key_hex = std::fs::read_to_string(legacy)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() {
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        let aside = target.with_file_name(format!("master.key.superseded-{stamp}"));
        std::fs::rename(target, &aside)?;
        tracing::warn!(
            "Master key at {} was superseded by the one from {}; kept as {}",
            target.display(),
            legacy.display(),
            aside.display()
        );
    }
    write_new_key_file(target, key_hex.trim())?;
    std::fs::remove_file(legacy)?;
    if let Some(dir) = legacy.parent() {
        // Only succeeds when the directory is empty - anything else the user
        // keeps there stays.
        let _ = std::fs::remove_dir(dir);
    }
    tracing::info!(
        "Master key moved from {} to {}",
        legacy.display(),
        target.display()
    );
    Ok(true)
}

/// Creates the key file with owner-only access from the first byte: a plain
/// write followed by chmod leaves it world-readable for an instant, and for
/// good if the chmod fails.
pub(crate) fn write_new_key_file(path: &std::path::Path, key_hex: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(key_hex.as_bytes())?;
        file.sync_all()?;
    }

    #[cfg(not(unix))]
    std::fs::write(path, key_hex)?;

    #[cfg(windows)]
    restrict_file_acl_windows(path);

    Ok(())
}

/// Laduje master key z pliku lub generuje nowy
/// custom_dir: opcjonalny katalog (mobile/desktop podaja swoj data_dir)
pub fn load_or_create_master_key_in(
    custom_dir: Option<&std::path::Path>,
) -> anyhow::Result<[u8; 32]> {
    let key_path = master_key_path(custom_dir)?;

    let uses_default_location = custom_dir.is_none() && std::env::var("TENTAFLOW_HOME").is_err();
    if uses_default_location && !cfg!(target_os = "ios") {
        if let Some(legacy) = documents_master_key_path() {
            move_master_key_out_of_documents(&legacy, &key_path)?;
        }
    }

    if key_path.exists() {
        let key_hex = std::fs::read_to_string(&key_path)?;
        let trimmed = key_hex.trim();
        if trimmed.len() != 64 {
            anyhow::bail!(
                "Master key ma nieprawidłową długość: {} znaków hex (oczekiwano 64)",
                trimmed.len()
            );
        }
        let mut key = [0u8; 32];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16)
                .map_err(|e| anyhow::anyhow!("Nieprawidłowy hex w master key: {}", e))?;
        }
        Ok(key)
    } else {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).expect("OS RNG fill_bytes");

        if let Some(parent) = key_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let hex_str = key.iter().map(|b| format!("{:02x}", b)).collect::<String>();
        write_new_key_file(&key_path, &hex_str)?;

        tracing::info!("Wygenerowano nowy master key: {}", key_path.display());
        Ok(key)
    }
}

/// Wrapper do backward compat - uzywa domyslnego katalogu
pub fn load_or_create_master_key() -> anyhow::Result<[u8; 32]> {
    load_or_create_master_key_in(None)
}

/// Windows: ogranicza ACL pliku do tylko biezacego uzytkownika
#[cfg(windows)]
fn restrict_file_acl_windows(path: &std::path::Path) {
    use std::process::Command;
    let path_str = path.to_string_lossy();
    let username = std::env::var("USERNAME").unwrap_or_else(|_| "CURRENT_USER".to_string());
    let _ = Command::new("icacls")
        .args([
            &*path_str,
            "/inheritance:r",
            "/grant:r",
            &format!("{}:F", username),
        ])
        .output();
}

pub struct SettingsCipher {
    cipher: Aes256Gcm,
}

impl SettingsCipher {
    /// Tworzy cipher z master key (32 bajty z pliku na dysku).
    /// Derywuje oddzielny klucz AES-256 przez HKDF-SHA256.
    pub fn new(master_key: &[u8; 32]) -> Self {
        let hk = Hkdf::<Sha256>::new(Some(b"tentaflow-settings-v1"), master_key);
        let mut derived = Zeroizing::new([0u8; 32]);
        hk.expand(b"settings-encryption", derived.as_mut())
            .expect("HKDF expand");

        Self {
            cipher: Aes256Gcm::new_from_slice(derived.as_ref()).expect("AES key"),
        }
    }

    /// Czy ten klucz settings powinien byc szyfrowany. The name match is
    /// deliberately broad: encrypting a value that did not need it costs
    /// nothing, while a missed secret sits in the database in plaintext.
    pub fn should_encrypt(key: &str) -> bool {
        const SECRET_NAME_PARTS: &[&str] = &[
            "_key",
            "_secret",
            "_token",
            "_password",
            "api_key",
            "pepper",
            "credential",
            "passphrase",
            "private",
        ];
        ENCRYPTED_SETTING_KEYS.contains(&key)
            || SECRET_NAME_PARTS.iter().any(|part| key.contains(part))
    }

    /// Whether a stored value is a ciphertext, bound to its row or not.
    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(ENCRYPTED_PREFIX) || value.starts_with(BOUND_PREFIX)
    }

    /// Szyfruj wartosc. Zwraca "enc:base64(nonce||ciphertext)"
    pub fn encrypt(&self, plaintext: &str) -> anyhow::Result<String> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes).expect("OS RNG fill_bytes");
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = self
            .cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|e| anyhow::anyhow!("Błąd szyfrowania: {}", e))?;

        let mut combined = Vec::with_capacity(12 + ciphertext.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);

        let mut result = String::with_capacity(4 + ((12 + ciphertext.len()) * 4 / 3 + 4));
        result.push_str(ENCRYPTED_PREFIX);
        B64.encode_string(&combined, &mut result);
        Ok(result)
    }

    /// Deszyfruj wartosc. Akceptuje "enc:..." lub plaintext (backward compat dla migracji)
    pub fn decrypt(&self, stored: &str) -> anyhow::Result<String> {
        if !stored.starts_with(ENCRYPTED_PREFIX) {
            return Ok(stored.to_string());
        }

        let encoded = &stored[4..];
        let combined = B64
            .decode(encoded)
            .map_err(|e| anyhow::anyhow!("Nieprawidłowy base64: {}", e))?;

        if combined.len() < 28 {
            anyhow::bail!("Zaszyfrowana wartość za krótka (min 28 bajtów)");
        }

        let (nonce_bytes, ciphertext) = combined.split_at(12);
        let nonce = Nonce::from_slice(nonce_bytes);

        let plaintext_bytes = self
            .cipher
            .decrypt(nonce, ciphertext)
            .map_err(|e| anyhow::anyhow!("Błąd deszyfrowania: {}", e))?;

        Ok(String::from_utf8(plaintext_bytes)?)
    }

    /// Encrypts a value BOUND to the row it belongs to.
    ///
    /// AES-GCM authenticates the ciphertext, not its location: a ciphertext
    /// stays valid wherever it is pasted. Anyone with write access to the
    /// database - and no master key at all - could therefore move a row and
    /// have it decrypt somewhere it was never meant to be used. `context` is
    /// passed as additional authenticated data, so the row's own identity is
    /// part of what the tag covers and a moved row fails to decrypt.
    pub fn encrypt_bound(&self, plaintext: &str, context: &[u8]) -> anyhow::Result<String> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes).expect("OS RNG fill_bytes");
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = self
            .cipher
            .encrypt(
                nonce,
                aes_gcm::aead::Payload {
                    msg: plaintext.as_bytes(),
                    aad: context,
                },
            )
            .map_err(|e| anyhow::anyhow!("Błąd szyfrowania: {}", e))?;

        let mut combined = Vec::with_capacity(12 + ciphertext.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);

        let mut result = String::with_capacity(BOUND_PREFIX.len() + combined.len() * 4 / 3 + 4);
        result.push_str(BOUND_PREFIX);
        B64.encode_string(&combined, &mut result);
        Ok(result)
    }

    /// Decrypts a value written by `encrypt_bound`, or one written before
    /// binding existed. `bound == false` says the caller is holding a value
    /// that is still relocatable and should be rewritten.
    pub fn decrypt_bound(&self, stored: &str, context: &[u8]) -> anyhow::Result<BoundPlaintext> {
        let (encoded, aad) = match stored.strip_prefix(BOUND_PREFIX) {
            Some(encoded) => (encoded, context),
            None => (
                stored
                    .strip_prefix(ENCRYPTED_PREFIX)
                    .ok_or_else(|| anyhow::anyhow!("Wartość nie jest zaszyfrowana"))?,
                &[][..],
            ),
        };
        let bound = stored.starts_with(BOUND_PREFIX);

        let combined = B64
            .decode(encoded)
            .map_err(|e| anyhow::anyhow!("Nieprawidłowy base64: {}", e))?;
        if combined.len() < 28 {
            anyhow::bail!("Zaszyfrowana wartość za krótka (min 28 bajtów)");
        }
        let (nonce_bytes, ciphertext) = combined.split_at(12);
        let nonce = Nonce::from_slice(nonce_bytes);

        let plaintext_bytes = self
            .cipher
            .decrypt(
                nonce,
                aes_gcm::aead::Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|e| anyhow::anyhow!("Błąd deszyfrowania: {}", e))?;

        Ok(BoundPlaintext {
            value: String::from_utf8(plaintext_bytes)?,
            bound,
        })
    }
}

/// Prefix of a ciphertext bound to its row identity. A distinct prefix is what
/// lets a reader tell a bound value from a legacy one without trying both.
const BOUND_PREFIX: &str = "encb:";

/// A decrypted value plus whether it was bound to its location.
pub struct BoundPlaintext {
    pub value: String,
    pub bound: bool,
}

/// Migruje istniejace plaintext sekrety do zaszyfrowanej formy
pub fn migrate_plaintext_secrets(
    pool: &crate::db::DbPool,
    cipher: &SettingsCipher,
) -> anyhow::Result<u32> {
    let mut migrated = 0;
    for key in ENCRYPTED_SETTING_KEYS {
        if let Some(val) = crate::db::repository::get_setting(pool, key)? {
            if !val.is_empty() && !val.starts_with(ENCRYPTED_PREFIX) {
                let encrypted = cipher.encrypt(&val)?;
                crate::db::repository::set_setting(pool, key, &encrypted)?;
                migrated += 1;
                tracing::info!("Zaszyfrowano setting: {}", key);
            }
        }
    }
    Ok(migrated)
}

/// Hashuje haslo uzytkownika algorytmem argon2 (PHC string format)
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    use argon2::{
        password_hash::{rand_core::OsRng, SaltString},
        Argon2, PasswordHasher,
    };

    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("Błąd hashowania hasła: {}", e))?;
    Ok(hash.to_string())
}

/// Weryfikuje haslo uzytkownika z zapisanym hashem argon2
pub fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::{Argon2, PasswordHash, PasswordVerifier};

    let Ok(parsed_hash) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed_hash)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_cipher_encrypt_decrypt_roundtrip() {
        let key = [42u8; 32];
        let cipher = SettingsCipher::new(&key);

        let plaintext = "super-tajny-klucz-jwt-12345";
        let encrypted = cipher.encrypt(plaintext).unwrap();

        assert!(encrypted.starts_with("enc:"));
        assert_ne!(encrypted, plaintext);

        let decrypted = cipher.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }
}
