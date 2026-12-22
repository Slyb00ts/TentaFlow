// ===== File: server_call.rs - Authorized panel RPC on pinned addon workers =====

mod idempotency;

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_sdk_spec::protocol::ui::action::{ActionStatus, ServerCall};
use tentaflow_sdk_spec::protocol::ui::client_module::{
    decode_server_fns, ServerFnDescriptor, AUTH_REPLAY_ALLOW, AUTH_REPLAY_EXPORT_PREFIX,
    FN_RC_BAD_INPUT, FN_RC_OK, FN_RC_OUTPUT_TOO_SMALL, SERVER_FN_EXPORT_PREFIX,
};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::{validate_canonical, ErrorCode};

use super::ui_session::{
    session_sees_addon, LaneTicket, ReadIntent, SessionRegistry, SupersedeKey, UiCallKind,
    UiCallStamp,
};
use super::{
    bundled, runtime, AddonCallProvenance, AddonInstance, AddonManager, AddonUnloaded,
    DEFAULT_FUEL_LIMIT,
};
use crate::db::{repository, DbPool};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::dispatch::ui_lanes::action_deadline;
pub(crate) use idempotency::{clock_rollback_total, prune, recover};
use idempotency::{Claim, Mutation};

type Result<T> = std::result::Result<T, ActionStatus>;

fn refused(code: ErrorCode) -> ActionStatus {
    ActionStatus::Rejected {
        error_code: code.as_u16(),
        reason: "server call refused".into(),
    }
}

fn failed(code: ErrorCode) -> ActionStatus {
    ActionStatus::Error {
        error_code: code.as_u16(),
        message: "server call failed".into(),
    }
}

fn unavailable() -> ActionStatus {
    refused(ErrorCode::CapabilityNotGranted)
}

fn internal() -> ActionStatus {
    failed(ErrorCode::InternalError)
}

#[derive(Default)]
pub(super) struct Rates(Mutex<HashMap<(String, String, String), VecDeque<Instant>>>);

impl Rates {
    fn charge(&self, user: &str, call: &ServerCall, limit: u16) -> Result<()> {
        let mut rates = self.0.lock();
        let now = Instant::now();
        let recent = |t: &Instant| now.duration_since(*t) < Duration::from_secs(1);
        rates.retain(|_, times| times.back().is_some_and(recent));
        let times = rates
            .entry((user.into(), call.addon_id.clone(), call.name.clone()))
            .or_default();
        while times.front().is_some_and(|t| !recent(t)) {
            times.pop_front();
        }
        if times.len() >= limit as usize {
            return Err(ActionStatus::RateLimited {
                retry_after_ms: 1000,
            });
        }
        times.push_back(now);
        Ok(())
    }
}

pub(crate) struct Rpc {
    pub stamp: UiCallStamp,
    call: std::sync::Arc<ServerCall>,
    user: String,
    login: uuid::Uuid,
    package: &'static bundled::LocalBundle,
    function: ServerFnDescriptor,
}

impl Rpc {
    pub fn admit(
        manager: &AddonManager,
        sessions: &SessionRegistry,
        connection_id: u64,
        user: &str,
        org: &str,
        intent: u64,
        call: std::sync::Arc<ServerCall>,
    ) -> Result<Self> {
        let ticket = LaneTicket::new();
        ticket.pin(manager.code_generation(&call.addon_id));
        if manager.runtime_state(&call.addon_id).is_some() {
            return Err(refused(ErrorCode::AddonUnloaded));
        }
        let package = bundled::client_code_admitted(&manager.db, &call.addon_id)
            .map_err(|e| {
                tracing::warn!(addon = %call.addon_id, error = %format_args!("{e:#}"), "server package admission failed");
                unavailable()
            })?
            .ok_or_else(unavailable)?;
        let function = decode_server_fns(package.addon.server_fns_cbor)
            .map_err(|_| unavailable())?
            .into_iter()
            .find(|f| f.name == call.name)
            .ok_or_else(|| refused(ErrorCode::UnknownAction))?;
        if let Some(rate) = function.rate_per_s {
            manager.server_rates.charge(user, &call, rate)?;
        }
        let login = sessions
            .get(connection_id)
            .and_then(|c| c.login.get().copied())
            .ok_or_else(|| refused(ErrorCode::AuthInvalid))?;
        let rpc = Self {
            stamp: UiCallStamp {
                connection_id,
                org_id: org.into(),
                panel_id: call.panel_id.clone(),
                panel_epoch: call.panel_epoch,
                intent,
                kind: UiCallKind::ServerCall,
                lane: function.lane,
                supersede_key: Some(SupersedeKey::ServerFn(call.name.clone())),
                ticket,
            },
            call,
            user: user.into(),
            login,
            package,
            function,
        };
        rpc.check(manager, sessions, None)?;
        Ok(rpc)
    }

    fn check(
        &self,
        manager: &AddonManager,
        sessions: &SessionRegistry,
        worker: Option<&AddonInstance>,
    ) -> Result<()> {
        let call = &self.call;
        let addon = &call.addon_id;
        let stamp = &self.stamp;
        let pin = stamp.ticket.pinned().ok_or_else(unavailable)?;
        if manager.runtime_state(addon).is_some() || manager.code_generation(addon) != pin {
            return Err(refused(ErrorCode::AddonUnloaded));
        }
        if stamp.ticket.is_superseded() {
            return Err(refused(ErrorCode::ActionSuperseded));
        }
        let connection = sessions
            .get(stamp.connection_id)
            .filter(|c| c.belongs_to(&self.user, &stamp.org_id))
            .ok_or_else(|| refused(ErrorCode::AuthInvalid))?;
        if connection.login.get() != Some(&self.login) {
            return Err(refused(ErrorCode::AuthInvalid));
        }
        {
            let session = connection.lock();
            if !session.is_ready_at(addon, &call.panel_id, call.panel_epoch) {
                return Err(refused(ErrorCode::StalePanelEpoch));
            }
            let panel = session
                .panel_at_epoch(addon, &call.panel_id, call.panel_epoch)
                .map_err(|_| refused(ErrorCode::StalePanelEpoch))?;
            if stamp.lane == ActionLane::Latest && !self.function.mutates {
                stamp.ticket.read.get_or_init(|| ReadIntent {
                    epoch: stamp.panel_epoch,
                    intent: stamp.intent,
                    cancelled: panel.reads.child_token(),
                });
            }
            if !self.package.addon.client_wasm_bytes.is_empty()
                && !matches!(&panel.client, Some(Ok(module)) if module.generation == pin && module.server_fns.iter().any(|f| f.name == call.name))
            {
                return Err(unavailable());
            }
        }
        let log_check = |e: &anyhow::Error| {
            tracing::warn!(addon = %addon, function = %call.name, error = %format_args!("{e:#}"), "server call check failed");
        };
        if repository::get_addon_enabled(&manager.db, addon)
            .inspect_err(log_check)
            .map_err(|_| unavailable())?
            != Some(true)
        {
            return Err(refused(ErrorCode::AddonUnloaded));
        }
        let account = repository::get_user_account_by_id(&manager.db, &self.user)
            .inspect_err(log_check)
            .map_err(|_| refused(ErrorCode::PermissionDenied))?
            .filter(|a| a.is_active && !a.must_change_password)
            .ok_or_else(|| refused(ErrorCode::PermissionDenied))?;
        if !repository::is_active_org_member(&manager.db, &stamp.org_id, &self.user)
            .inspect_err(log_check)
            .map_err(|_| refused(ErrorCode::PermissionDenied))?
            || !session_sees_addon(
                &manager.db,
                addon,
                &self.user,
                connection.is_admin && (account.is_admin || account.role == "admin"),
            )
            || !manager
                .permission_checker
                .check(addon, &self.user, "ui", None)
                .is_granted()
        {
            return Err(refused(ErrorCode::PermissionDenied));
        }
        if call.args.len() > self.function.max_arg_bytes as usize {
            return Err(refused(ErrorCode::MessageTooLarge));
        }
        if call.idempotency_key.is_some() != self.function.mutates
            || validate_canonical(&call.args).is_err()
        {
            return Err(refused(ErrorCode::TypeMismatch));
        }
        let generation = manager.pool_generation(addon);
        let (bundle, code) = if let Some(worker) = worker {
            if worker.generation != generation {
                return Err(unavailable());
            }
            (
                worker.server_bundle,
                worker.store.data().call_provenance.code_generation,
            )
        } else {
            let module = manager
                .get_or_compile_module(addon, generation)
                .inspect_err(log_check)
                .map_err(|_| unavailable())?;
            (module.server_bundle, module.code_generation)
        };
        // Pointer identity also binds the descriptor and the approval hash.
        // No DB row or package path supplies any of these bytes.
        if code != pin
            || !bundle.is_some_and(|b| std::ptr::eq(b, self.package.addon))
            || !bundled::client_code_admitted(&manager.db, addon)
                .inspect_err(log_check)
                .map_err(|_| unavailable())?
                .is_some_and(|p| std::ptr::eq(p, self.package))
        {
            return Err(unavailable());
        }
        if !manager.pin_admits(addon, pin, generation) {
            return Err(refused(ErrorCode::AddonUnloaded));
        }
        if stamp.ticket.is_superseded() {
            return Err(refused(ErrorCode::ActionSuperseded));
        }
        if !connection
            .lock()
            .is_ready_at(addon, &call.panel_id, call.panel_epoch)
        {
            return Err(refused(ErrorCode::StalePanelEpoch));
        }
        Ok(())
    }

    pub fn run(&self, manager: &AddonManager, sessions: &SessionRegistry) -> Result<Vec<u8>> {
        self.check(manager, sessions, None)?;
        let mutation = self.call.idempotency_key.as_ref().map(|key| Mutation {
            org: &self.stamp.org_id,
            user: &self.user,
            login: self.login,
            call: &self.call,
            key: key.as_bytes(),
            bundle_hash: &self.package.hash,
        });
        let replay = if let Some(mutation) = &mutation {
            match mutation
                .claim(&manager.db, || chrono::Utc::now().timestamp_millis())
                .map_err(|e| {
                    tracing::warn!(addon = %self.call.addon_id, function = %self.call.name, error = %e, "mutation claim failed");
                    internal()
                })?
            {
                Claim::Refused(code) => return Err(refused(code)),
                Claim::Full => return Err(ActionStatus::RateLimited {
                    retry_after_ms: 3_600_000,
                }),
                Claim::Replay(bytes) => Some(bytes),
                Claim::Execute => None,
            }
        } else {
            None
        };
        let auth = replay.is_some();
        let mut entered = false;
        let mut result = self.execute(manager, sessions, replay, &mut entered);
        if let Some(mutation) = mutation.filter(|_| !auth) {
            if !entered {
                if let Err(e) = mutation.release(&manager.db) {
                    tracing::warn!(addon = %self.call.addon_id, function = %self.call.name, error = %e, "unused mutation reservation retained");
                }
                return result;
            }
            let status = match &result {
                Ok(_) => "done",
                Err(ActionStatus::Rejected { error_code, .. })
                    if *error_code == ErrorCode::TypeMismatch.as_u16() =>
                {
                    "failed"
                }
                Err(_) => "unknown",
            };
            if let Err(e) = mutation.finish(&manager.db, status, result.as_deref().ok()) {
                tracing::warn!(addon = %self.call.addon_id, function = %self.call.name, error = %e, "mutation result not saved");
                // Even if storage stays unavailable, running excludes duplicates until startup.
                if let Err(e) = mutation.finish(&manager.db, "unknown", None) {
                    tracing::warn!(addon = %self.call.addon_id, function = %self.call.name, error = %e, "mutation reservation not retired");
                }
                result = Err(internal());
            }
        }
        if entered || auth {
            let action = if auth { "server.replay" } else { "server.call" };
            let resource = format!("ui.{}.{}", self.call.panel_id, self.call.name);
            let error = match &result {
                Err(
                    ActionStatus::Error { error_code, .. }
                    | ActionStatus::Rejected { error_code, .. },
                ) => Some(error_code.to_string()),
                _ => None,
            };
            manager.log_audit(
                &self.call.addon_id,
                &self.user,
                action,
                Some(&resource),
                error.as_deref(),
            );
        }
        // Both persistence and audit can wait behind a writer. An executed
        // call whose result can no longer be delivered must not look unstarted.
        let bytes = result?;
        self.check(manager, sessions, None)
            .map_err(|status| match status {
                ActionStatus::Rejected { error_code, .. } => ActionStatus::Error {
                    error_code,
                    message: "server reply withheld".into(),
                },
                other => other,
            })?;
        Ok(bytes)
    }

    fn execute(
        &self,
        manager: &AddonManager,
        sessions: &SessionRegistry,
        replay: Option<Vec<u8>>,
        entered: &mut bool,
    ) -> Result<Vec<u8>> {
        let addon = &self.call.addon_id;
        let mut stamp = self.stamp.clone();
        if replay.is_some() {
            stamp.kind = UiCallKind::AuthReplay;
        }
        let (mut worker, ephemeral) = manager
            .acquire_instance(
                addon,
                &self.stamp.org_id,
                Some(self.user.clone()),
                false,
                AddonCallProvenance::ui(stamp),
                super::POOL_WAIT,
            )
            .map_err(|e| {
                if e.is::<AddonUnloaded>() {
                    refused(ErrorCode::AddonUnloaded)
                } else {
                    if let Some(cause) = e.downcast_ref::<rusqlite::Error>() {
                        tracing::warn!(addon = %addon, function = %self.call.name, error = %cause, "worker database lookup failed");
                    }
                    unavailable()
                }
            })?;
        let outcome = self.check(manager, sessions, Some(&worker));
        if let Err(status) = outcome {
            manager.release_instance(addon, worker, ephemeral);
            return Err(status);
        }
        let auth = replay.is_some();
        let (result, reusable) = self.invoke(&mut worker, auth, entered, |worker| {
            self.check(manager, sessions, Some(worker))
        });
        let result = result.and_then(|output| {
            let bytes = replay.unwrap_or(output);
            if bytes.len() > self.function.max_reply_bytes as usize
                || validate_canonical(&bytes).is_err()
            {
                return Err(internal());
            }
            Ok(bytes)
        });
        if reusable {
            manager.release_instance(addon, worker, ephemeral);
        } else {
            manager.discard_instance(addon, worker, ephemeral);
        }
        result
    }

    fn guest_call<T>(
        &self,
        worker: &mut AddonInstance,
        call: impl FnOnce(
            &mut runtime::WasmStore<super::AddonState>,
        ) -> std::result::Result<T, runtime::WasmError>,
    ) -> std::result::Result<T, runtime::WasmError> {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::set_call_epoch_deadline(
            &mut worker.store,
            Some(action_deadline(self.stamp.lane).as_millis() as u64),
        );
        let result = call(&mut worker.store);
        // Core checks must not consume the next guest budget, and a late
        // return must not interrupt the allocator halfway through dealloc.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::clear_call_epoch_deadline(&mut worker.store);
        result
    }

    fn invoke(
        &self,
        worker: &mut AddonInstance,
        auth: bool,
        entered: &mut bool,
        before_export: impl FnOnce(&AddonInstance) -> Result<()>,
    ) -> (Result<Vec<u8>>, bool) {
        if runtime::refuel_store(&mut worker.store, DEFAULT_FUEL_LIMIT).is_err() {
            return (Err(internal()), false);
        }
        let mut reusable = false;
        let start = Instant::now();
        let denied = || refused(ErrorCode::PermissionDenied);
        let trap = |phase: &str, e: runtime::WasmError| {
            let timeout = runtime::is_deadline_trap(&e);
            // Only the engine trap code is safe to log. Host errors can contain payloads.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let class = e.downcast_ref::<wasmtime::Trap>();
            #[cfg(any(target_os = "ios", target_os = "android"))]
            let class = e.as_trap_code();
            tracing::warn!(
                addon = %self.call.addon_id,
                function = %self.call.name,
                phase,
                class = ?class,
                elapsed_ms = start.elapsed().as_millis() as u64,
                "server guest call trapped"
            );
            if auth {
                denied()
            } else if timeout {
                failed(ErrorCode::AddonTimeout)
            } else {
                internal()
            }
        };
        let result = (|| {
            let alloc = worker
                .instance
                .get_typed_func::<i32, i32>(&mut worker.store, "alloc")
                .map_err(|_| internal())?;
            let free = worker
                .instance
                .get_typed_func::<(i32, i32), ()>(&mut worker.store, "dealloc")
                .map_err(|_| internal())?;
            let memory = worker
                .instance
                .get_memory(&mut worker.store, "memory")
                .ok_or_else(internal)?;
            let len = self.call.args.len() as i32;
            let cap = self.function.max_reply_bytes as i32;
            // Allocate once. The result length is aligned even for odd-sized arguments.
            let size = 4 + len + if auth { 0 } else { cap };
            let base = self
                .guest_call(worker, |store| alloc.call(store, size))
                .map_err(|e| trap("alloc", e))?;
            let end = base
                .checked_add(size)
                .filter(|&n| base > 0 && n as usize <= memory.data(&worker.store).len())
                .ok_or_else(internal)?;
            let args = base + 4;
            let out = args + len;
            memory.data_mut(&mut worker.store)[args as usize..out as usize]
                .copy_from_slice(&self.call.args);
            let result = if let Err(status) = before_export(worker) {
                Err(status)
            } else if auth {
                let export = format!("{AUTH_REPLAY_EXPORT_PREFIX}{}", self.call.name);
                let authorize = worker
                    .instance
                    .get_typed_func::<(i32, i32), i32>(&mut worker.store, &export)
                    .map_err(|_| denied())?;
                *entered = true;
                if self
                    .guest_call(worker, |store| authorize.call(store, (args, len)))
                    .map_err(|e| trap("authorize", e))?
                    != AUTH_REPLAY_ALLOW
                {
                    Err(denied())
                } else {
                    Ok(Vec::new())
                }
            } else {
                let export = format!("{SERVER_FN_EXPORT_PREFIX}{}", self.call.name);
                let function = worker
                    .instance
                    .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut worker.store, &export)
                    .map_err(|_| unavailable())?;
                *entered = true;
                match self
                    .guest_call(worker, |store| {
                        function.call(store, (args, len, out, cap, base))
                    })
                    .map_err(|e| trap("execute", e))?
                {
                    FN_RC_BAD_INPUT => Err(refused(ErrorCode::TypeMismatch)),
                    FN_RC_OUTPUT_TOO_SMALL => Err(failed(ErrorCode::MessageTooLarge)),
                    FN_RC_OK => {
                        let data = memory.data(&worker.store);
                        let written = u32::from_le_bytes(
                            data[base as usize..args as usize]
                                .try_into()
                                .map_err(|_| internal())?,
                        ) as usize;
                        data[out as usize..end as usize]
                            .get(..written)
                            .map(<[u8]>::to_vec)
                            .ok_or_else(|| failed(ErrorCode::MessageTooLarge))
                    }
                    _ => return Err(internal()),
                }
            };
            match free.call(&mut worker.store, (base, size)) {
                Ok(()) => reusable = true,
                Err(e) => {
                    trap("dealloc", e);
                }
            }
            result
        })();
        (result, reusable)
    }
}
