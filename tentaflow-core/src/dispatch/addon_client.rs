// ============ File: addon_client.rs - Deliver an approved client module over the dashboard stream. ============
use super::subscription::{
    push_chunk_async, push_end_async, StreamHandlerMeta, Subscription, SubscriptionEvent,
};
use super::{HandlerContext, SessionAuthKind};
use crate::addon::bundled::{self, LocalBundle};
use std::sync::Arc;
use tentaflow_protocol::{
    message_body::ADDON_CLIENT_MODULE_CHUNK_MAX, MessageBody, ProtocolError, ProtocolErrorCode,
    SessionAuth,
};

inventory::submit! {
    StreamHandlerMeta {
        variant_name: "AddonClientModuleRequest",
        required_auth: SessionAuthKind::UserSession,
        handler_fn: download,
    }
}

fn approved(
    req: MessageBody,
    ctx: &HandlerContext,
    packages: &[LocalBundle],
) -> Option<(Vec<u8>, Arc<[u8]>)> {
    let MessageBody::AddonClientModuleRequest { addon_id, sha256 } = req else {
        return None;
    };
    let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
        return None;
    };
    let caller = super::ui_channel::UiCaller {
        user_id: super::handlers::user_id_to_uuid(user_id),
        connection_id: ctx.connection_id,
        is_admin: super::handlers::session_is_admin(ctx),
        org_id: Some(ctx.org_context.as_ref()?.org_id.clone()),
    };
    let manager = ctx.state.addon_manager.as_ref()?;
    let generation = manager.code_generation(&addon_id);
    if manager.runtime_state(&addon_id).is_some()
        || !super::ui_channel::may_open_addon(&ctx.state, &caller, &addon_id)
    {
        return None;
    }
    let bytes = bundled::client_module(&ctx.state.db, &addon_id, &sha256, packages)?;
    if manager.runtime_state(&addon_id).is_some()
        || manager.code_generation(&addon_id) != generation
    {
        return None;
    }
    Some((sha256, bytes))
}

fn download(req: MessageBody, ctx: HandlerContext, sub: Arc<Subscription>) {
    tokio::spawn(async move {
        let module =
            tokio::task::spawn_blocking(move || approved(req, &ctx, bundled::local_packages()))
                .await
                .ok()
                .flatten();
        send_module(&sub, module).await;
    });
}

async fn send_module(sub: &Subscription, module: Option<(Vec<u8>, Arc<[u8]>)>) {
    let Some((sha256, bytes)) = module else {
        let error = ProtocolError::new(ProtocolErrorCode::AppUnavailable, "Unavailable");
        let _ = sub.tx.send(SubscriptionEvent::Error(error)).await;
        return;
    };
    let mut offset = 0;
    for data in bytes.chunks(ADDON_CLIENT_MODULE_CHUNK_MAX) {
        let last = offset + data.len() == bytes.len();
        let body = MessageBody::AddonClientModuleChunk {
            sha256: sha256.clone(),
            offset: offset as u32,
            total: bytes.len() as u32,
            data: data.to_vec(),
            last,
        };
        if last {
            let _ = push_end_async(sub, Some(body)).await;
            return;
        }
        if push_chunk_async(sub, body).await.is_err() {
            return;
        }
        offset += data.len();
    }
}

#[cfg(test)]
mod tests {
    use super::super::subscription::{SubscriptionKey, SubscriptionRegistry};
    use super::*;

    #[tokio::test]
    async fn module_request_rechecks_approval_and_requires_an_organization() {
        let dir = tempfile::tempdir().unwrap();
        let (db, packages) = bundled::client_fixture(dir.path());
        let mut state = crate::dispatch::state::AppState::for_test();
        let app = Arc::get_mut(&mut state).unwrap();
        app.db = db.clone();
        app.addon_manager = Some(Arc::new(
            crate::addon::AddonManager::new(db.clone(), app.settings_cipher.clone()).unwrap(),
        ));
        let mut ctx = crate::dispatch::test_handler_context(state, Some("admin"), None);
        let approve = |hash: &str| {
            db.write()
                .unwrap()
                .execute(
                    "UPDATE addons SET installed_bundle_hash=?1 WHERE addon_id='notes'",
                    [hash],
                )
                .unwrap();
        };
        approve(&packages[0].hash);
        let module = bundled::panel_client(&db, "notes", 0, &packages)
            .unwrap()
            .unwrap();
        let request = || MessageBody::AddonClientModuleRequest {
            addon_id: "notes".into(),
            sha256: module.sha256.as_bytes().to_vec(),
        };
        assert!(approved(request(), &ctx, &packages).is_none());
        ctx.org_context = Some(crate::services::rbac::OrgContext {
            user_id: super::super::handlers::user_id_to_uuid(&[7; 16]),
            org_id: "org-1".into(),
            role_id: "role-1".into(),
            permissions: Default::default(),
        });
        let (_, bytes) = approved(request(), &ctx, &packages).unwrap();
        assert_eq!(bytes.len(), module.size as usize);
        approve("");
        assert!(approved(request(), &ctx, &packages).is_none());
    }

    #[tokio::test]
    async fn module_delivery_is_bounded_and_ends_on_the_last_byte() {
        let registry = SubscriptionRegistry::new();
        let (sub, mut rx) = registry.create(SubscriptionKey::new(1, 1), None);
        let n = ADDON_CLIENT_MODULE_CHUNK_MAX;
        let bytes = vec![42; n + 1];
        let hash = vec![7; 32];
        send_module(&sub, Some((hash.clone(), bytes.clone().into()))).await;
        let mut received = Vec::new();
        for last in [false, true] {
            let body = match rx.recv().await.unwrap() {
                SubscriptionEvent::Chunk(body) if !last => body,
                SubscriptionEvent::End(Some(body)) if last => body,
                other => panic!("{other:?}"),
            };
            let MessageBody::AddonClientModuleChunk {
                sha256,
                offset,
                total,
                data,
                last: flag,
            } = body
            else {
                panic!()
            };
            assert_eq!(flag, last);
            assert_eq!(sha256, hash);
            assert_eq!(total as usize, bytes.len());
            assert_eq!(offset as usize, received.len());
            assert!(data.len() <= n);
            received.extend(data);
        }
        assert_eq!(received, bytes);
        send_module(&sub, None).await;
        assert!(
            matches!(rx.recv().await, Some(SubscriptionEvent::Error(e)) if e.code == ProtocolErrorCode::AppUnavailable)
        );
        assert!(rx.try_recv().is_err());
    }
}
