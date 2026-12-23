// =============================================================================
// File: audit/object_names.rs - the names of S3 objects for who may not read them
//
// The name of a file may hold what identifies a patient, so of the logs only an
// administrator reads it. Anybody else sees a mark: the same object always has
// the same one. It is keyed with the secret the nodes share, because a name with
// a number of a patient in it is easily guessed and a plain hash would confirm
// the guess. The kind of the file stays, when it is one of the known ones:
// "jan.kowalski" ends with a name, not with a kind.
// =============================================================================

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::crypto::SettingsCipher;
use crate::db::models::AuditLogEntry;
use crate::db::{repository, DbPool};

/// How the audit log names an object: `s3_object:<bucket>/<key>`.
pub const OBJECT_PREFIX: &str = "s3_object:";

const KINDS: &[&str] = &[
    "7z",
    "avro",
    "bai",
    "bam",
    "bcf",
    "bed",
    "bin",
    "bmp",
    "bz2",
    "crai",
    "cram",
    "csv",
    "czi",
    "db",
    "dcm",
    "doc",
    "docx",
    "fa",
    "fasta",
    "fastq",
    "fq",
    "gff",
    "gif",
    "gtf",
    "gz",
    "h5",
    "h5ad",
    "html",
    "jpeg",
    "jpg",
    "json",
    "jsonl",
    "log",
    "loom",
    "md",
    "mkv",
    "mov",
    "mp3",
    "mp4",
    "mrxs",
    "mtx",
    "mzml",
    "ndjson",
    "ndpi",
    "nii",
    "npy",
    "npz",
    "ods",
    "odt",
    "ogg",
    "onnx",
    "orc",
    "parquet",
    "pdf",
    "png",
    "ppt",
    "pptx",
    "rds",
    "rtf",
    "safetensors",
    "sam",
    "sql",
    "svg",
    "svs",
    "tar",
    "tif",
    "tiff",
    "tsv",
    "txt",
    "vcf",
    "wav",
    "webm",
    "webp",
    "xls",
    "xlsx",
    "xml",
    "yaml",
    "yml",
    "zip",
    "zst",
];

/// Of the details of an entry about an object, those that say nothing of what is in it.
const PLAIN_DETAILS: &[&str] = &[
    "access_key",
    "count",
    "expires_at_ms",
    "fields",
    "first_at",
    "last_at",
    "operation",
    "principal",
    "reason",
    "request",
    "session_key",
    "session_name",
    "version_id",
];

/// Marks for the names of objects.
pub struct ObjectMarks(Vec<u8>);

impl ObjectMarks {
    pub fn open(db: &DbPool, cipher: &SettingsCipher) -> anyhow::Result<Self> {
        Ok(Self(repository::get_or_create_api_key_pepper(db, cipher)?))
    }

    /// The mark of an object, with the kind of the file.
    pub fn of(&self, bucket: &str, key: &str) -> String {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC takes a key of any length");
        for part in ["log-object-name", bucket, key] {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part.as_bytes());
        }
        let mark = hex::encode(&mac.finalize().into_bytes()[..8]);
        format!("{mark}{}", kind_of(key))
    }

    /// An entry of the audit log without the name of the object and without
    /// details that may repeat it.
    pub fn hide(&self, entry: &mut AuditLogEntry) {
        let object = entry
            .resource
            .as_deref()
            .and_then(|r| r.strip_prefix(OBJECT_PREFIX));
        if object.is_none() && !entry.action.starts_with("s3.object.") {
            return;
        }
        if let Some(object) = object {
            let (bucket, key) = object.split_once('/').unwrap_or((object, ""));
            entry.resource = Some(format!("{OBJECT_PREFIX}{bucket}/{}", self.of(bucket, key)));
        }
        entry.details = entry.details.take().and_then(|details| {
            let mut details: serde_json::Map<_, _> = serde_json::from_str(&details).ok()?;
            details.retain(|name, _| PLAIN_DETAILS.contains(&name.as_str()));
            Some(serde_json::Value::Object(details).to_string())
        });
    }
}

/// `.csv`, `.fastq.gz`; empty for anything not known as a kind of file.
fn kind_of(key: &str) -> String {
    let file = key.rsplit('/').next().unwrap_or(key).to_ascii_lowercase();
    let mut kinds: Vec<&str> = file
        .rsplit('.')
        .take(2)
        .take_while(|part| KINDS.contains(part))
        .collect();
    // A name that is nothing but a kind ("csv") has none.
    if kinds.len() == file.split('.').count() {
        kinds.pop();
    }
    kinds.iter().rev().map(|kind| format!(".{kind}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_tells_objects_apart_and_nothing_else() {
        let (ours, theirs) = (ObjectMarks(vec![1; 32]), ObjectMarks(vec![2; 32]));
        let name = "wyniki/85010112345.csv";
        let mark = ours.of("badania", name);
        assert_eq!(mark, ours.of("badania", name));
        assert_ne!(mark, ours.of("badania", "wyniki/85010112346.csv"));
        assert_ne!(mark, ours.of("inne", name));
        // Without the key of the server nobody can check a guess.
        assert_ne!(mark, theirs.of("badania", name));
        assert!(mark.ends_with(".csv") && !mark.contains("850101"), "{mark}");
    }

    #[test]
    fn the_end_of_a_name_shows_only_when_it_is_a_kind_of_file() {
        for (key, kind) in [
            ("a/b.CSV", ".csv"),
            ("a/reads.fastq.gz", ".fastq.gz"),
            ("a/85010112345.gz", ".gz"),
            ("a/jan.kowalski", ""),
            ("a/plik.85010112345", ""),
            ("a.csv/plik", ""),
            ("csv", ""),
        ] {
            assert_eq!(kind_of(key), kind, "{key}");
        }
    }
}
