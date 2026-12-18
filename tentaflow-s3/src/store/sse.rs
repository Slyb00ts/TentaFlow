//! Server-side encryption (plan §7.6): the package format of an encrypted
//! segment file, data keys and how they are wrapped.
//!
//! Every version (SSE-S3 or SSE-C) gets a random 256-bit data key (DEK).
//! SSE-S3 wraps it with a key of the instance (KEK, `Platform::kek`), SSE-C
//! with a key derived from the customer's key, which is never stored: only a
//! keyed check value is (`key_check`), to answer a wrong key with an error
//! before any data is read.
//!
//! Segment file, format version 1 (durable: `tests::golden_*` pins it):
//!
//! ```text
//! header, 32 bytes:
//!   0..8   magic "TFS3SSE1"
//!   8      format version (1)
//!   9      log2 of the package size (16 = 64 KiB)
//!   10..12 zero
//!   12..16 part number, u32 big-endian (0 = not a multipart part)
//!   16..23 nonce prefix, 7 random bytes per segment
//!   23..32 zero
//! packages i = 0 .. n-1, n = max(1, ceil(P / 64 KiB)) for P plaintext bytes:
//!   AES-256-GCM(DEK, nonce_i, aad = header)(plaintext package i) || tag (16 bytes)
//!   nonce_i = prefix (7) || i as u32 big-endian (4) || last (1 byte: 1 when i = n-1)
//! file length = 32 + P + 16 n
//! ```
//!
//! The last-package flag in the nonce makes a file cut at a package boundary
//! fail authentication; the reader also checks the file length against the
//! recorded plaintext size before it reads, and the part number against the
//! version's part list, so parts cannot be swapped. A range read decrypts
//! only the packages it covers.

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Error, Result};

pub const MAGIC: &[u8; 8] = b"TFS3SSE1";
pub const FORMAT_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 32;
const PACKAGE_LOG2: u8 = 16;
pub const PACKAGE: usize = 1 << PACKAGE_LOG2;
pub const TAG_LEN: usize = 16;
const PREFIX_LEN: usize = 7;
/// Ciphertext and tag of one full package.
pub const SEALED_PACKAGE: usize = PACKAGE + TAG_LEN;
const WRAPPED_LEN: usize = 12 + 32 + TAG_LEN;

type HmacSha256 = Hmac<Sha256>;

/// How a version is encrypted. Stored as `versions.sse_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SseMode {
    /// SSE-S3: the DEK is wrapped by an instance KEK.
    S3,
    /// SSE-C: the DEK is wrapped by a key derived from the customer's key.
    Customer,
}

impl SseMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SseMode::S3 => "sse-s3",
            SseMode::Customer => "sse-c",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sse-s3" => Some(SseMode::S3),
            "sse-c" => Some(SseMode::Customer),
            _ => None,
        }
    }
}

/// Encryption of one version (or of a multipart upload in progress, without
/// `parts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseRecord {
    pub mode: SseMode,
    /// `nonce || AES-256-GCM(wrapping key, DEK) || tag`, 60 bytes.
    pub wrapped_dek: Vec<u8>,
    /// SSE-S3: id of the KEK that wrapped the DEK.
    pub kek_id: Option<String>,
    /// SSE-C: base64 HMAC-SHA256 check value of the customer's key, salted
    /// with the nonce of `wrapped_dek` (so two versions under one key do
    /// not show it, [`CustomerKey::key_check`]).
    pub key_check: Option<String>,
    /// Multipart objects: the upload's part number of each segment.
    #[serde(default)]
    pub parts: Option<Vec<u32>>,
}

/// A data key; zeroed on drop.
#[derive(Clone)]
pub struct Dek(Zeroizing<[u8; 32]>);

impl std::fmt::Debug for Dek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dek(..)")
    }
}

impl Dek {
    pub fn random() -> Result<Self> {
        let mut k = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut k[..]).map_err(|e| Error::Internal(format!("random source: {e}")))?;
        Ok(Self(k))
    }

    #[cfg(test)]
    pub(crate) fn from_bytes(b: [u8; 32]) -> Self {
        Self(Zeroizing::new(b))
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new((&*self.0).into())
    }

    /// The ETag of an SSE-C version or part: not the MD5 of the plaintext
    /// (AWS does not reveal it either), but stable for the version.
    pub fn customer_etag(&self, md5: &[u8; 16]) -> [u8; 16] {
        let mut m = <HmacSha256 as hmac::KeyInit>::new_from_slice(&self.0[..])
            .expect("HMAC accepts any key length");
        m.update(b"tentaflow-s3/sse-c/etag/v1|");
        m.update(md5);
        let full = m.finalize().into_bytes();
        let mut out = [0u8; 16];
        out.copy_from_slice(&full[..16]);
        out
    }
}

/// A 256-bit key of the instance (KEK) or of a customer, as given.
#[derive(Clone)]
pub struct KeyBytes(pub Zeroizing<[u8; 32]>);

impl std::fmt::Debug for KeyBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyBytes(..)")
    }
}

impl KeyBytes {
    pub fn new(b: [u8; 32]) -> Self {
        Self(Zeroizing::new(b))
    }
}

fn wrap_aad(mode: SseMode, bucket_id: &str, key_id: &str) -> Vec<u8> {
    format!("tentaflow-s3/dek/v1|{}|{bucket_id}|{key_id}", mode.as_str()).into_bytes()
}

fn seal_key(wrapping: &[u8; 32], dek: &Dek, aad: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| Error::Internal(format!("random source: {e}")))?;
    let mut buf = Zeroizing::new(*dek.0);
    let tag = Aes256Gcm::new(wrapping.into())
        .encrypt_in_place_detached(Nonce::from_slice(&nonce), aad, &mut buf[..])
        .map_err(|_| Error::Internal("data key wrap failed".into()))?;
    let mut out = Vec::with_capacity(WRAPPED_LEN);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buf[..]);
    out.extend_from_slice(&tag);
    Ok(out)
}

fn open_key(wrapping: &[u8; 32], wrapped: &[u8], aad: &[u8]) -> Option<Dek> {
    if wrapped.len() != WRAPPED_LEN {
        return None;
    }
    let mut buf = Zeroizing::new([0u8; 32]);
    buf.copy_from_slice(&wrapped[12..44]);
    Aes256Gcm::new(wrapping.into())
        .decrypt_in_place_detached(
            Nonce::from_slice(&wrapped[..12]),
            aad,
            &mut buf[..],
            Tag::from_slice(&wrapped[44..]),
        )
        .ok()?;
    Some(Dek(buf))
}

/// SSE-S3: the DEK wrapped by the KEK `kek_id`.
pub fn wrap_with_kek(kek: &KeyBytes, kek_id: &str, bucket_id: &str, dek: &Dek) -> Result<Vec<u8>> {
    seal_key(&kek.0, dek, &wrap_aad(SseMode::S3, bucket_id, kek_id))
}

/// SSE-S3: an unreadable wrapped key fails closed (no data is served).
pub fn unwrap_with_kek(
    kek: &KeyBytes,
    kek_id: &str,
    bucket_id: &str,
    wrapped: &[u8],
) -> Result<Dek> {
    open_key(&kek.0, wrapped, &wrap_aad(SseMode::S3, bucket_id, kek_id)).ok_or_else(|| {
        tracing::error!(kek_id, "s3: a data key does not open with its KEK");
        Error::Internal("the data key of the object cannot be opened".into())
    })
}

/// A customer key from the SSE-C headers.
#[derive(Clone)]
pub struct CustomerKey(KeyBytes);

impl std::fmt::Debug for CustomerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomerKey(..)")
    }
}

impl CustomerKey {
    /// Checks the three SSE-C headers (`algorithm`, `key`, `key-MD5`):
    /// AES256, a base64 256-bit key and its base64 MD5. `None` when none of
    /// them is present.
    pub fn from_headers(
        algorithm: Option<&str>,
        key: Option<&str>,
        key_md5: Option<&str>,
    ) -> Result<Option<Self>> {
        if algorithm.is_none() && key.is_none() && key_md5.is_none() {
            return Ok(None);
        }
        let bad = |m: &str| Error::InvalidArgument(m.to_string());
        match algorithm {
            Some("AES256") => {}
            Some(_) => {
                return Err(bad(
                    "The encryption algorithm specified is not valid; only AES256 is supported.",
                ))
            }
            None => {
                return Err(bad(
                    "Requests specifying Server Side Encryption with Customer provided keys must provide a valid encryption algorithm.",
                ))
            }
        }
        let key = key.ok_or_else(|| {
            bad("Requests specifying Server Side Encryption with Customer provided keys must provide an appropriate secret key.")
        })?;
        let raw = Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(key.trim())
                .map_err(|_| bad("The secret key provided is not valid base64."))?,
        );
        let raw: [u8; 32] = raw
            .as_slice()
            .try_into()
            .map_err(|_| bad("The secret key provided must be 256 bits long."))?;
        let md5 = key_md5.ok_or_else(|| {
            bad("Requests specifying Server Side Encryption with Customer provided keys must provide the client calculated MD5 of the secret key.")
        })?;
        use md5::{Digest as _, Md5};
        let want = base64::engine::general_purpose::STANDARD.encode(Md5::digest(raw));
        if md5.trim() != want {
            return Err(bad(
                "The calculated MD5 hash of the key did not match the hash that was provided.",
            ));
        }
        Ok(Some(Self(KeyBytes::new(raw))))
    }

    #[cfg(test)]
    pub(crate) fn from_bytes(b: [u8; 32]) -> Self {
        Self(KeyBytes::new(b))
    }

    fn derive(&self, label: &[u8], bucket_id: &str) -> [u8; 32] {
        let mut m = <HmacSha256 as hmac::KeyInit>::new_from_slice(&self.0 .0[..])
            .expect("HMAC accepts any key length");
        m.update(label);
        m.update(bucket_id.as_bytes());
        let mut out = [0u8; 32];
        out.copy_from_slice(&m.finalize().into_bytes());
        out
    }

    /// Check value stored with the version (never the key itself):
    /// `HMAC(key, "tentaflow-s3/sse-c/check/v2|" || bucket id || "|" ||
    /// salt)`, the salt being the 12-byte nonce that starts `wrapped_dek`,
    /// random per version and per upload. Equal check values therefore do
    /// not reveal which versions share a customer key.
    pub fn key_check(&self, bucket_id: &str, wrapped_dek: &[u8]) -> String {
        let salt = &wrapped_dek[..wrapped_dek.len().min(12)];
        let mut m = <HmacSha256 as hmac::KeyInit>::new_from_slice(&self.0 .0[..])
            .expect("HMAC accepts any key length");
        m.update(b"tentaflow-s3/sse-c/check/v2|");
        m.update(bucket_id.as_bytes());
        m.update(b"|");
        m.update(salt);
        base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes())
    }

    /// Base64 MD5 of the key, echoed in responses.
    pub fn key_md5(&self) -> String {
        use md5::{Digest as _, Md5};
        base64::engine::general_purpose::STANDARD.encode(Md5::digest(&self.0 .0[..]))
    }

    pub fn wrap(&self, bucket_id: &str, dek: &Dek) -> Result<Vec<u8>> {
        let kwk = Zeroizing::new(self.derive(b"tentaflow-s3/sse-c/kwk/v1|", bucket_id));
        seal_key(
            &kwk,
            dek,
            &wrap_aad(SseMode::Customer, bucket_id, "customer"),
        )
    }

    /// The DEK, when this is the key the version was written with.
    pub fn unwrap(&self, bucket_id: &str, rec: &SseRecord) -> Result<Dek> {
        // 400 like the reference implementation (s3-tests
        // test_encryption_sse_c_other_key), not a 403.
        let mismatch = || {
            Error::InvalidRequest(
                "The provided encryption key does not match the key the object was encrypted with."
                    .into(),
            )
        };
        let check = rec.key_check.as_deref().ok_or_else(mismatch)?;
        let mine = self.key_check(bucket_id, &rec.wrapped_dek);
        let same: bool = check.len() == mine.len()
            && check
                .bytes()
                .zip(mine.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if !same {
            return Err(mismatch());
        }
        let kwk = Zeroizing::new(self.derive(b"tentaflow-s3/sse-c/kwk/v1|", bucket_id));
        open_key(
            &kwk,
            &rec.wrapped_dek,
            &wrap_aad(SseMode::Customer, bucket_id, "customer"),
        )
        .ok_or_else(|| {
            tracing::error!("s3: an SSE-C data key does not open with a matching key");
            Error::Internal("the data key of the object cannot be opened".into())
        })
    }
}

/// Packages of a segment holding `plain` bytes.
pub fn packages(plain: u64) -> u64 {
    plain.div_ceil(PACKAGE as u64).max(1)
}

/// On-disk length of a segment holding `plain` bytes.
pub fn sealed_len(plain: u64) -> u64 {
    HEADER_LEN as u64 + plain + TAG_LEN as u64 * packages(plain)
}

fn nonce(prefix: &[u8; PREFIX_LEN], counter: u32, last: bool) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..PREFIX_LEN].copy_from_slice(prefix);
    n[PREFIX_LEN..PREFIX_LEN + 4].copy_from_slice(&counter.to_be_bytes());
    n[11] = last as u8;
    n
}

fn header(part: u32, prefix: &[u8; PREFIX_LEN]) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(MAGIC);
    h[8] = FORMAT_VERSION;
    h[9] = PACKAGE_LOG2;
    h[12..16].copy_from_slice(&part.to_be_bytes());
    h[16..23].copy_from_slice(prefix);
    h
}

/// Encrypts one segment as it streams: header first, then each package once
/// it is known not to be the last one, the last one in `finish`.
pub struct SegmentSealer {
    cipher: Aes256Gcm,
    header: [u8; HEADER_LEN],
    prefix: [u8; PREFIX_LEN],
    counter: u32,
    pending: Zeroizing<Vec<u8>>,
    started: bool,
}

impl SegmentSealer {
    pub fn new(dek: &Dek, part: u32) -> Result<Self> {
        let mut prefix = [0u8; PREFIX_LEN];
        getrandom::fill(&mut prefix).map_err(|e| Error::Internal(format!("random source: {e}")))?;
        Ok(Self::with_prefix(dek, part, prefix))
    }

    pub(crate) fn with_prefix(dek: &Dek, part: u32, prefix: [u8; PREFIX_LEN]) -> Self {
        Self {
            cipher: dek.cipher(),
            header: header(part, &prefix),
            prefix,
            counter: 0,
            pending: Zeroizing::new(Vec::with_capacity(PACKAGE)),
            started: false,
        }
    }

    fn start(&mut self, out: &mut Vec<u8>) {
        if !self.started {
            out.extend_from_slice(&self.header);
            self.started = true;
        }
    }

    fn seal_pending(&mut self, last: bool, out: &mut Vec<u8>) -> Result<()> {
        let at = out.len();
        out.extend_from_slice(&self.pending);
        let tag = self
            .cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce(&self.prefix, self.counter, last)),
                &self.header,
                &mut out[at..],
            )
            .map_err(|_| Error::Internal("package encryption failed".into()))?;
        out.extend_from_slice(&tag);
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| Error::Internal("segment too large to encrypt".into()))?;
        self.pending.clear();
        Ok(())
    }

    /// Appends the sealed form of `data` (as far as it is final) to `out`.
    pub fn update(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        self.start(out);
        while !data.is_empty() {
            if self.pending.len() == PACKAGE {
                // More plaintext follows, so this package is not the last.
                self.seal_pending(false, out)?;
            }
            let take = (PACKAGE - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        Ok(())
    }

    /// Seals the last package (possibly empty) into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<()> {
        self.start(out);
        self.seal_pending(true, out)
    }
}

/// Decrypts packages of one segment whose header was read and checked.
pub struct SegmentOpener {
    cipher: Aes256Gcm,
    header: [u8; HEADER_LEN],
    prefix: [u8; PREFIX_LEN],
    plain_len: u64,
    packages: u64,
}

impl SegmentOpener {
    /// Checks the header of a segment that should hold `plain_len` bytes of
    /// part `part`, in a file of `file_len` bytes.
    pub fn new(
        dek: &Dek,
        head: &[u8],
        part: u32,
        plain_len: u64,
        file_len: u64,
    ) -> std::io::Result<Self> {
        let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
        if file_len != sealed_len(plain_len) {
            tracing::error!(
                file_len,
                expected = sealed_len(plain_len),
                "s3: encrypted object data has the wrong length"
            );
            return Err(bad("encrypted object data is truncated or extended"));
        }
        if head.len() != HEADER_LEN
            || &head[..8] != MAGIC
            || head[8] != FORMAT_VERSION
            || head[9] != PACKAGE_LOG2
            || head[10..12] != [0, 0]
            || head[23..] != [0u8; 9]
        {
            return Err(bad("encrypted object data has an unknown header"));
        }
        if head[12..16] != part.to_be_bytes() {
            return Err(bad("encrypted segment belongs to another part"));
        }
        let mut header = [0u8; HEADER_LEN];
        header.copy_from_slice(head);
        let mut prefix = [0u8; PREFIX_LEN];
        prefix.copy_from_slice(&head[16..23]);
        Ok(Self {
            cipher: dek.cipher(),
            header,
            prefix,
            plain_len,
            packages: packages(plain_len),
        })
    }

    /// Packages `first..=last` covering plaintext `start..end` (end > start).
    pub fn span(start: u64, end: u64) -> (u64, u64) {
        (start / PACKAGE as u64, (end - 1) / PACKAGE as u64)
    }

    /// File offset and length of packages `first..=last`.
    pub fn file_range(&self, first: u64, last: u64) -> (u64, usize) {
        let off = HEADER_LEN as u64 + first * SEALED_PACKAGE as u64;
        let end_plain = ((last + 1) * PACKAGE as u64).min(self.plain_len);
        let len = end_plain - first * PACKAGE as u64 + (last - first + 1) * TAG_LEN as u64;
        (off, len as usize)
    }

    /// Decrypts packages `first..` read into `buf` (as given by `file_range`)
    /// in place; returns the plaintext length at the front of `buf`.
    pub fn open_in_place(&self, first: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut read = 0usize;
        let mut wrote = 0usize;
        let mut i = first;
        while read < buf.len() {
            if i >= self.packages {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "encrypted object data is longer than recorded",
                ));
            }
            let plain = if i + 1 == self.packages {
                (self.plain_len - i * PACKAGE as u64) as usize
            } else {
                PACKAGE
            };
            if buf.len() - read < plain + TAG_LEN {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "encrypted package is cut short",
                ));
            }
            let (body, rest) = buf[read..].split_at_mut(plain);
            let tag = Tag::clone_from_slice(&rest[..TAG_LEN]);
            let last = i + 1 == self.packages;
            self.cipher
                .decrypt_in_place_detached(
                    Nonce::from_slice(&nonce(
                        &self.prefix,
                        u32::try_from(i).map_err(|_| {
                            std::io::Error::new(std::io::ErrorKind::InvalidData, "package index")
                        })?,
                        last,
                    )),
                    &self.header,
                    body,
                    &tag,
                )
                .map_err(|_| {
                    tracing::error!(package = i, "s3: encrypted package fails authentication");
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "encrypted object data fails authentication",
                    )
                })?;
            buf.copy_within(read..read + plain, wrote);
            wrote += plain;
            read += plain + TAG_LEN;
            i += 1;
        }
        Ok(wrote)
    }
}

/// Decryption context of a read: the DEK and the part number of each segment.
#[derive(Clone)]
pub struct ReadKey {
    pub dek: Dek,
    /// Part number per segment; a single-part object has `[0]`.
    pub parts: Vec<u32>,
}

impl std::fmt::Debug for ReadKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadKey")
            .field("parts", &self.parts.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    fn seal_all(dek: &Dek, part: u32, prefix: [u8; 7], data: &[u8], step: usize) -> Vec<u8> {
        let mut s = SegmentSealer::with_prefix(dek, part, prefix);
        let mut out = Vec::new();
        for c in data.chunks(step.max(1)) {
            s.update(c, &mut out).unwrap();
        }
        s.finish(&mut out).unwrap();
        out
    }

    fn open_range(
        dek: &Dek,
        part: u32,
        file: &[u8],
        plain_len: u64,
        start: u64,
        end: u64,
    ) -> std::io::Result<Vec<u8>> {
        let o = SegmentOpener::new(dek, &file[..HEADER_LEN], part, plain_len, file.len() as u64)?;
        let (first, last) = SegmentOpener::span(start, end);
        let (off, len) = o.file_range(first, last);
        let mut buf = file[off as usize..off as usize + len].to_vec();
        let n = o.open_in_place(first, &mut buf)?;
        buf.truncate(n);
        let skip = (start - first * PACKAGE as u64) as usize;
        Ok(buf[skip..skip + (end - start) as usize].to_vec())
    }

    fn plaintext(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 + 7) as u8).collect()
    }

    /// The format is durable (plan §7.6, rule 10): these vectors were
    /// produced by an independent implementation (Python `cryptography`
    /// 44.0.0, AESGCM) from the format description above, so a change of
    /// the layout, the nonce or the AAD breaks this test, not old objects.
    #[test]
    fn golden_vectors_of_format_v1() {
        let dek = Dek::from_bytes([0x11; 32]);
        let prefix = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6];
        let cases: [(usize, u32, &str); 4] = [
            (0, 0, GOLDEN_EMPTY),
            (100, 0, GOLDEN_100),
            (PACKAGE, 3, GOLDEN_ONE_PACKAGE_PART3),
            (PACKAGE * 2 + 5, 0, GOLDEN_TWO_PACKAGES_AND_5),
        ];
        for (n, part, want) in cases {
            let data = plaintext(n);
            let sealed = seal_all(&dek, part, prefix, &data, 4096);
            assert_eq!(sealed.len() as u64, sealed_len(n as u64), "length of {n}");
            let got = hex::encode(sha2::Sha256::digest(&sealed));
            assert_eq!(got, want, "SHA-256 of the sealed segment of {n} bytes");
            // Chunking of the input does not change the output.
            assert_eq!(seal_all(&dek, part, prefix, &data, 1 << 20), sealed);
            if n > 0 {
                assert_eq!(
                    open_range(&dek, part, &sealed, n as u64, 0, n as u64).unwrap(),
                    data
                );
            }
        }
    }

    const GOLDEN_EMPTY: &str = "45971deb3745bbc81daf9f5b8b4e38ae2778fd4e154cfe21901eeb8470eafcc3";
    const GOLDEN_100: &str = "f6cd5939911b35e855c0e8d9b9e1e089360a42d9876703773f6c5c7fd83fba16";
    const GOLDEN_ONE_PACKAGE_PART3: &str =
        "ca97d5abba0d83bd9493f4de330b36986ea9ebd188abae822e752089fe6e1af2";
    const GOLDEN_TWO_PACKAGES_AND_5: &str =
        "fc8d87f9b360f85f265073c20be0e118185a2fafa04a37c8faa1ee6d1bdead34";

    /// Ranges inside one package, across package boundaries and at the end
    /// decrypt only the packages they cover and return exactly the bytes.
    #[test]
    fn ranged_reads_across_package_boundaries() {
        let dek = Dek::random().unwrap();
        let n = PACKAGE * 3 + 1234;
        let data = plaintext(n);
        let sealed = seal_all(&dek, 0, [1; 7], &data, 10_000);
        let p = PACKAGE as u64;
        for (s, e) in [
            (0, 1),
            (5, 100),
            (p - 1, p + 1),
            (p, 2 * p),
            (p - 10, 3 * p + 5),
            (3 * p, n as u64),
            (n as u64 - 1, n as u64),
            (0, n as u64),
        ] {
            let got = open_range(&dek, 0, &sealed, n as u64, s, e).unwrap();
            assert_eq!(got, &data[s as usize..e as usize], "range {s}..{e}");
        }
    }

    /// Cutting the file (also at a package boundary), flipping a bit, a
    /// wrong part number or a wrong key are all refused.
    #[test]
    fn truncation_tampering_and_wrong_part_are_detected() {
        let dek = Dek::random().unwrap();
        let n = PACKAGE * 2;
        let data = plaintext(n);
        let sealed = seal_all(&dek, 7, [2; 7], &data, 65536);
        assert!(open_range(&dek, 7, &sealed, n as u64, 0, n as u64).is_ok());
        // The file cut after the first package, recorded size adjusted to
        // match: the first package is not marked last, so it fails.
        let cut = &sealed[..HEADER_LEN + SEALED_PACKAGE];
        assert!(open_range(&dek, 7, cut, PACKAGE as u64, 0, PACKAGE as u64).is_err());
        // A shorter file than the recorded size is refused before reading.
        assert!(open_range(&dek, 7, &sealed[..sealed.len() - 1], n as u64, 0, 1).is_err());
        let mut flipped = sealed.clone();
        flipped[HEADER_LEN + 5] ^= 1;
        assert!(open_range(&dek, 7, &flipped, n as u64, 0, 10).is_err());
        let mut head = sealed.clone();
        head[20] ^= 1;
        assert!(open_range(&dek, 7, &head, n as u64, 0, 10).is_err());
        assert!(open_range(&dek, 8, &sealed, n as u64, 0, 10).is_err());
        assert!(open_range(&Dek::random().unwrap(), 7, &sealed, n as u64, 0, 10).is_err());
    }

    #[test]
    fn data_keys_wrap_and_customer_keys_check() {
        let dek = Dek::random().unwrap();
        let kek = KeyBytes::new([9; 32]);
        let w = wrap_with_kek(&kek, "k1", "b1", &dek).unwrap();
        assert_eq!(w.len(), WRAPPED_LEN);
        assert_eq!(*unwrap_with_kek(&kek, "k1", "b1", &w).unwrap().0, *dek.0);
        // Bound to the KEK id and the bucket.
        assert!(unwrap_with_kek(&kek, "k2", "b1", &w).is_err());
        assert!(unwrap_with_kek(&kek, "k1", "b2", &w).is_err());

        let key = "pO3upElrwuEXSoFwCfnZPdSsmt/xWeFa0N9KgDijwVs=";
        let md5 = "DWygnHRtgiJ77HCm+1rvHw==";
        let ck = CustomerKey::from_headers(Some("AES256"), Some(key), Some(md5))
            .unwrap()
            .unwrap();
        assert_eq!(ck.key_md5(), md5);
        assert!(CustomerKey::from_headers(
            Some("AES256"),
            Some(key),
            Some("AAAAAAAAAAAAAAAAAAAAAA==")
        )
        .is_err());
        assert!(CustomerKey::from_headers(Some("AES256"), Some(key), None).is_err());
        assert!(CustomerKey::from_headers(Some("AES256"), None, None).is_err());
        assert!(CustomerKey::from_headers(None, Some(key), Some(md5)).is_err());
        let wrapped = ck.wrap("b1", &dek).unwrap();
        let rec = SseRecord {
            mode: SseMode::Customer,
            key_check: Some(ck.key_check("b1", &wrapped)),
            wrapped_dek: wrapped,
            kek_id: None,
            parts: None,
        };
        assert_eq!(*ck.unwrap("b1", &rec).unwrap().0, *dek.0);
        // The check value is salted per wrapped key: two versions under the
        // same customer key do not share it (D4), and each still opens.
        let wrapped2 = ck.wrap("b1", &dek).unwrap();
        let rec2 = SseRecord {
            key_check: Some(ck.key_check("b1", &wrapped2)),
            wrapped_dek: wrapped2,
            ..rec.clone()
        };
        assert_ne!(rec.key_check, rec2.key_check);
        assert_eq!(*ck.unwrap("b1", &rec2).unwrap().0, *dek.0);
        // A check value moved to another version does not match there.
        let swapped = SseRecord {
            key_check: rec.key_check.clone(),
            ..rec2.clone()
        };
        assert!(matches!(
            ck.unwrap("b1", &swapped),
            Err(Error::InvalidRequest(_))
        ));
        let other = CustomerKey::from_bytes([3; 32]);
        assert!(matches!(
            other.unwrap("b1", &rec),
            Err(Error::InvalidRequest(_))
        ));
        // The stored record holds no form of the key.
        let stored = format!("{rec:?}");
        assert!(!stored.contains(key));
    }
}
