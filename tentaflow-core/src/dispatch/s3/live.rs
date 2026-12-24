//! An instance that really runs, for tests that compare what the console does
//! with what the S3 API answers the same person (S3-7).

use std::collections::BTreeMap;
use std::sync::Arc;

use tentaflow_protocol::s3::{S3KeyScope, S3KeySpec, S3Link};
use tentaflow_s3::sign::{Signer, Unsigned};

use super::tests::{ctx, send};
use super::*;
use crate::crypto::SettingsCipher;
use crate::dispatch::app_gate::test_support;
use crate::dispatch::state::AppState;

pub(crate) struct Live {
    pub state: Arc<AppState>,
    pub inst: String,
    /// `s3.admin` of the instance, without rights of its own on any bucket.
    pub admin: String,
    /// The address of the S3 API of the instance.
    pub base: String,
    /// The settings of this node, as they were when it started.
    pub settings: tentaflow_protocol::s3::S3NodeSettings,
    http: reqwest::Client,
    _cipher: Arc<SettingsCipher>,
    _dir: tempfile::TempDir,
}

/// An account in the organization of the instance.
fn account(state: &AppState, name: &str) -> String {
    let id = repository::create_user_account(&state.db, name, "$test$hash", name, "").unwrap();
    let role = "role-org-viewer";
    crate::services::org::repo::add_membership(&state.db, "org-1", &id, role, &id).unwrap();
    // Somebody who has set their own password: `dispatch` lets nobody else in.
    let sql = "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1";
    state.db.write().unwrap().execute(sql, [&id]).unwrap();
    id
}

/// An answer of the S3 API over HTTPS.
#[derive(Debug)]
pub(crate) struct Got {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Got {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl Live {
    /// `suffix` names the instance: instances run side by side in one test
    /// process.
    pub fn start(suffix: &str) -> Self {
        let state = AppState::for_test();
        let inst = test_support::install_app_instance(&state, PACKAGE_ID, suffix, &[]);
        repo::s3_instance_org_record(&state.db, &inst, "org-1").unwrap();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                 VALUES ('org-1', 'org-1', 'org-1', datetime('now'))",
                [],
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::api::tls_store::TlsStore::open(dir.path().into(), "localhost".into(), Vec::new());
        let port = std::net::TcpListener::bind("[::1]:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let path = |name: &str| dir.path().join(name).display().to_string();
        let settings = tentaflow_protocol::s3::S3NodeSettings {
            bind: format!("[::1]:{port}"),
            tls_cert_path: Some(path("cert.pem")),
            tls_key_path: Some(path("key.pem")),
            durability: "relaxed".into(),
            ..app::default_settings(path("volume"))
        };
        let node = app::local_node_id();
        let key = format!("{}{node}", repo::S3_NODE_SETTINGS_PREFIX);
        let text = serde_json::to_string(&settings).unwrap();
        repository::upsert_addon_config_value(&state.db, &inst, &key, &text, false, None).unwrap();
        // The instance takes the cipher of the process, which another test
        // may have changed: the one of `AppState::for_test` is put back.
        let cipher = Arc::new(SettingsCipher::new(&[0u8; 32]));
        crate::addon::native_apps::set_global_settings_cipher(&cipher);
        assert!(app::start(&state.db, &inst, &dir.path().join("data")).unwrap());
        // `admin` is there from the first start of a database.
        let admin = account(&state, "s3-admin");
        let live = Self {
            base: format!("https://[::1]:{port}"),
            http: reqwest::Client::builder()
                .danger_accept_invalid_certs(true)
                .no_proxy()
                .build()
                .unwrap(),
            state,
            inst,
            admin,
            settings,
            _cipher: cipher,
            _dir: dir,
        };
        live.grant(&live.admin, "s3.admin");
        live
    }

    pub fn run(&self) -> Arc<app::Running> {
        app::running(&self.inst).unwrap()
    }

    /// A member of the instance's organization.
    pub fn user(&self, name: &str, perms: &[&str]) -> String {
        let id = account(&self.state, name);
        for p in perms {
            self.grant(&id, p);
        }
        id
    }

    /// Changes the database of a bucket behind the store's back; the store
    /// reads the settings again.
    pub async fn in_bucket(&self, name: &str, sql: &str) {
        let engine = &self.run().engine;
        let id = self.row(name).bucket_id;
        let db = engine.volume().meta_dir().join(format!("{id}.db"));
        let c = rusqlite::Connection::open(db).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        c.execute_batch(sql).unwrap();
        // A change that fails, too, makes them be read again.
        let _ = engine.put_bucket_tags(name, None, None).await;
    }

    /// A permission of the instance, for the console and for the S3 API.
    pub fn grant(&self, user: &str, perm: &str) {
        test_support::grant(&self.state, &self.inst, user, perm);
        self.run().platform.refresh_matrix();
    }

    /// The console session of a person.
    pub fn ctx(&self, user: &str) -> HandlerContext {
        ctx(&self.state, user, false)
    }

    /// The session of a person who signed in, as `dispatch` reads it: the
    /// session names their own account, which is looked at before anything
    /// else.
    pub fn signed_in(&self, user: &str) -> HandlerContext {
        let id = uuid::Uuid::parse_str(user).expect("an account id");
        HandlerContext {
            session: tentaflow_protocol::SessionAuth::UserSession {
                user_id: *id.as_bytes(),
                role: None,
            },
            ..self.ctx(user)
        }
    }

    pub fn ask(&self, user: &str, p: S3Payload) -> Result<S3Payload, ProtocolError> {
        send(&self.ctx(user), p)
    }

    /// The person as the S3 API knows them.
    pub fn principal(&self, user: &str) -> tentaflow_s3::Principal {
        tentaflow_s3::Principal {
            owner_id: format!("user:{user}"),
            tenant: Some("org-1".into()),
            ..Default::default()
        }
    }

    pub async fn bucket(&self, name: &str, owner: &str, object_lock: bool) -> repo::DbS3Bucket {
        let engine = &self.run().engine;
        let owner = self.principal(owner);
        engine
            .create_bucket(name, &owner, object_lock)
            .await
            .unwrap();
        self.row(name)
    }

    pub fn row(&self, bucket: &str) -> repo::DbS3Bucket {
        repo::s3_bucket_get(&self.state.db, &self.inst, bucket)
            .unwrap()
            .unwrap()
    }

    pub fn acl(&self, bucket: &str, subject: (&str, &str), action: &str, level: &str) {
        repository::resource_permissions::set_with_action(
            &self.state.db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(&self.inst, &self.row(bucket).bucket_id),
            subject.0,
            subject.1,
            action,
            level,
        )
        .unwrap();
    }

    /// A key the person made for a program.
    pub fn key(&self, user: &str) -> (String, String) {
        let spec = S3KeySpec {
            kind: "user".into(),
            name: "program".into(),
            project_id: None,
            scope: S3KeyScope::default(),
            expires_at_ms: None,
        };
        let (row, secret) = keys::create(
            &self.state.db,
            &self.state.settings_cipher,
            &self.inst,
            "org-1",
            &spec,
            &[],
            Some(user),
            user,
            None,
        )
        .unwrap();
        (row.access_key_id, secret.to_string())
    }

    /// A signed request over HTTPS, as a program makes it.
    pub async fn s3(&self, key: &(String, String), call: Unsigned<'_>, body: &[u8]) -> Got {
        let host = self.base.trim_start_matches("https://").to_string();
        let signer = Signer {
            access_key: &key.0,
            secret: &key.1,
            region: "us-east-1",
        };
        let now = chrono::Utc::now().timestamp_millis();
        let headers = call.headers.clone();
        let method = call.method.to_string();
        let url = signer
            .presign(
                &Unsigned {
                    host: &host,
                    ..call
                },
                now,
                60,
            )
            .unwrap();
        self.http(&method, &format!("{}{url}", self.base), &headers, body)
            .await
    }

    /// Uses a link, as whoever got it does.
    pub async fn follow(&self, link: &S3Link, body: &[u8]) -> Got {
        let headers: Vec<_> = link
            .headers
            .iter()
            .map(|h| (h.name.clone(), h.value.clone()))
            .collect();
        self.http(&link.method, link.url.expose(), &headers, body)
            .await
    }

    pub async fn http(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Got {
        let mut req = self
            .http
            .request(method.parse().unwrap(), url)
            .body(body.to_vec());
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let got = req.send().await.unwrap();
        Got {
            status: got.status().as_u16(),
            headers: got
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into()))
                .collect(),
            body: got.bytes().await.unwrap().to_vec(),
        }
    }

    /// `(action, resource, details)` of the audit entries beginning with
    /// `prefix`.
    pub fn audit(&self, prefix: &str) -> Vec<(String, String, String)> {
        let conn = self.state.db.read().unwrap();
        let mut st = conn
            .prepare(
                "SELECT action, COALESCE(resource, resource_type || ':' || resource_id, ''), \
                 COALESCE(details, '') FROM audit_log \
                 WHERE action LIKE ?1 ORDER BY id",
            )
            .unwrap();
        st.query_map([format!("{prefix}%")], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        crate::dispatch::run_sync_handler(|| app::stop(&self.inst));
    }
}

/// The reason code of a refusal.
pub(crate) fn why<T: std::fmt::Debug>(r: Result<T, ProtocolError>) -> String {
    let e = r.unwrap_err();
    e.reason.map(|r| r.code).unwrap_or(e.message)
}
