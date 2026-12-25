//! The bucket of the tables beside a store that really runs. The programs
//! themselves need Docker; `tentaflow-tables/examples/devstack.rs` tries them.

use tentaflow_protocol::s3::{S3AclGrant, S3CleanupRule, S3Keeping, S3Payload};
use tentaflow_protocol::tables::{TablesPayload, TablesStatus};
use tentaflow_protocol::{MessageBody, ProtocolError};
use tentaflow_s3::sign::Unsigned;

use super::*;
use crate::dispatch::app_gate::test_support;
use crate::dispatch::s3::live::{why, Got, Live};

struct Tables {
    live: Live,
    instance: String,
    /// Administers the store and the tables.
    admin: String,
}

impl Tables {
    fn installed(suffix: &str) -> Self {
        let live = Live::start(suffix);
        let instance = test_support::install_app_instance(&live.state, PACKAGE_ID, suffix, &[]);
        let admin = live.admin.clone();
        live.grant(&admin, "s3.keys");
        for permission in ["tables.use", "tables.admin"] {
            test_support::grant(&live.state, &instance, &admin, permission);
        }
        Self {
            live,
            instance,
            admin,
        }
    }

    fn place(&self) -> Place<'_> {
        Place {
            db: &self.live.state.db,
            instance_id: &self.instance,
            org_id: "org-1",
            actor: &self.admin,
        }
    }

    /// The bucket, the keys and the secrets, without starting the programs.
    async fn set_up(&self) -> (repo::TablesSettings, Secrets) {
        let node = crate::s3::local_node_id();
        self.place().set_up(&self.live.inst, node).await.unwrap();
        let settings = repo::tables_settings(&self.live.state.db).unwrap();
        let secrets = unsealed(&self.live.state.db, &self.instance).unwrap();
        (settings.unwrap(), secrets)
    }

    async fn put(&self, key: &StoreKey, bucket: &str, file: &str) -> u16 {
        self.call("PUT", key, bucket, file, b"dane").await.status
    }

    async fn call(
        &self,
        method: &str,
        key: &StoreKey,
        bucket: &str,
        file: &str,
        body: &[u8],
    ) -> Got {
        let call = Unsigned {
            method,
            host: "",
            bucket,
            key: Some(file),
            query: Vec::new(),
            headers: Vec::new(),
        };
        let key = (key.id.clone(), key.secret.clone());
        self.live.s3(&key, call, body).await
    }

    async fn ask(&self, user: &str, p: TablesPayload) -> Result<TablesPayload, ProtocolError> {
        let ctx = self.live.ctx(user);
        let asked = MessageBody::TablesBody(p);
        match crate::dispatch::tables::tables_dispatch(&asked, &ctx).await? {
            MessageBody::TablesBody(p) => Ok(p),
            other => panic!("not an answer about tables: {other:?}"),
        }
    }

    async fn status(&self, user: &str) -> TablesStatus {
        match self.ask(user, TablesPayload::StatusRequest {}).await {
            Ok(TablesPayload::StatusResponse { status }) => status,
            other => panic!("no status: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bucket_of_the_tables_is_for_the_programs_only() {
    let t = Tables::installed("tables-bucket");
    let (settings, secrets) = t.set_up().await;
    let bucket = settings.bucket.as_str();
    let inst = t.live.inst.clone();

    // Each program reaches the files of the tables, not the copies of their
    // list and no other bucket.
    t.live.bucket("inny", &t.admin, false).await;
    assert_eq!(repo::TABLES_COPIES, tentaflow_tables::copies::FOLDER);
    let keys = &secrets.store;
    for key in [&keys.catalog, &keys.queries, &keys.jobs] {
        assert!(settings.keys.contains(&key.id));
        assert_eq!(t.put(key, bucket, "tabele/a/data/1.parquet").await, 200);
        assert_eq!(t.put(key, bucket, "kopie-spisu/x.dump").await, 403);
        assert_eq!(t.put(key, "inny", "tabele/a").await, 403);
    }

    // An administrator of the store reaches nothing, not even with an entry
    // on the access list that was there before.
    let (id, secret) = t.live.key(&t.admin);
    let admins = StoreKey { id, secret };
    t.live.acl(bucket, ("user", &t.admin), "read", "allow");
    t.live.acl(bucket, ("user", &t.admin), "admin", "allow");
    let got = t.call("GET", &admins, bucket, "tabele/a/data/1.parquet", b"");
    assert_eq!(got.await.status, 403);

    let named = |instance_id: String, bucket: String| S3Payload::AclSetRequest {
        instance_id,
        bucket,
        grant: S3AclGrant {
            subject_type: "user".into(),
            subject_id: t.admin.clone(),
            action: "read".into(),
            effect: "allow".into(),
        },
    };
    let refused = [
        named(inst.clone(), bucket.into()),
        S3Payload::BucketDeleteRequest {
            instance_id: inst.clone(),
            name: bucket.into(),
        },
        S3Payload::KeyDeleteRequest {
            instance_id: inst.clone(),
            access_key_id: keys.queries.id.clone(),
        },
        // How long files stay, and the rules that clean up, would take away
        // files of the tables nobody of them knows of.
        S3Payload::BucketKeepingSetRequest {
            instance_id: inst.clone(),
            bucket: bucket.into(),
            keeping: Some(S3Keeping {
                days: 30,
                ..Default::default()
            }),
            understood: true,
            revision: None,
        },
        S3Payload::BucketCleanupSetRequest {
            instance_id: inst.clone(),
            bucket: bucket.into(),
            rules: vec![S3CleanupRule {
                id: "stare".into(),
                enabled: true,
                noncurrent_days: Some(1),
                ..Default::default()
            }],
            revision: None,
        },
    ];
    for p in refused {
        let what = format!("{p:?}");
        assert_eq!(why(t.live.ask(&t.admin, p)), "tables_bucket", "{what}");
    }
    let list = S3Payload::ObjectListRequest {
        instance_id: inst.clone(),
        bucket: bucket.into(),
        prefix: String::new(),
        view: "current".into(),
        cursor: None,
        limit: 10,
    };
    assert!(t.live.ask(&t.admin, list).is_err());

    // Without the app the bucket is one like any other.
    let db = t.live.state.db.write().unwrap();
    let gone = db.execute("DELETE FROM addons WHERE addon_id = ?1", [&t.instance]);
    assert_eq!(gone.unwrap(), 1);
    drop(db);
    assert!(t.live.ask(&t.admin, named(inst, bucket.into())).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_installation_finds_the_bucket_of_the_old_one() {
    let t = Tables::installed("tables-again");
    let (first, _) = t.set_up().await;
    for key in &first.keys {
        store_repo::s3_key_delete(&t.live.state.db, key, None, None).unwrap();
    }
    let (second, _) = t.set_up().await;
    assert_eq!(second.bucket_id, first.bucket_id);
    assert!(second.keys.iter().all(|k| !first.keys.contains(k)));

    // A bucket somebody else gave that name is left alone.
    let other = Tables::installed("tables-taken");
    let taken = other.live.bucket(BUCKET, &other.admin, false).await;
    let (settings, _) = other.set_up().await;
    assert_ne!(settings.bucket_id, taken.bucket_id);
    assert_eq!(settings.bucket, format!("{BUCKET}-2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_ask_and_turn_on() {
    let t = Tables::installed("tables-rights");
    let jan = t.live.user("jan", &[]);
    let enable = |store: Option<&str>| TablesPayload::EnableRequest {
        store_instance_id: store.map(str::to_string),
    };
    assert!(t.ask(&jan, TablesPayload::StatusRequest {}).await.is_err());
    test_support::grant(&t.live.state, &t.instance, &jan, "tables.use");
    let seen = t.status(&jan).await;
    assert_eq!((seen.state.as_str(), seen.admin), ("off", None));
    for p in [
        enable(None),
        TablesPayload::DisableRequest {},
        TablesPayload::CopyRequest {},
        TablesPayload::CopyListRequest {},
        TablesPayload::RestoreRequest {
            copy_id: "kopie-spisu/x".into(),
        },
        TablesPayload::LeaveNewerRequest {},
    ] {
        assert_eq!(why(t.ask(&jan, p).await), "role");
    }
    let admin = t.status(&t.admin).await.admin.unwrap();
    assert!(admin.stores.iter().any(|s| s.instance_id == t.live.inst));

    // The tables take room in a store, which is for its administrator to
    // give.
    test_support::grant(&t.live.state, &t.instance, &jan, "tables.admin");
    let asked = t.ask(&jan, enable(Some(&t.live.inst))).await;
    assert_eq!(why(asked), "role");
    let asked = t.ask(&t.admin, enable(Some("s3-nowhere"))).await;
    assert_eq!(why(asked), "tables_no_store");

    // On another node.
    let elsewhere = repo::TablesSettings {
        org_id: "org-1".into(),
        node_id: "node-2".into(),
        store_instance: "s3-2".into(),
        bucket: BUCKET.into(),
        bucket_id: "b".into(),
        keys: Vec::new(),
        on: true,
        limits: Default::default(),
    };
    t.place().save(&elsewhere, None, "tables.turn_on").unwrap();
    let seen = t.status(&t.admin).await;
    assert_eq!(seen.state, "elsewhere");
    assert_eq!(seen.node_id.as_deref(), Some("node-2"));
    let asked = t.ask(&t.admin, enable(None)).await;
    assert_eq!(why(asked), "tables_elsewhere");
}
