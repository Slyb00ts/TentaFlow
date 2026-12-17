// =============================================================================
// File: addon/files/serve.rs - a holder serves addon file bytes over the mesh
// Purpose: the holding side of an on-demand fetch (`AddonFileOpen` then
//          `AddonFileRange`). Opening verifies the actor's assertion (scope
//          `addon-file`, no operation), and then this node's own view: the
//          instance and the live file row with the same digest, the bytes
//          held here, the sync policy letting the asking node receive the
//          file, and the addon's `on_file_access` for the actor. Only then a
//          session exists: 128 random bits bound to the asking node and the
//          file, 10 minutes, 8 per asking node and 64 in all. Every refusal
//          is the same `NotFound`, so an id or digest cannot be probed.
// Example: let (session, size) = serve::open_session(&env, peer, &assertion, &bytes)?;
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_protocol::mesh::{SessionAssertion, ADDON_FILE_RANGE_MAX_BYTES};
use tentaflow_protocol::{ProtocolError, ProtocolErrorCode};
use tentaflow_sdk_spec::{
    FileAccess, FileAccessInput, FileAccessOutput, FileAccessQuery, FileFetchOpen,
};

use super::store::{self, FileRow};
use crate::code_studio::assertion;
use crate::db::DbPool;
use crate::mesh::iroh_manager::IrohMeshManager;

/// The assertion `workspace` of an addon file fetch. An assertion minted for
/// Code Studio or app routing never opens a file, and one minted here never
/// authorizes those.
pub const ADDON_FILE_SCOPE: &str = "addon-file";
/// How long an opened session serves ranges.
pub const SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const SESSIONS_PER_PEER: usize = 8;
const SESSIONS_TOTAL: usize = 64;

/// What one opened session reads, for whom.
struct Session {
    peer: String,
    org_id: String,
    addon_id: String,
    store: String,
    file_id: String,
    sha256: String,
    size: u64,
    expires: Instant,
}

fn sessions() -> &'static Mutex<HashMap<[u8; 16], Session>> {
    static SESSIONS: OnceLock<Mutex<HashMap<[u8; 16], Session>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

/// The addon's answer to "who may read this scope": `on_file_access` of
/// the instance (first argument) asked in the file's organization (second).
pub type AccessCheck<'a> =
    &'a (dyn Fn(&str, &str, &FileAccessInput) -> anyhow::Result<FileAccessOutput> + Sync);

/// This node as the holder sees itself.
pub struct HolderEnv<'a> {
    pub db: &'a DbPool,
    pub local_node_id: &'a str,
    pub access: AccessCheck<'a>,
}

fn not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "file not found")
}

/// Mints the assertion the asking node sends with `AddonFileOpen`: the user
/// reading, the holder as audience, no capabilities and no operation - the
/// holder's addon decides, not Code Studio RBAC.
pub fn mint_open_assertion(
    db: &DbPool,
    local_node_id: &str,
    holder_node_id: &str,
    user_id: &str,
    org_id: &str,
    request_cbor: &[u8],
) -> Result<SessionAssertion, assertion::AssertionError> {
    let rbac_rev = assertion::rbac_revision(db, user_id, org_id, ADDON_FILE_SCOPE)?;
    assertion::issue(&assertion::IssueRequest {
        local_node_id,
        user_id,
        owner_node_id: holder_node_id,
        org_id,
        workspace_id: ADDON_FILE_SCOPE,
        session_id: "",
        caps: &[],
        rbac_rev: &rbac_rev,
        op_id: "",
        payload_cbor: request_cbor,
        lifetime_ms: assertion::DEFAULT_LIFETIME_MS,
    })
}

/// Serves `AddonFileOpen` on this node: fetches the issuer's keys once when
/// they are unknown, then decides on the blocking pool. Returns the session
/// id and the file size, or the refusal to send back.
pub async fn open(
    from_node_id: &str,
    assertion_in: SessionAssertion,
    request_cbor: Vec<u8>,
    iroh: &Arc<IrohMeshManager>,
) -> Result<([u8; 16], u64), ProtocolError> {
    let state = crate::code_studio::remote_proxy::node_state()
        .cloned()
        .ok_or_else(not_found)?;
    let verify_input = assertion::VerifyInput {
        channel_peer_id: from_node_id,
        local_node_id: &state.local_node_id,
        payload_cbor: &request_cbor,
        now_unix_ms: crate::services::mesh_keys::now_unix_ms(),
    };
    if let Err(assertion::AssertionError::UnknownKey { .. }) =
        assertion::verify_claims(&assertion_in, &verify_input)
    {
        crate::code_studio::remote_proxy::fetch_peer_assertion_keys(from_node_id, iroh).await;
    }
    let from = from_node_id.to_string();
    tokio::task::spawn_blocking(move || {
        let access = |addon_id: &str, org_id: &str, input: &FileAccessInput| match crate::collab::hooks::exports()
        {
            Some(exports) => exports.file_access(addon_id, org_id, input),
            None => Err(anyhow::anyhow!("addon exports are not wired")),
        };
        let env = HolderEnv {
            db: &state.db,
            local_node_id: &state.local_node_id,
            access: &access,
        };
        open_session(&env, &from, &assertion_in, &request_cbor)
    })
    .await
    .map_err(|_| not_found())?
}

/// Every check of an open, in order; the first that fails names the refusal
/// for the audit row. The asking node only ever sees `NotFound`.
pub fn open_session(
    env: &HolderEnv<'_>,
    from_node_id: &str,
    assertion_in: &SessionAssertion,
    request_cbor: &[u8],
) -> Result<([u8; 16], u64), ProtocolError> {
    let mut file_id = String::new();
    let mut addon_id = None;
    let outcome = decide(
        env,
        from_node_id,
        assertion_in,
        request_cbor,
        &mut file_id,
        &mut addon_id,
    );
    let (result, detail) = match &outcome {
        Ok(_) => ("ok", "served"),
        Err(kind) => ("denied", *kind),
    };
    let _ = crate::db::repository::log_audit_full(
        env.db,
        Some(&assertion_in.sub),
        addon_id.as_deref(),
        "addon_file.serve_open",
        Some("addon_file"),
        Some(&file_id),
        Some(detail),
        if outcome.is_ok() { "info" } else { "warning" },
        "B",
        Some(result),
        Some(&assertion_in.org),
        None,
        Some(env.local_node_id),
    );
    outcome.map_err(|_| not_found())
}

fn decide(
    env: &HolderEnv<'_>,
    from_node_id: &str,
    assertion_in: &SessionAssertion,
    request_cbor: &[u8],
    file_id_out: &mut String,
    addon_out: &mut Option<String>,
) -> Result<([u8; 16], u64), &'static str> {
    let verify_input = assertion::VerifyInput {
        channel_peer_id: from_node_id,
        local_node_id: env.local_node_id,
        payload_cbor: request_cbor,
        now_unix_ms: crate::services::mesh_keys::now_unix_ms(),
    };
    let verified =
        assertion::verify(env.db, assertion_in, &verify_input).map_err(|_| "assertion")?;
    if verified.workspace_id != ADDON_FILE_SCOPE
        || !verified.op_id.is_empty()
        || !verified.session_id.is_empty()
    {
        return Err("assertion_scope");
    }
    let request: FileFetchOpen = minicbor::decode(request_cbor).map_err(|_| "request")?;
    *file_id_out = request.file_id.clone();
    *addon_out = Some(request.instance_id.clone());
    if request.org_id != verified.org_id {
        return Err("org");
    }
    let installed = crate::addon::fs_sandbox::validate_addon_id(&request.instance_id).is_ok()
        && crate::db::repository::get_addon(env.db, &request.instance_id)
            .ok()
            .flatten()
            .is_some()
        && crate::addon::fs_sandbox::addon_data_dir_no_create(
            &request.org_id,
            &request.instance_id,
        )
        .is_ok_and(|dir| dir.join("files").is_dir());
    if !installed {
        return Err("instance");
    }
    let row = live_row(
        &request.org_id,
        &request.instance_id,
        &request.store,
        &request.file_id,
        &hex::encode(request.sha256.0),
    )
    .ok_or("file")?;
    let pool = crate::addon::storage_sql::open_addon_db(&request.org_id, &request.instance_id)
        .map_err(|_| "file")?;
    let decl = pool.file_store(&request.store).ok_or("file")?;
    let allowed = crate::db::repository::can_node_receive_sync_resource(
        env.db,
        from_node_id,
        &request.org_id,
        &request.instance_id,
        &decl.table,
        &row.id,
    )
    .is_ok_and(|decision| decision.allowed);
    if !allowed {
        return Err("sync_policy");
    }
    let input = FileAccessInput {
        store: decl.name.clone(),
        queries: vec![FileAccessQuery {
            scope_id: row.scope_id.clone(),
            user_id: verified.user_id.clone(),
        }],
    };
    let granted = (env.access)(&request.instance_id, &request.org_id, &input).is_ok_and(|output| {
        output.answers.iter().any(|answer| {
            answer.scope_id == row.scope_id
                && answer.user_id == verified.user_id
                && answer.access == Some(FileAccess::Read)
        })
    });
    if !granted {
        return Err("addon_access");
    }

    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| "random")?;
    let mut map = sessions().lock();
    let now = Instant::now();
    map.retain(|_, s| s.expires > now);
    let from_peer = map.values().filter(|s| s.peer == from_node_id).count();
    if from_peer >= SESSIONS_PER_PEER || map.len() >= SESSIONS_TOTAL {
        return Err("session_limit");
    }
    map.insert(
        raw,
        Session {
            peer: from_node_id.to_string(),
            org_id: request.org_id,
            addon_id: request.instance_id,
            store: decl.name,
            file_id: row.id,
            sha256: row.sha256,
            size: row.size,
            expires: now + SESSION_TTL,
        },
    );
    Ok((raw, row.size))
}

/// The row of a live file whose bytes this node holds, when it still carries
/// `sha256`.
fn live_row(
    org_id: &str,
    addon_id: &str,
    store_name: &str,
    file_id: &str,
    sha256: &str,
) -> Option<FileRow> {
    let pool = crate::addon::storage_sql::open_addon_db(org_id, addon_id).ok()?;
    let decl = pool.file_store(store_name)?;
    let row = store::load_row(org_id, addon_id, &decl, file_id).ok()??;
    let dir = store::files_dir(org_id, addon_id).ok()?;
    (!row.deleted && row.sha256 == sha256 && store::blob_path(&dir, &row.sha256).is_file())
        .then_some(row)
}

/// Serves `AddonFileRange`: up to `len` bytes from `offset` of the file a
/// session of `from_node_id` opened. The file must still be the live one the
/// session was opened for; a session of another node does not exist here.
pub fn range(
    from_node_id: &str,
    session_id: &[u8],
    offset: u64,
    len: u32,
) -> Result<Vec<u8>, ProtocolError> {
    let key: [u8; 16] = session_id.try_into().map_err(|_| not_found())?;
    let (org_id, addon_id, store_name, file_id, sha256, size) = {
        let map = sessions().lock();
        let session = map
            .get(&key)
            .filter(|s| s.peer == from_node_id && s.expires > Instant::now())
            .ok_or_else(not_found)?;
        (
            session.org_id.clone(),
            session.addon_id.clone(),
            session.store.clone(),
            session.file_id.clone(),
            session.sha256.clone(),
            session.size,
        )
    };
    if len == 0 || len > ADDON_FILE_RANGE_MAX_BYTES || offset > size {
        return Err(ProtocolError::bad_request("range outside the file"));
    }
    live_row(&org_id, &addon_id, &store_name, &file_id, &sha256).ok_or_else(not_found)?;
    let dir = store::files_dir(&org_id, &addon_id).map_err(|_| not_found())?;
    let bytes = store::read_range(&dir, &sha256, offset, len).map_err(|_| not_found())?;
    store::touch(&dir, &sha256);
    Ok(bytes)
}

/// A core database where `user` is an org admin of the default org, the
/// reader node may receive every resource, and `addon` is installed.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::services::org::repo as org_repo;

    pub const READER: &str = "node-reader";
    pub const HOLDER: &str = "node-holder";

    pub fn core_db(dir: &std::path::Path, addon_id: &str) -> (DbPool, String) {
        let db = crate::db::init(&dir.join("core.db")).expect("db");
        let user = uuid::Uuid::new_v4().to_string();
        let role = org_repo::list_roles(&db)
            .expect("roles")
            .into_iter()
            .find(|r| r.name == "org_admin")
            .expect("org_admin")
            .role_id;
        org_repo::add_membership(&db, super::super::testing::ORG, &user, &role, &user)
            .expect("membership");
        crate::db::repository::upsert_sync_node_identity(
            &db,
            READER,
            "pub",
            "ed25519",
            "Reader",
            "authority",
            "trusted",
            None,
            "authority",
        )
        .expect("reader node");
        db.write()
            .expect("db")
            .execute(
                "INSERT INTO addons (addon_id, name, version, package_id, package_version) \
                 VALUES (?1, ?1, '0.1.0', ?1, '0.1.0')",
                [addon_id],
            )
            .expect("addon row");
        (db, user)
    }

    /// The opening request a reader sends with its assertion.
    pub fn open_request(addon_id: &str, file_id: &str, sha: &str) -> Vec<u8> {
        let mut digest = [0u8; 32];
        hex::decode_to_slice(sha, &mut digest).expect("sha");
        minicbor::to_vec(FileFetchOpen {
            org_id: super::super::testing::ORG.into(),
            instance_id: addon_id.into(),
            store: "attachments".into(),
            file_id: file_id.into(),
            sha256: tentaflow_sdk_spec::protocol::ids::Hash32(digest),
        })
        .expect("cbor")
    }

    /// `on_file_access` that lets `user` read scope `n1` only, asked in the
    /// organization the test files live in.
    pub fn grants(
        user: &str,
    ) -> impl Fn(&str, &str, &FileAccessInput) -> anyhow::Result<FileAccessOutput> + Sync + '_ {
        move |_, org_id, input| {
            Ok(FileAccessOutput {
                answers: input
                    .queries
                    .iter()
                    .map(|q| tentaflow_sdk_spec::FileAccessAnswer {
                        scope_id: q.scope_id.clone(),
                        user_id: q.user_id.clone(),
                        access: (org_id == crate::addon::files::testing::ORG
                            && q.scope_id == "n1"
                            && q.user_id == user)
                            .then_some(FileAccess::Read),
                    })
                    .collect(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{core_db, grants, open_request, HOLDER, READER};
    use super::*;
    use crate::addon::files::testing::{commit_as, decl, instance, stage, with_home, ORG};
    use sha2::Digest;

    /// A holder opens a file only for a reader its addon lets read the scope,
    /// on a node its policy sends the file to, with an assertion minted for
    /// file fetches; an unknown id, another digest and a tombstone are
    /// refused the same way, so nothing can be probed.
    #[test]
    fn file_open_refused_without_addon_access() {
        with_home(|home| {
            let addon = instance("files-serve");
            let (db, user) = core_db(home, &addon);
            let bytes = b"holder bytes".to_vec();
            let sha = hex::encode(sha2::Sha256::digest(&bytes));
            let file = commit_as(&addon, &stage(&addon, &user, "up", &bytes), "n1", &user)
                .expect("commit");
            let other_scope = commit_as(&addon, &stage(&addon, &user, "up2", b"x"), "n2", &user)
                .expect("commit n2");
            let access = grants(&user);
            let env = HolderEnv {
                db: &db,
                local_node_id: HOLDER,
                access: &access,
            };
            let open_as = |from: &str, workspace: &str, request: &[u8]| {
                let rev = assertion::rbac_revision(&db, &user, ORG, workspace).expect("rev");
                let minted = assertion::issue(&assertion::IssueRequest {
                    local_node_id: from,
                    user_id: &user,
                    owner_node_id: HOLDER,
                    org_id: ORG,
                    workspace_id: workspace,
                    session_id: "",
                    caps: &[],
                    rbac_rev: &rev,
                    op_id: "",
                    payload_cbor: request,
                    lifetime_ms: assertion::DEFAULT_LIFETIME_MS,
                })
                .expect("issue");
                assertion::ingest_peer_keys(from, &assertion::local_advertise());
                open_session(&env, from, &minted, request)
            };
            let refused = |result: Result<([u8; 16], u64), ProtocolError>| matches!(result, Err(e) if e.code == ProtocolErrorCode::NotFound);

            let good = open_request(&addon, &file, &sha);
            assert!(
                refused(open_as(READER, "app-route", &good)),
                "another scope"
            );
            assert!(
                refused(open_as("node-outside", ADDON_FILE_SCOPE, &good)),
                "policy"
            );
            let wrong_sha = open_request(&addon, &file, &"0".repeat(64));
            assert!(refused(open_as(READER, ADDON_FILE_SCOPE, &wrong_sha)));
            let unknown = open_request(&addon, &"f".repeat(64), &sha);
            assert!(refused(open_as(READER, ADDON_FILE_SCOPE, &unknown)));
            let x_sha = hex::encode(sha2::Sha256::digest(b"x"));
            let denied = open_request(&addon, &other_scope, &x_sha);
            assert!(
                refused(open_as(READER, ADDON_FILE_SCOPE, &denied)),
                "addon denies"
            );

            let (session, size) = open_as(READER, ADDON_FILE_SCOPE, &good).expect("open");
            assert_eq!(size, bytes.len() as u64);
            assert_eq!(range(READER, &session, 0, 1024).expect("range"), bytes);
            assert!(
                range("node-other", &session, 0, 1024).is_err(),
                "bound to its peer"
            );

            store::delete(
                ORG,
                &addon,
                &decl(),
                &tentaflow_sdk_spec::FileDeleteTarget::File { file_id: file },
                &user,
            )
            .expect("delete");
            assert!(
                range(READER, &session, 0, 1024).is_err(),
                "a tombstone stops a session"
            );
            assert!(
                refused(open_as(READER, ADDON_FILE_SCOPE, &good)),
                "tombstone"
            );
        });
    }
}
