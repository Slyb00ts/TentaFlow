// ===== File: idempotency.rs - Durable single execution of addon mutations =====

use super::*;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};

const HOUR: i64 = 3_600_000;
const ROW_LIMIT: i64 = 1024;
static CLOCK_ROLLBACKS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn clock_rollback_total() -> u64 {
    CLOCK_ROLLBACKS.load(Ordering::Relaxed)
}

/// Only at node startup, before accepting calls. Opening another database
/// connection must not retire an in-flight reservation.
pub(crate) fn recover(db: &DbPool) -> anyhow::Result<()> {
    let mut writer = db.write()?;
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE addon_idempotency SET status='unknown' WHERE status='running'",
        [],
    )?;
    raise_floor_and_prune(&tx, chrono::Utc::now().timestamp_millis())?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn prune(db: &DbPool, now: i64) -> anyhow::Result<()> {
    let mut writer = db.write()?;
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    raise_floor_and_prune(&tx, now)?;
    tx.commit()?;
    Ok(())
}

fn raise_floor_and_prune(tx: &rusqlite::Transaction<'_>, now: i64) -> anyhow::Result<i64> {
    let cutoff = now - 24 * HOUR;
    let floor: i64 = tx.query_row(
        "UPDATE addon_idempotency_floor SET accept_floor_ms=max(accept_floor_ms,?1)
             WHERE singleton=1 RETURNING accept_floor_ms",
        [cutoff],
        |r| r.get(0),
    )?;
    tx.execute(
        "DELETE FROM addon_idempotency WHERE status <> 'running' AND key_time_ms < ?1",
        [cutoff],
    )?;
    Ok(floor)
}

pub(super) enum Claim {
    Execute,
    Replay(Vec<u8>),
    Refused(ErrorCode),
    Full,
}

pub(super) struct Mutation<'a> {
    pub org: &'a str,
    pub user: &'a str,
    pub login: uuid::Uuid,
    pub call: &'a ServerCall,
    pub key: &'a [u8; 16],
    pub bundle_hash: &'a str,
}

impl Mutation<'_> {
    pub fn claim(&self, db: &DbPool, clock: impl FnOnce() -> i64) -> anyhow::Result<Claim> {
        let hash = Sha256::digest(&self.call.args);
        let mut writer = db.write()?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = clock();
        let floor = raise_floor_and_prune(&tx, now)?;
        let issued = i64::from_be_bytes(self.key[..8].try_into()?);
        if now < floor {
            CLOCK_ROLLBACKS.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(now, floor, "addon mutation clock below acceptance floor");
        }
        let outcome = if now < floor
            || issued < floor
            || issued < now - 23 * HOUR
            || issued > now + 300_000
        {
            Claim::Refused(ErrorCode::StaleIdempotencyKey)
        } else {
            // The quota applies to new keys only. A full table still allows
            // an authorized retry to recover a lost result.
            let inserted = tx.query_row(
                "INSERT INTO addon_idempotency
                 (org_id,user_id,addon_id,function_name,key,key_time_ms,args_hash,session_id,bundle_hash,status)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,'running'
                 WHERE (SELECT count(*) FROM addon_idempotency WHERE user_id=?2 AND addon_id=?3) < ?10
                 ON CONFLICT DO NOTHING RETURNING 1",
                params![self.org,self.user,self.call.addon_id,self.call.name,self.key,issued,
                    &hash[..],self.login.as_bytes(),self.bundle_hash,ROW_LIMIT],
                |_| Ok(()),
            ).optional()?.is_some();
            if inserted {
                Claim::Execute
            } else {
                tx.query_row(
                    "SELECT session_id,args_hash,bundle_hash,status,result FROM addon_idempotency
                     WHERE org_id=?1 AND user_id=?2 AND addon_id=?3 AND function_name=?4 AND key=?5",
                    params![self.org,self.user,self.call.addon_id,self.call.name,self.key],
                    |row| {
                        if row.get::<_,Vec<u8>>(0)? != self.login.as_bytes() {
                            return Ok(Claim::Refused(ErrorCode::PermissionDenied));
                        }
                        if row.get::<_,Vec<u8>>(1)? != hash[..] {
                            return Ok(Claim::Refused(ErrorCode::TypeMismatch));
                        }
                        if row.get::<_,String>(2)? != self.bundle_hash {
                            return Ok(Claim::Refused(ErrorCode::CapabilityNotGranted));
                        }
                        Ok(match row.get::<_,String>(3)?.as_str() {
                            "done" => Claim::Replay(row.get(4)?),
                            "running" => Claim::Refused(ErrorCode::CallInProgress),
                            _ => Claim::Refused(ErrorCode::StaleIdempotencyKey),
                        })
                    }
                ).optional()?.unwrap_or(Claim::Full)
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    pub fn release(&self, db: &DbPool) -> anyhow::Result<()> {
        db.write()?.execute(
            "DELETE FROM addon_idempotency
             WHERE org_id=?1 AND user_id=?2 AND addon_id=?3 AND function_name=?4 AND key=?5
               AND status='running'",
            params![
                self.org,
                self.user,
                self.call.addon_id,
                self.call.name,
                self.key
            ],
        )?;
        Ok(())
    }

    pub fn finish(&self, db: &DbPool, status: &str, result: Option<&[u8]>) -> anyhow::Result<()> {
        let count = db.write()?.execute(
            "UPDATE addon_idempotency SET status=?6,result=?7
             WHERE org_id=?1 AND user_id=?2 AND addon_id=?3 AND function_name=?4 AND key=?5
               AND status='running'",
            params![
                self.org,
                self.user,
                self.call.addon_id,
                self.call.name,
                self.key,
                status,
                result
            ],
        )?;
        anyhow::ensure!(count == 1, "mutation reservation no longer running");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn mutation_reservation_survives_races_restart_and_clock_rollback() {
        let path = tempfile::NamedTempFile::new().unwrap();
        let db = crate::db::init(path.path()).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let mut key = [0; 16];
        key[..8].copy_from_slice(&now.to_be_bytes());
        let call = ServerCall {
            addon_id: "notes".into(),
            panel_id: "main".into(),
            panel_epoch: 7,
            name: "save".into(),
            args: vec![1],
            idempotency_key: None,
            user_gesture: false,
        };
        let mutation = Mutation {
            org: "org",
            user: "user",
            login: uuid::Uuid::new_v4(),
            call: &call,
            key: &key,
            bundle_hash: "approved",
        };
        let other = crate::db::init(path.path()).unwrap();
        let gate = std::sync::Barrier::new(2);
        let claims = std::thread::scope(|s| {
            let threads = [&db, &other].map(|pool| {
                let gate = &gate;
                let mutation = &mutation;
                s.spawn(move || {
                    gate.wait();
                    mutation.claim(pool, || now).unwrap()
                })
            });
            threads.map(|t| t.join().unwrap())
        });
        assert!(matches!(
            claims,
            [Claim::Execute, Claim::Refused(ErrorCode::CallInProgress)]
                | [Claim::Refused(ErrorCode::CallInProgress), Claim::Execute]
        ));
        drop(other);
        let changed = ServerCall {
            args: vec![2],
            ..call.clone()
        };
        assert!(matches!(
            Mutation {
                call: &changed,
                ..mutation
            }
            .claim(&db, || now)
            .unwrap(),
            Claim::Refused(ErrorCode::TypeMismatch)
        ));
        assert!(matches!(
            Mutation {
                login: uuid::Uuid::new_v4(),
                ..mutation
            }
            .claim(&db, || now)
            .unwrap(),
            Claim::Refused(ErrorCode::PermissionDenied)
        ));
        assert!(matches!(
            mutation.claim(&db, || now + 25 * HOUR).unwrap(),
            Claim::Refused(ErrorCode::StaleIdempotencyKey)
        ));
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addon_idempotency
             SELECT org_id,user_id,addon_id,function_name,zeroblob(16),0,args_hash,
                    session_id,bundle_hash,'done',x'01' FROM addon_idempotency",
                [],
            )
            .unwrap();
        drop(db);
        let db = crate::db::init(path.path()).unwrap();
        recover(&db).unwrap();
        assert_eq!(
            db.read()
                .unwrap()
                .query_row("SELECT count(*) FROM addon_idempotency", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        let status = || {
            db.read()
                .unwrap()
                .query_row("SELECT status FROM addon_idempotency", [], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .unwrap()
        };
        assert_eq!(status().as_deref(), Some("unknown"));
        prune(&db, now + 25 * HOUR).unwrap();
        assert_eq!(status(), None);
        drop(db);
        let db = crate::db::init(path.path()).unwrap();
        assert!(matches!(
            mutation.claim(&db, || now - 23 * HOUR).unwrap(),
            Claim::Refused(ErrorCode::StaleIdempotencyKey)
        ));
        // Back in the original age window: only the durable floor excludes the deleted key.
        assert!(matches!(
            mutation.claim(&db, || now).unwrap(),
            Claim::Refused(ErrorCode::StaleIdempotencyKey)
        ));
    }

    #[test]
    fn full_quota_allows_replay_but_a_busy_database_never_grants_a_key() {
        let path = tempfile::NamedTempFile::new().unwrap();
        let conn = rusqlite::Connection::open(path.path()).unwrap();
        crate::db::migrations::run(&conn).unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        let other = rusqlite::Connection::open(path.path()).unwrap();
        let now = 50 * HOUR;
        let mut key = [0; 16];
        key[..8].copy_from_slice(&now.to_be_bytes());
        let call = ServerCall {
            addon_id: "notes".into(),
            panel_id: "main".into(),
            panel_epoch: 7,
            name: "save".into(),
            args: vec![1],
            idempotency_key: None,
            user_gesture: false,
        };
        let mutation = Mutation {
            org: "org",
            user: "user",
            login: uuid::Uuid::new_v4(),
            call: &call,
            key: &key,
            bundle_hash: "approved",
        };
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let Err(error) = mutation.claim(&db, || now) else {
            panic!("busy claim succeeded")
        };
        assert_eq!(
            error
                .downcast_ref::<rusqlite::Error>()
                .unwrap()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy),
        );
        other.execute_batch("ROLLBACK").unwrap();
        assert!(matches!(
            mutation.claim(&db, || now).unwrap(),
            Claim::Execute
        ));
        mutation.finish(&db, "done", Some(&[1])).unwrap();
        db.write().unwrap().execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i+1 < ?1)
             INSERT INTO addon_idempotency SELECT org_id,user_id,addon_id,i,key,key_time_ms,args_hash,session_id,bundle_hash,status,result FROM addon_idempotency,n",
            [ROW_LIMIT]).unwrap();
        let mut another = key;
        another[15] = 1;
        assert!(matches!(
            Mutation {
                key: &another,
                ..mutation
            }
            .claim(&db, || now)
            .unwrap(),
            Claim::Full
        ));
        assert!(matches!(
            mutation.claim(&db, || now).unwrap(),
            Claim::Replay(_)
        ));
    }
}
