//! Checksums computed while an object streams to disk: MD5 for the ETag and
//! one of the S3 additional checksums (`x-amz-checksum-*`).
//!
//! CRC values are stored as big-endian bytes and travel base64-encoded, as
//! AWS does. Multipart objects get either a `FULL_OBJECT` checksum (CRC
//! families only, combined from part CRCs without re-reading data) or a
//! `COMPOSITE` one (the checksum of the concatenated part checksums, `-N`).

use base64::Engine as _;
use crc_fast::CrcAlgorithm;
use md5::{Digest as _, Md5};

/// Additional checksum algorithms of the S3 API that the engine verifies and stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChecksumAlgorithm {
    Crc32,
    Crc32c,
    Crc64Nvme,
    Sha1,
    Sha256,
}

impl ChecksumAlgorithm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Crc32c => "CRC32C",
            Self::Crc64Nvme => "CRC64NVME",
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_uppercase().as_str() {
            "CRC32" => Self::Crc32,
            "CRC32C" => Self::Crc32c,
            "CRC64NVME" => Self::Crc64Nvme,
            "SHA1" => Self::Sha1,
            "SHA256" => Self::Sha256,
            _ => return None,
        })
    }

    /// Name of the request/response header carrying this checksum.
    pub fn header_name(self) -> &'static str {
        match self {
            Self::Crc32 => "x-amz-checksum-crc32",
            Self::Crc32c => "x-amz-checksum-crc32c",
            Self::Crc64Nvme => "x-amz-checksum-crc64nvme",
            Self::Sha1 => "x-amz-checksum-sha1",
            Self::Sha256 => "x-amz-checksum-sha256",
        }
    }

    pub fn raw_len(self) -> usize {
        match self {
            Self::Crc32 | Self::Crc32c => 4,
            Self::Crc64Nvme => 8,
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }

    pub fn is_crc(self) -> bool {
        matches!(self, Self::Crc32 | Self::Crc32c | Self::Crc64Nvme)
    }

    /// Hashing cost relative to MD5: SHA families run in their own task,
    /// CRCs are cheap enough to run on the write thread.
    pub fn is_expensive(self) -> bool {
        !self.is_crc()
    }

    fn crc(self) -> Option<CrcAlgorithm> {
        match self {
            Self::Crc32 => Some(CrcAlgorithm::Crc32IsoHdlc),
            Self::Crc32c => Some(CrcAlgorithm::Crc32Iscsi),
            Self::Crc64Nvme => Some(CrcAlgorithm::Crc64Nvme),
            _ => None,
        }
    }

    /// Multipart checksum type AWS applies when the client names only the algorithm.
    pub fn default_multipart_type(self) -> ChecksumType {
        if self == Self::Crc64Nvme {
            ChecksumType::FullObject
        } else {
            ChecksumType::Composite
        }
    }

    pub fn supports(self, ty: ChecksumType) -> bool {
        match ty {
            ChecksumType::FullObject => self.is_crc(),
            ChecksumType::Composite => self != Self::Crc64Nvme,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChecksumType {
    FullObject,
    Composite,
}

impl ChecksumType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FullObject => "FULL_OBJECT",
            Self::Composite => "COMPOSITE",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "FULL_OBJECT" => Some(Self::FullObject),
            "COMPOSITE" => Some(Self::Composite),
            _ => None,
        }
    }
}

/// Incremental hasher for one additional checksum.
pub enum Hasher {
    Crc(ChecksumAlgorithm, crc_fast::Digest),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
}

impl Hasher {
    pub fn new(alg: ChecksumAlgorithm) -> Self {
        match alg.crc() {
            Some(c) => Self::Crc(alg, crc_fast::Digest::new(c)),
            None if alg == ChecksumAlgorithm::Sha1 => Self::Sha1(sha1::Sha1::new()),
            None => Self::Sha256(sha2::Sha256::new()),
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        match self {
            Self::Crc(_, d) => d.update(data),
            Self::Sha1(h) => sha1::Digest::update(h, data),
            Self::Sha256(h) => sha2::Digest::update(h, data),
        }
    }

    /// Raw checksum bytes (CRCs big-endian).
    pub fn finalize(self) -> Vec<u8> {
        match self {
            Self::Crc(alg, d) => crc_to_raw(alg, d.finalize()),
            Self::Sha1(h) => sha1::Digest::finalize(h).to_vec(),
            Self::Sha256(h) => sha2::Digest::finalize(h).to_vec(),
        }
    }
}

fn crc_to_raw(alg: ChecksumAlgorithm, v: u64) -> Vec<u8> {
    if alg == ChecksumAlgorithm::Crc64Nvme {
        v.to_be_bytes().to_vec()
    } else {
        (v as u32).to_be_bytes().to_vec()
    }
}

fn raw_to_crc(raw: &[u8]) -> Option<u64> {
    match raw.len() {
        4 => Some(u32::from_be_bytes(raw.try_into().ok()?) as u64),
        8 => Some(u64::from_be_bytes(raw.try_into().ok()?)),
        _ => None,
    }
}

/// CRC of `a || b` from CRC(a), CRC(b) and len(b), without the data.
pub fn crc_combine(alg: ChecksumAlgorithm, a: &[u8], b: &[u8], len_b: u64) -> Option<Vec<u8>> {
    let c = alg.crc()?;
    let v = crc_fast::checksum_combine(c, raw_to_crc(a)?, raw_to_crc(b)?, len_b);
    Some(crc_to_raw(alg, v))
}

/// Checksum over the concatenated raw part checksums (`COMPOSITE` multipart type).
pub fn composite(alg: ChecksumAlgorithm, parts: &[Vec<u8>]) -> Vec<u8> {
    let mut h = Hasher::new(alg);
    for p in parts {
        h.update(p);
    }
    h.finalize()
}

pub fn b64(raw: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(raw)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .ok()
}

/// Multipart ETag: MD5 of the concatenated binary part MD5s, suffixed `-N`.
pub fn multipart_etag(part_md5s: &[[u8; 16]]) -> String {
    let mut h = Md5::new();
    for m in part_md5s {
        h.update(m);
    }
    format!("{}-{}", hex::encode(h.finalize()), part_md5s.len())
}

pub fn md5_hex(m: &[u8; 16]) -> String {
    hex::encode(m)
}
