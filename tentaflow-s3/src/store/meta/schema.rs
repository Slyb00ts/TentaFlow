//! Migration ladder of a bucket database (`.tfs3/meta/<bucket_id>.db`).
//!
//! Step `i` (0-based) upgrades `user_version` `i` to `i + 1`. Steps are only
//! ever appended. A database newer than the code is refused instead of being
//! read with the wrong schema.

use rusqlite::Connection;

use crate::error::{Error, Result};

pub const MIGRATIONS: &[&str] = &[
    // v1: plan §6.3. Additions over the plan: `versions_data` (sweeper lookup
    // by data file), `uploads.state` (complete in progress), `stats.last_seq`.
    r#"
    CREATE TABLE versions (
      key              TEXT NOT NULL COLLATE BINARY,
      seq              INTEGER NOT NULL,
      version_id       TEXT NOT NULL,
      is_latest        INTEGER NOT NULL,
      is_delete_marker INTEGER NOT NULL,
      size             INTEGER NOT NULL,
      etag             TEXT,
      last_modified_ms INTEGER NOT NULL,
      data_id          TEXT,
      segments         BLOB,
      content_type TEXT, content_encoding TEXT, content_disposition TEXT, content_language TEXT,
      cache_control TEXT, expires TEXT,
      user_meta        BLOB,
      tags             BLOB,
      checksum_alg TEXT, checksum_type TEXT, checksum_value TEXT,
      sse_mode TEXT, sse_wrapped_dek BLOB, sse_kek_id TEXT, sse_c_key_hmac TEXT,
      lock_mode TEXT, lock_until_ms INTEGER, legal_hold INTEGER NOT NULL DEFAULT 0,
      noncurrent_since_ms INTEGER,
      storage_class    TEXT,
      PRIMARY KEY (key, seq)
    ) WITHOUT ROWID;
    CREATE UNIQUE INDEX versions_vid ON versions(key, version_id);
    CREATE INDEX versions_noncurrent ON versions(noncurrent_since_ms) WHERE noncurrent_since_ms IS NOT NULL;
    CREATE INDEX versions_data ON versions(data_id) WHERE data_id IS NOT NULL;
    CREATE TABLE current (
      key TEXT PRIMARY KEY COLLATE BINARY,
      seq INTEGER NOT NULL,
      size INTEGER NOT NULL,
      etag TEXT,
      last_modified_ms INTEGER NOT NULL,
      storage_class TEXT
    ) WITHOUT ROWID;
    CREATE INDEX current_mtime ON current(last_modified_ms);
    CREATE TABLE uploads (
      upload_id TEXT PRIMARY KEY,
      key TEXT NOT NULL COLLATE BINARY,
      initiated_ms INTEGER NOT NULL,
      meta BLOB,
      checksum_alg TEXT,
      checksum_type TEXT,
      sse BLOB,
      lock BLOB,
      state INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX uploads_key ON uploads(key, initiated_ms);
    CREATE TABLE parts (
      upload_id TEXT NOT NULL,
      part_number INTEGER NOT NULL,
      size INTEGER NOT NULL,
      etag TEXT NOT NULL,
      checksum_value TEXT,
      tmp_path TEXT NOT NULL,
      uploaded_ms INTEGER NOT NULL,
      PRIMARY KEY (upload_id, part_number)
    ) WITHOUT ROWID;
    CREATE TABLE stats (
      id INTEGER PRIMARY KEY CHECK (id = 1),
      objects INTEGER NOT NULL,
      bytes INTEGER NOT NULL,
      versions INTEGER NOT NULL,
      version_bytes INTEGER NOT NULL,
      mpu_bytes INTEGER NOT NULL,
      last_seq INTEGER NOT NULL
    );
    INSERT INTO stats VALUES (1, 0, 0, 0, 0, 0, 0);
    CREATE TABLE oplog (seq INTEGER PRIMARY KEY, op BLOB NOT NULL);
    "#,
    // v2 (S3-3): checksums of the parts of a multipart object, in part order,
    // for GET/HEAD `partNumber` and GetObjectAttributes.
    r#"
    ALTER TABLE versions ADD COLUMN part_checksums BLOB;
    "#,
    // v3 (S3-4): bucket settings next to the versions they govern (versioning
    // state, Object Lock with its default retention as JSON, bucket tags as
    // CBOR), tags requested by a multipart upload.
    r#"
    CREATE TABLE bucket_config (
      id                INTEGER PRIMARY KEY CHECK (id = 1),
      versioning        TEXT NOT NULL DEFAULT 'off',
      object_lock       INTEGER NOT NULL DEFAULT 0,
      default_retention TEXT,
      tags              BLOB
    );
    INSERT INTO bucket_config (id) VALUES (1);
    ALTER TABLE uploads ADD COLUMN tags BLOB;
    "#,
    // v4 (S3-5): lifecycle, CORS and event settings as JSON; the outbox of
    // object events, written in the transaction of the change it reports;
    // uploads by age for the lifecycle's abort of incomplete uploads.
    r#"
    ALTER TABLE bucket_config ADD COLUMN lifecycle TEXT;
    ALTER TABLE bucket_config ADD COLUMN cors TEXT;
    ALTER TABLE bucket_config ADD COLUMN events TEXT;
    CREATE TABLE events (
      seq        INTEGER PRIMARY KEY AUTOINCREMENT,
      time_ms    INTEGER NOT NULL,
      kind       TEXT NOT NULL,
      key        TEXT NOT NULL,
      version_id TEXT,
      size       INTEGER NOT NULL,
      etag       TEXT,
      actor      TEXT
    );
    CREATE INDEX uploads_initiated ON uploads(initiated_ms);
    "#,
    // v5 (S3-6): upload part numbers of the encrypted segments of a version
    // (the other SSE columns exist since v1); the bucket's default
    // encryption, policy (the document as given) and Public Access Block as
    // text; the versions of a KEK for its re-wrap after a rotation.
    r#"
    ALTER TABLE versions ADD COLUMN sse_parts BLOB;
    ALTER TABLE bucket_config ADD COLUMN encryption TEXT;
    ALTER TABLE bucket_config ADD COLUMN policy TEXT;
    ALTER TABLE bucket_config ADD COLUMN public_access_block TEXT;
    CREATE INDEX versions_kek ON versions(sse_kek_id) WHERE sse_kek_id IS NOT NULL;
    "#,
    // v6 (S3-6 fixes): the bucket's own registration (name, owner, creation
    // time as JSON), so a bucket found on a volume without its registration
    // can be registered again under the same id (owner decision P12); the
    // ids the principals of the policy were bound to (audit N9); the outbox
    // of main audit entries, written in the transaction of the change they
    // record and delivered to the host's audit log afterwards (D12, P11).
    r#"
    CREATE TABLE identity (
      id     INTEGER PRIMARY KEY CHECK (id = 1),
      record TEXT NOT NULL
    );
    ALTER TABLE bucket_config ADD COLUMN policy_principals TEXT;
    CREATE TABLE audit_outbox (
      seq     INTEGER PRIMARY KEY AUTOINCREMENT,
      time_ms INTEGER NOT NULL,
      event   TEXT NOT NULL
    );
    "#,
    // v7 (S3-7): who deleted an object, on its delete marker
    // (`Principal::owner_id`; the lifecycle leaves none).
    r#"
    ALTER TABLE versions ADD COLUMN deleted_by TEXT;
    "#,
    // v8 (S3-7): who wrote a version, also one that is no delete marker.
    r#"
    ALTER TABLE versions RENAME COLUMN deleted_by TO written_by;
    "#,
    // v9: the object a version belongs to, for the host's register of
    // documents: the data id of the object's first write, handed on by every
    // overwrite, so an overwrite differs from a deletion followed by a new
    // object of that name. A version written before has none and counts as
    // the first write of its object. NULL on a delete marker.
    r#"
    ALTER TABLE versions ADD COLUMN object_id TEXT;
    "#,
    // v10: what a file is by its content (`kind::Class`: the kind or
    // 'unrecognised' with the doubt as JSON, and how it is packed) and its
    // SHA-256 in hex. NULL in `kind`: nobody has looked at the file, which is
    // what the index finds.
    r#"
    ALTER TABLE versions ADD COLUMN kind TEXT;
    ALTER TABLE versions ADD COLUMN packing TEXT;
    ALTER TABLE versions ADD COLUMN doubt TEXT;
    ALTER TABLE versions ADD COLUMN sha256 TEXT;
    CREATE INDEX versions_unseen ON versions(key, seq) WHERE kind IS NULL AND is_delete_marker = 0;
    "#,
    // v11: the versions that changed and that the host's index has not taken
    // over, each once with the number of its last change, and the one who
    // follows them (`feed.rs`). `token` NULL: nobody does, and no change is
    // written down.
    r#"
    CREATE TABLE changed (
      key  TEXT NOT NULL COLLATE BINARY,
      seq  INTEGER NOT NULL,
      mark INTEGER NOT NULL,
      PRIMARY KEY (key, seq)
    ) WITHOUT ROWID;
    CREATE INDEX changed_mark ON changed(mark);
    CREATE TABLE follower (
      id    INTEGER PRIMARY KEY CHECK (id = 1),
      token TEXT,
      mark  INTEGER NOT NULL DEFAULT 0,
      taken INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO follower (id) VALUES (1);
    "#,
    // v12: what the files are described with (`fields::Field` as JSON) and
    // how the descriptions changed. The values are part of the version
    // (`user_meta`).
    r#"
    ALTER TABLE bucket_config ADD COLUMN fields TEXT;
    CREATE TABLE described (
      id         INTEGER PRIMARY KEY AUTOINCREMENT,
      key        TEXT NOT NULL COLLATE BINARY,
      version_id TEXT,
      time_ms    INTEGER NOT NULL,
      actor      TEXT,
      name       TEXT NOT NULL,
      old        TEXT,
      new        TEXT
    );
    CREATE INDEX described_key ON described(key, id);
    "#,
    // v13: the version an old value was read from, when a new version was
    // written over it. NULL: `version_id` itself.
    r#"
    ALTER TABLE described ADD COLUMN old_version TEXT;
    "#,
    // v14: what the bucket asks of those who send files (`TransferRules` as
    // JSON), the journal of what came of it (`transfer.rs`), the id of the
    // source file (from `x-amz-meta-source-id`), whether the sender gave a
    // checksum of a part; and the versions whose SHA-256 is not known. Those
    // written from here on get it by themselves, the older ones when somebody
    // asks (`summing.everything`).
    r#"
    ALTER TABLE bucket_config ADD COLUMN transfer TEXT;
    CREATE TABLE transfers (
      id         INTEGER PRIMARY KEY AUTOINCREMENT,
      time_ms    INTEGER NOT NULL,
      key        TEXT NOT NULL,
      size       INTEGER,
      outcome    TEXT NOT NULL,
      algorithm  TEXT,
      claimed    TEXT,
      computed   TEXT,
      source_id  TEXT,
      actor      TEXT,
      part       INTEGER,
      version_id TEXT,
      stored_as  TEXT
    );
    CREATE INDEX transfers_refused ON transfers(id) WHERE outcome IN ('mismatch', 'missing');
    ALTER TABLE parts ADD COLUMN claimed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE versions ADD COLUMN source_id TEXT;
    CREATE INDEX versions_source ON versions(source_id) WHERE source_id IS NOT NULL;
    CREATE INDEX versions_unsummed ON versions(seq, size)
      WHERE sha256 IS NULL AND is_delete_marker = 0 AND sse_mode IS NOT 'sse-c';
    CREATE TABLE summing (
      id         INTEGER PRIMARY KEY CHECK (id = 1),
      from_seq   INTEGER NOT NULL,
      everything INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO summing (id, from_seq) SELECT 1, last_seq + 1 FROM stats;
    "#,
    // v15: how the files are named (`naming::NameRules` as JSON).
    r#"
    ALTER TABLE bucket_config ADD COLUMN naming TEXT;
    "#,
    // v16: how long the files stay (`keeping::Keeping` as JSON), a file's own
    // time in days (from `x-amz-meta-keep-days`, 0 = forever) and when a
    // person changed it or brought the file back; what came of taking files to the archive, and of the
    // last time any were due (`keeping::Progress` as JSON).
    r#"
    ALTER TABLE bucket_config ADD COLUMN keeping TEXT;
    ALTER TABLE versions ADD COLUMN keep_days INTEGER;
    ALTER TABLE versions ADD COLUMN keep_set_ms INTEGER;
    CREATE TABLE moving (
      key          TEXT NOT NULL COLLATE BINARY,
      seq          INTEGER NOT NULL,
      time_ms      INTEGER NOT NULL,
      bucket       TEXT,
      copy_key     TEXT,
      copy_version TEXT,
      told         TEXT,
      seen         TEXT,
      problem      TEXT,
      PRIMARY KEY (key, seq)
    ) WITHOUT ROWID;
    CREATE TABLE keeping_run (
      id     INTEGER PRIMARY KEY CHECK (id = 1),
      report TEXT NOT NULL
    );
    "#,
];

pub fn head() -> i64 {
    MIGRATIONS.len() as i64
}

pub fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Brings `conn` to [`head`]. Each step and its version bump commit together.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    let mut v = user_version(conn)?;
    if v > head() {
        return Err(Error::Internal(format!(
            "bucket database schema v{v} is newer than this build (v{})",
            head()
        )));
    }
    while v < head() {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATIONS[v as usize])?;
        tx.pragma_update(None, "user_version", v + 1)?;
        tx.commit()?;
        v += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rung upgrades exactly one version, the ladder ends at `head()`,
    /// and a database from a newer build is refused rather than misread.
    #[test]
    fn migration_ladder_is_continuous_and_refuses_newer_schema() {
        for start in 0..head() {
            let mut c = Connection::open_in_memory().unwrap();
            for step in &MIGRATIONS[..start as usize] {
                c.execute_batch(step).unwrap();
            }
            c.pragma_update(None, "user_version", start).unwrap();
            migrate(&mut c).unwrap();
            assert_eq!(user_version(&c).unwrap(), head());
            let n: i64 = c
                .query_row("SELECT count(*) FROM stats", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "stats row from v1 must exist after the ladder");
            let cfg: i64 = c
                .query_row("SELECT count(*) FROM bucket_config", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                cfg, 1,
                "bucket_config row from v3 must exist after the ladder"
            );
        }
        let mut newer = Connection::open_in_memory().unwrap();
        newer
            .pragma_update(None, "user_version", head() + 1)
            .unwrap();
        assert!(migrate(&mut newer).is_err());
    }
}
