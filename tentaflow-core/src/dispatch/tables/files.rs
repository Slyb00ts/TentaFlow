// =============================================================================
// File: dispatch/tables/files.rs - the files of "Magazyn danych" the tables
//       name, and what the last check found of them.
//
//       Whoever may read a collection sees what its tables name. Whoever may
//       read a file learns which tables name it, but of a table they may not
//       read only that there is one.
// =============================================================================

use std::collections::HashMap;
use std::sync::Arc;

use tentaflow_protocol::tables::{
    TablesFile, TablesFileUse, TablesFilesCheck, TablesFilesFailed, TablesPayload as P,
};

use super::collections::{answering, Who};
use super::*;
use crate::db::repository::tables_collections::{self as records, Collection, Level};
use crate::dispatch::s3::may_read;
use crate::tables::files::{self, Check, Files, Use};

/// Files in one answer at most.
const MOST_SHOWN: usize = 1_000;

fn opened(ctx: &HandlerContext) -> Result<Option<Arc<Files>>, ProtocolError> {
    app::files(&ctx.state.db).map_err(refused)
}

pub(super) fn check(ctx: &HandlerContext) -> Result<P, ProtocolError> {
    require(ctx, "tables.admin")?;
    let service = answering()?;
    let files = opened(ctx)?.ok_or_else(|| trouble(Trouble::new("files", "not open")))?;
    if files::checking() {
        return Err(
            ProtocolError::new(ProtocolErrorCode::Conflict, "the files are being checked")
                .because("tables_files_checking", NOTHING),
        );
    }
    audited(ctx, "tables.files_check", None)?;
    let db = ctx.state.db.clone();
    tokio::spawn(async move {
        if let Err(e) = files::check(&db, &service, &files).await {
            tracing::warn!("tables: the files were not checked: {e:#}");
        }
    });
    Ok(P::DoneResponse {})
}

pub(super) fn list(
    ctx: &HandlerContext,
    collection_id: Option<&str>,
    all: bool,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let readable = match collection_id {
        Some(id) => vec![who.collection(id, Level::View)?],
        None => {
            require(ctx, "tables.admin")?;
            let mut readable = Vec::new();
            for c in records::collections(&ctx.state.db).map_err(refused)? {
                if who.level(&c)?.is_some() {
                    readable.push(c);
                }
            }
            readable
        }
    };
    let Some(files) = opened(ctx)? else {
        return Ok(P::FilesResponse {
            check: None,
            files: Vec::new(),
            more: false,
        });
    };
    let of = collections_by_schema(&readable);
    let schemas: Vec<String> = readable.iter().map(|c| c.schema.clone()).collect();
    let mut found = files.of(&schemas, all, MOST_SHOWN + 1).map_err(refused)?;
    let more = found.len() > MOST_SHOWN;
    found.truncate(MOST_SHOWN);
    let check = files.last().map_err(refused)?;
    // The sums are of every table.
    let sums = collection_id.is_none();
    Ok(P::FilesResponse {
        check: check.map(|c| check_to_wire(c, &of, sums)),
        files: found
            .into_iter()
            .filter_map(|u| use_to_wire(u, &of))
            .collect(),
        more,
    })
}

pub(super) async fn uses(ctx: &HandlerContext, file: &TablesFile) -> Result<P, ProtocolError> {
    may_read(ctx, &file.instance_id, &file.bucket, &file.key).await?;
    let Some(files) = opened(ctx)? else {
        return Ok(P::FileUsesResponse {
            uses: Vec::new(),
            hidden: 0,
        });
    };
    let naming = files.naming(&file.instance_id, &file.bucket, &file.key);
    let naming = naming.map_err(refused)?;
    // Who does not use the app sees no table of it.
    let who = Who::of(ctx).ok();
    let mut readable = Vec::new();
    for c in records::collections(&ctx.state.db).map_err(refused)? {
        if let Some(who) = &who {
            if who.level(&c)?.is_some() {
                readable.push(c);
            }
        }
    }
    let of = collections_by_schema(&readable);
    let mut uses = Vec::new();
    let mut hidden = 0;
    for u in naming {
        match use_to_wire(u, &of) {
            Some(u) => uses.push(u),
            None => hidden += 1,
        }
    }
    Ok(P::FileUsesResponse { uses, hidden })
}

fn collections_by_schema(collections: &[Collection]) -> HashMap<String, String> {
    let pair = |c: &Collection| (c.schema.clone(), c.id.clone());
    collections.iter().map(pair).collect()
}

/// `None`: of a collection the person may not read.
fn use_to_wire(u: Use, of: &HashMap<String, String>) -> Option<TablesFileUse> {
    Some(TablesFileUse {
        collection_id: of.get(&u.schema)?.clone(),
        table: u.table,
        column: u.named.column,
        file: TablesFile {
            instance_id: u.named.store,
            bucket: u.named.bucket,
            key: u.named.key,
            version_id: u.named.version,
        },
        sha256: u.named.sha256,
        state: u.state.as_str().to_string(),
        since_ms: u.since_ms,
        checked_ms: u.checked_ms,
    })
}

fn check_to_wire(c: Check, of: &HashMap<String, String>, sums: bool) -> TablesFilesCheck {
    let failed = c.failed.into_iter().filter_map(|f| {
        Some(TablesFilesFailed {
            collection_id: of.get(&f.schema)?.clone(),
            table: f.table,
            reason: ErrorReason {
                code: format!("tables_{}", f.code),
                ..Default::default()
            },
        })
    });
    let sum = |n: u64| if sums { n } else { 0 };
    TablesFilesCheck {
        began_ms: c.began_ms,
        ended_ms: c.ended_ms,
        tables: sum(c.tables),
        files: sum(c.files),
        changed: sum(c.changed),
        gone: sum(c.gone),
        unchecked: sum(c.unchecked),
        failed: failed.collect(),
    }
}

#[cfg(test)]
mod tests {
    use tentaflow_s3::sign::Unsigned;
    use tentaflow_tables::files::Named;

    use super::*;
    use crate::db::repository::access_changes::By;
    use crate::dispatch::app_gate::test_support;
    use crate::dispatch::s3::live::{why, Live};
    use crate::tables::files::{Failed, State};

    const BUCKET: &str = "badania-obrazowe";
    const KOLANO: &str = "RTG/kolano.dcm";

    struct Room {
        live: Live,
        instance: String,
        files: Arc<Files>,
        _dir: tempfile::TempDir,
    }

    impl Room {
        /// Two collections, each with a table that names the same file.
        fn new(suffix: &str) -> Self {
            let live = Live::start(suffix);
            let instance = test_support::install_app_instance(&live.state, PACKAGE_ID, suffix, &[]);
            for (id, schema, name) in [
                ("c-1", "onkologia", "Onkologia"),
                ("c-2", "kardiologia", "Kardiologia"),
            ] {
                let new = Collection {
                    id: id.into(),
                    schema: schema.into(),
                    name: name.into(),
                    description: String::new(),
                    personal_data: false,
                    created_by: live.admin.clone(),
                    created_ms: 1,
                };
                records::add(&live.state.db, By::default(), &new, true).unwrap();
            }
            let dir = tempfile::tempdir().unwrap();
            let files = Arc::new(Files::open(&dir.path().join(files::FILES)).unwrap());
            app::files_at(&instance, files.clone());
            let named = |column: &str| Named {
                column: column.into(),
                store: live.inst.clone(),
                bucket: BUCKET.into(),
                key: KOLANO.into(),
                version: Some("v-1".into()),
                sha256: Some("ab".into()),
            };
            let badania = [(named("skan"), State::Gone)];
            files
                .table_checked("onkologia", "badania", &badania, 100)
                .unwrap();
            let ekg = [(named("zapis"), State::There)];
            files
                .table_checked("kardiologia", "ekg", &ekg, 100)
                .unwrap();
            Self {
                live,
                instance,
                files,
                _dir: dir,
            }
        }

        /// Somebody who uses the app and reads the first collection.
        fn reader(&self, name: &str, rights: &[&str]) -> String {
            let id = self.live.user(name, rights);
            test_support::grant(&self.live.state, &self.instance, &id, "tables.use");
            let db = &self.live.state.db;
            let reads = Some(Level::View);
            records::grant(db, By::default(), "c-1", ("user", id.as_str()), reads).unwrap();
            id
        }

        fn administrator(&self) -> String {
            let id = self.live.user("adm", &["s3.read"]);
            for permission in ["tables.use", "tables.admin"] {
                test_support::grant(&self.live.state, &self.instance, &id, permission);
            }
            id
        }

        fn file(&self) -> TablesFile {
            TablesFile {
                instance_id: self.live.inst.clone(),
                bucket: BUCKET.into(),
                key: KOLANO.into(),
                version_id: None,
            }
        }
    }

    fn told(answer: Result<P, ProtocolError>) -> (Option<TablesFilesCheck>, Vec<TablesFileUse>) {
        match answer.unwrap() {
            P::FilesResponse { check, files, .. } => (check, files),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_tables_name_is_told_to_who_may_read_them() {
        let room = Room::new("tables-files-list");
        let check = Check {
            began_ms: 1,
            ended_ms: Some(2),
            tables: 2,
            files: 2,
            gone: 1,
            failed: vec![Failed {
                schema: "kardiologia".into(),
                table: "holter".into(),
                code: "queries".into(),
            }],
            ..Default::default()
        };
        room.files.checked(&check).unwrap();
        let ewa = room.live.ctx(&room.reader("ewa", &[]));
        let adm = room.live.ctx(&room.administrator());

        let (said, files) = told(list(&ewa, Some("c-1"), false));
        let said = said.unwrap();
        assert_eq!(
            (said.ended_ms, said.files, said.failed.len()),
            (Some(2), 0, 0)
        );
        assert_eq!(files.len(), 1);
        let gone = &files[0];
        assert_eq!(
            (
                gone.collection_id.as_str(),
                gone.table.as_str(),
                gone.column.as_str()
            ),
            ("c-1", "badania", "skan")
        );
        assert_eq!((gone.state.as_str(), gone.since_ms), ("gone", 100));
        assert_eq!(gone.file.version_id.as_deref(), Some("v-1"));
        assert_eq!(gone.sha256.as_deref(), Some("ab"));
        assert_eq!(why(list(&ewa, Some("c-2"), false)), "tables_not_there");
        assert_eq!(why(list(&ewa, None, false)), "role");

        let (said, files) = told(list(&adm, None, true));
        let said = said.unwrap();
        assert_eq!((said.tables, said.gone), (2, 1));
        assert_eq!(said.failed[0].collection_id, "c-2");
        assert_eq!(said.failed[0].reason.code, "tables_queries");
        let states: Vec<_> = files
            .iter()
            .map(|f| (f.collection_id.as_str(), f.state.as_str()))
            .collect();
        assert_eq!(states, [("c-1", "gone"), ("c-2", "there")]);
        assert_eq!(told(list(&adm, None, false)).1.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn who_reads_a_file_learns_which_tables_name_it() {
        let room = Room::new("tables-files-uses");
        let ewa = room.reader("ewa", &["s3.read", "s3.write"]);
        let jan = room.reader("jan", &["s3.read"]);
        let ola = room.live.user("ola", &["s3.read"]);
        room.live.bucket(BUCKET, &ewa, false).await;
        room.live.acl(BUCKET, ("user", &ola), "read", "allow");
        let put = Unsigned {
            method: "PUT",
            host: "",
            bucket: BUCKET,
            key: Some(KOLANO),
            query: Vec::new(),
            headers: Vec::new(),
        };
        assert!(room.live.s3(&room.live.key(&ewa), put, b"DICM").await.ok());

        let ask = |user: &str| {
            let ctx = room.live.ctx(user);
            let file = room.file();
            async move {
                match uses(&ctx, &file).await? {
                    P::FileUsesResponse { uses, hidden } => Ok::<_, ProtocolError>((uses, hidden)),
                    other => panic!("{other:?}"),
                }
            }
        };
        let (seen, hidden) = ask(&ewa).await.unwrap();
        let tables: Vec<_> = seen
            .iter()
            .map(|u| (u.collection_id.as_str(), u.table.as_str()))
            .collect();
        assert_eq!((tables, hidden), (vec![("c-1", "badania")], 1));
        assert_eq!(why(ask(&jan).await), "access_denied");
        let (seen, hidden) = ask(&ola).await.unwrap();
        assert_eq!(
            (seen.len(), hidden),
            (0, 2),
            "no table for who does not use the app"
        );

        // "Czas przechowywania" leaves the file and says which table holds it.
        let keys = [KOLANO.to_string(), "RTG/bark.dcm".to_string()];
        let named = files::named_in(&room.live.state.db, &room.live.inst, BUCKET, &keys).unwrap();
        assert_eq!(named.len(), 1);
        assert_eq!(named[KOLANO], "Kardiologia: ekg");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_an_administrator_of_the_app_starts_a_check() {
        let room = Room::new("tables-files-check");
        let ewa = room.live.ctx(&room.reader("ewa", &[]));
        let adm = room.live.ctx(&room.administrator());
        assert_eq!(why(check(&ewa)), "role");
        // The programs do not work in a test.
        assert_eq!(why(check(&adm)), "tables_off");
    }
}
