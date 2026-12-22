// =============================================================================
// File: addon/host_functions/sql.rs
// Purpose: thin WASM-ABI wrapper over `addon::storage_sql_exec`. It reads guest
//          memory, checks the permission (`sql.read` for sql_query /
//          sql_query_one, `sql.write` for sql_exec / sql_transaction), enforces
//          the 4 MB payload limit, runs the exec/query/transaction and writes
//          the result to the output buffer. Params and results are CBOR
//          (`tentaflow_sdk_spec::protocol::sql`). The manifest must declare
//          `[storage] sql = true`, otherwise the ABI fails closed.
//          Every call leaves a risk-class-A audit row (query hash only, never
//          parameters) through the durable `events::addon_audit_outbox`, so
//          the hash chain is computed off the request path. Pure SQL
//          execution, the DDL guard and the watchdog timeout live in
//          `storage_sql_exec`, which flow_runtime operators call without WASM.
// =============================================================================

#![allow(clippy::too_many_arguments)]

use serde_json::Value as JsonValue;
use tentaflow_sdk_spec::protocol::sql::{
    decode_params, SqlExecOutput, SqlTransactionInput, SqlTransactionOutput, SqlValue,
};

use super::abi_helpers::{enforce_payload_size, write_output_with_retry_semantics, PayloadKind};
use super::{
    audit_via_outbox, check_permission, get_memory, read_guest_bytes, read_guest_string,
    AddonState, WasmCaller, WasmMemory,
};
use crate::addon::errors::AbiError;
use crate::addon::storage_sql_exec::{
    exec_for_addon, is_ddl, parse_write_action_and_table, proxy_tables, query_for_addon,
    query_hash_short, query_one_for_addon, sql_value_to_json, transaction_for_addon,
    SqlWriteContext, StorageSqlError,
};
use crate::audit::RiskClass;
use crate::services::storage_proxy::{
    remote_sql_exec, remote_sql_query, remote_sql_transaction, sql_to_wire, RemoteSqlReply,
    DEFAULT_STORAGE_PROXY_TIMEOUT,
};
use tentaflow_protocol::mesh::{StorageProxyRequestKind, StorageProxyRequestPayload};

// =============================================================================
// sql_exec_v1
// =============================================================================

pub fn sql_exec_v1(
    mut caller: WasmCaller<'_, AddonState>,
    query_ptr: i32,
    query_len: i32,
    params_ptr: i32,
    params_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let _timer = crate::services::pipeline_rate::timer("host.sql_exec", &caller.data().addon_id);
    if enforce_payload_size(
        guest_len(query_len) + guest_len(params_len),
        PayloadKind::SqlCombined,
    )
    .is_err()
    {
        audit_sql(
            caller.data(),
            "sql.exec",
            AUDIT_HASH_OVERSIZE,
            "error",
            Some("payload too large"),
        );
        return AbiError::PayloadTooLarge.as_i32();
    }
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    let query = match read_guest_string(&memory, &caller, query_ptr, query_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };
    let params_cbor = match read_params(&memory, &caller, params_ptr, params_len) {
        Some(p) => p,
        None => return AbiError::Operation.as_i32(),
    };

    if !check_permission(caller.data(), "sql.write", None) {
        audit_sql(
            caller.data(),
            "sql.exec",
            &query_hash_short(&query),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }
    if !addon_has_sql_declared(caller.data()) {
        return AbiError::Permission.as_i32();
    }

    let params = match decode_params(&params_cbor) {
        Ok(p) if params_are_finite(&p) => p,
        _ => return AbiError::Operation.as_i32(),
    };
    let addon_id = caller.data().addon_id.clone();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());

    if let Err(e) = parse_write_action_and_table(&query) {
        return e.as_abi().as_i32();
    }
    let (table_name, target, epoch) =
        match sql_destination(caller.data(), &org_id, [query.as_str()]) {
            Ok(route) => route,
            Err(error) => return error.as_i32(),
        };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id: org_id.clone(),
            addon_id: addon_id.clone(),
            resource_type: table_name,
            resource_id: String::new(),
            actor_user_id: caller.data().user_id.clone(),
            kind: StorageProxyRequestKind::SqlExec {
                query: query.clone(),
                params: params.into_iter().map(sql_to_wire).collect(),
            },
        };
        match run_async(remote_sql_exec(
            iroh.as_ref(),
            &authority_node_id,
            request,
            DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok((rows_affected, last_insert_id)) => {
                audit_sql(
                    caller.data(),
                    "sql.exec",
                    &query_hash_short(&query),
                    "ok",
                    Some("central_authority"),
                );
                let response = SqlExecOutput {
                    rows_affected,
                    last_insert_id,
                };
                return write_cbor(
                    &memory,
                    &mut caller,
                    &response,
                    out_ptr,
                    out_cap,
                    out_len_ptr,
                );
            }
            Err(e) => {
                audit_sql(
                    caller.data(),
                    "sql.exec",
                    &query_hash_short(&query),
                    "error",
                    Some(&e.to_string()),
                );
                return proxy_error_to_abi(&e).as_i32();
            }
        }
    }

    let params = match params_to_json(params) {
        Some(p) => p,
        None => return AbiError::Operation.as_i32(),
    };
    let exec_timer = crate::services::pipeline_rate::timer("host.sql_exec_body", &addon_id);
    let result = exec_for_addon(
        &org_id,
        &addon_id,
        &query,
        &params,
        Some(SqlWriteContext {
            user_id: caller.data().user_id.clone(),
            policy: Some((&caller.data().db, epoch)),
        }),
    );
    drop(exec_timer);
    match result {
        Ok((rows_affected, last_insert_id)) => {
            audit_sql(
                caller.data(),
                "sql.exec",
                &query_hash_short(&query),
                "ok",
                None,
            );
            let response = SqlExecOutput {
                rows_affected,
                last_insert_id,
            };
            write_cbor(
                &memory,
                &mut caller,
                &response,
                out_ptr,
                out_cap,
                out_len_ptr,
            )
        }
        Err(e) => {
            audit_sql(
                caller.data(),
                "sql.exec",
                &query_hash_short(&query),
                if matches!(e, StorageSqlError::DdlBlocked) {
                    "denied"
                } else {
                    "error"
                },
                Some(&format!("{}", e)),
            );
            e.as_abi().as_i32()
        }
    }
}

// =============================================================================
// sql_query_v1
// =============================================================================

pub fn sql_query_v1(
    mut caller: WasmCaller<'_, AddonState>,
    query_ptr: i32,
    query_len: i32,
    params_ptr: i32,
    params_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let _timer = crate::services::pipeline_rate::timer("host.sql_query", &caller.data().addon_id);
    sql_query_inner(
        &mut caller,
        query_ptr,
        query_len,
        params_ptr,
        params_len,
        out_ptr,
        out_cap,
        out_len_ptr,
        "sql.query",
        false,
    )
}

pub fn sql_query_one_v1(
    mut caller: WasmCaller<'_, AddonState>,
    query_ptr: i32,
    query_len: i32,
    params_ptr: i32,
    params_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let _timer =
        crate::services::pipeline_rate::timer("host.sql_query_one", &caller.data().addon_id);
    sql_query_inner(
        &mut caller,
        query_ptr,
        query_len,
        params_ptr,
        params_len,
        out_ptr,
        out_cap,
        out_len_ptr,
        "sql.query_one",
        true,
    )
}

fn sql_query_inner(
    caller: &mut WasmCaller<'_, AddonState>,
    query_ptr: i32,
    query_len: i32,
    params_ptr: i32,
    params_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    action: &'static str,
    one: bool,
) -> i32 {
    if enforce_payload_size(
        guest_len(query_len) + guest_len(params_len),
        PayloadKind::SqlCombined,
    )
    .is_err()
    {
        audit_sql(
            caller.data(),
            action,
            AUDIT_HASH_OVERSIZE,
            "error",
            Some("payload too large"),
        );
        return AbiError::PayloadTooLarge.as_i32();
    }
    let memory = match get_memory(caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    let query = match read_guest_string(&memory, caller, query_ptr, query_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };
    let params_cbor = match read_params(&memory, caller, params_ptr, params_len) {
        Some(p) => p,
        None => return AbiError::Operation.as_i32(),
    };

    if !check_permission(caller.data(), "sql.read", None) {
        audit_sql(
            caller.data(),
            action,
            &query_hash_short(&query),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }
    if !addon_has_sql_declared(caller.data()) {
        return AbiError::Permission.as_i32();
    }

    let params = match decode_params(&params_cbor) {
        Ok(p) if params_are_finite(&p) => p,
        _ => return AbiError::Operation.as_i32(),
    };
    let addon_id = caller.data().addon_id.clone();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
    let (resource_type, target, _) = match sql_destination(caller.data(), &org_id, [query.as_str()])
    {
        Ok(route) => route,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id: org_id.clone(),
            addon_id: addon_id.clone(),
            resource_type,
            resource_id: String::new(),
            actor_user_id: caller.data().user_id.clone(),
            kind: StorageProxyRequestKind::SqlQuery {
                query: query.clone(),
                params: params.into_iter().map(sql_to_wire).collect(),
                one,
                limit: None,
            },
        };
        match run_async(remote_sql_query(
            iroh.as_ref(),
            &authority_node_id,
            request,
            DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(reply) => {
                audit_sql(
                    caller.data(),
                    action,
                    &query_hash_short(&query),
                    "ok",
                    Some("central_authority"),
                );
                return match reply {
                    RemoteSqlReply::Rows(rows) => {
                        write_cbor(&memory, caller, &rows, out_ptr, out_cap, out_len_ptr)
                    }
                    RemoteSqlReply::One(row) => {
                        write_cbor(&memory, caller, &row, out_ptr, out_cap, out_len_ptr)
                    }
                };
            }
            Err(e) => {
                audit_sql(
                    caller.data(),
                    action,
                    &query_hash_short(&query),
                    "error",
                    Some(&e.to_string()),
                );
                return proxy_error_to_abi(&e).as_i32();
            }
        }
    }
    let params = match params_to_json(params) {
        Some(p) => p,
        None => return AbiError::Operation.as_i32(),
    };
    let query_timer = crate::services::pipeline_rate::timer("host.sql_query_body", &addon_id);
    let result = if one {
        query_one_for_addon(&org_id, &addon_id, &query, &params).map(|row| minicbor::to_vec(&row))
    } else {
        query_for_addon(&org_id, &addon_id, &query, &params, None)
            .map(|rows| minicbor::to_vec(&rows))
    };
    drop(query_timer);
    match result {
        Ok(encoded) => {
            audit_sql(caller.data(), action, &query_hash_short(&query), "ok", None);
            let Ok(bytes) = encoded else {
                return AbiError::Operation.as_i32();
            };
            write_output_with_retry_semantics(
                &memory,
                caller,
                &bytes,
                out_ptr,
                out_cap,
                out_len_ptr,
            )
        }
        Err(e) => {
            let outcome = if matches!(
                e,
                StorageSqlError::NotReadOnly | StorageSqlError::DdlBlocked
            ) {
                "denied"
            } else {
                "error"
            };
            audit_sql(
                caller.data(),
                action,
                &query_hash_short(&query),
                outcome,
                Some(&format!("{}", e)),
            );
            e.as_abi().as_i32()
        }
    }
}

// =============================================================================
// sql_transaction_v1
// =============================================================================

pub fn sql_transaction_v1(
    mut caller: WasmCaller<'_, AddonState>,
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    if enforce_payload_size(guest_len(input_len), PayloadKind::SqlCombined).is_err() {
        audit_sql(
            caller.data(),
            "sql.transaction",
            AUDIT_HASH_OVERSIZE,
            "error",
            Some("payload too large"),
        );
        return AbiError::PayloadTooLarge.as_i32();
    }
    // Authorization comes before decoding: an addon without `sql.write` must
    // not get the host to parse its CBOR at all.
    if !check_permission(caller.data(), "sql.write", None) {
        audit_sql(
            caller.data(),
            "sql.transaction",
            AUDIT_HASH_UNDECODED,
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }
    if !addon_has_sql_declared(caller.data()) {
        return AbiError::Permission.as_i32();
    }
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    let decoded = match read_guest_bytes(&memory, &caller, input_ptr, input_len) {
        Some(bytes) => minicbor::decode::<SqlTransactionInput>(bytes).ok(),
        None => return AbiError::Operation.as_i32(),
    };
    let Some(payload) = decoded else {
        audit_sql(
            caller.data(),
            "sql.transaction",
            AUDIT_HASH_UNDECODED,
            "error",
            Some("malformed transaction input"),
        );
        return AbiError::Operation.as_i32();
    };
    // The audit hash covers the statement texts only, never their params.
    let statements_hash = query_hash_short(
        &payload
            .statements
            .iter()
            .map(|s| s.query.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );

    // DDL is rejected here, before dispatch, so the audit row reads
    // action='sql.transaction' result='denied'.
    if payload.statements.iter().any(|s| is_ddl(&s.query)) {
        audit_sql(
            caller.data(),
            "sql.transaction",
            &statements_hash,
            "denied",
            Some("DDL w transakcji blocked"),
        );
        return AbiError::Permission.as_i32();
    }

    let addon_id = caller.data().addon_id.clone();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
    for statement in &payload.statements {
        if !params_are_finite(&statement.params) {
            return AbiError::Operation.as_i32();
        }
        if let Err(error) = parse_write_action_and_table(&statement.query) {
            return error.as_abi().as_i32();
        }
    }
    let (resource_type, destination, epoch) = match sql_destination(
        caller.data(),
        &org_id,
        payload
            .statements
            .iter()
            .map(|statement| statement.query.as_str()),
    ) {
        Ok(route) => route,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority, mesh)) = destination {
        let statements = payload
            .statements
            .into_iter()
            .map(|statement| {
                (
                    statement.query,
                    statement.params.into_iter().map(sql_to_wire).collect(),
                )
            })
            .collect();
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: mesh.node_id(),
            org_id,
            addon_id,
            resource_type,
            resource_id: String::new(),
            actor_user_id: caller.data().user_id.clone(),
            kind: StorageProxyRequestKind::SqlTransaction { statements },
        };
        return match run_async(remote_sql_transaction(
            &mesh,
            &authority,
            request,
            DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(rows_affected_total) => {
                audit_sql(
                    caller.data(),
                    "sql.transaction",
                    &statements_hash,
                    "ok",
                    Some("central_authority"),
                );
                write_cbor(
                    &memory,
                    &mut caller,
                    &SqlTransactionOutput {
                        rows_affected_total,
                    },
                    out_ptr,
                    out_cap,
                    out_len_ptr,
                )
            }
            Err(error) => {
                audit_sql(
                    caller.data(),
                    "sql.transaction",
                    &statements_hash,
                    "error",
                    Some("central_authority"),
                );
                proxy_error_to_abi(&error).as_i32()
            }
        };
    }
    let mut prepared: Vec<(String, Vec<JsonValue>)> = Vec::with_capacity(payload.statements.len());
    for statement in payload.statements {
        let params = match params_to_json(statement.params) {
            Some(p) => p,
            None => return AbiError::Operation.as_i32(),
        };
        prepared.push((statement.query, params));
    }

    match transaction_for_addon(
        &org_id,
        &addon_id,
        &prepared,
        Some(SqlWriteContext {
            user_id: caller.data().user_id.clone(),
            policy: Some((&caller.data().db, epoch)),
        }),
    ) {
        Ok(total) => {
            audit_sql(
                caller.data(),
                "sql.transaction",
                &statements_hash,
                "ok",
                Some(&format!("statements={}", prepared.len())),
            );
            let response = SqlTransactionOutput {
                rows_affected_total: total.max(0) as u64,
            };
            write_cbor(
                &memory,
                &mut caller,
                &response,
                out_ptr,
                out_cap,
                out_len_ptr,
            )
        }
        Err(e) => {
            audit_sql(
                caller.data(),
                "sql.transaction",
                &statements_hash,
                "error",
                Some(&format!("abi_error={}", e.as_abi().as_i32())),
            );
            e.as_abi().as_i32()
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// One SQL audit row, through the durable outbox (`audit_via_outbox`). Only
/// the short query hash is recorded, never the parameters.
fn audit_sql(
    state: &AddonState,
    action: &str,
    query_hash: &str,
    result: &str,
    error_message: Option<&str>,
) {
    audit_via_outbox(
        state,
        action,
        Some("sql"),
        Some(query_hash),
        RiskClass::A,
        result,
        error_message,
    );
}

/// Audit hash of a call refused on size before its text was read: hashing it
/// would mean copying the oversized guest payload first.
const AUDIT_HASH_OVERSIZE: &str = "oversize";

/// Audit hash of a transaction whose input was never decoded (refused before
/// decoding, or not valid CBOR), so there is no statement text to hash.
const AUDIT_HASH_UNDECODED: &str = "undecoded";

/// A guest-supplied length as a byte count for the size check. A negative
/// length counts as zero here; reading guest memory refuses it afterwards.
fn guest_len(len: i32) -> usize {
    usize::try_from(len).unwrap_or(0)
}

/// NaN and infinity have no JSON form. The local path refuses them in
/// `params_to_json`; checking before the storage-proxy branch makes a proxied
/// call refuse them the same way instead of the authority binding NULL.
fn params_are_finite(params: &[SqlValue]) -> bool {
    params
        .iter()
        .all(|value| !matches!(value, SqlValue::F64(f) if !f.is_finite()))
}

fn addon_has_sql_declared(state: &AddonState) -> bool {
    state
        .manifest
        .storage
        .as_ref()
        .map(|s| s.sql)
        .unwrap_or(false)
}

/// Copies the CBOR params out of guest memory; a zero length means none.
fn read_params(
    memory: &WasmMemory,
    caller: &WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    read_guest_bytes(memory, caller, ptr, len).map(<[u8]>::to_vec)
}

/// Params in the JSON form the executor binds and the write capture stores.
fn params_to_json(params: Vec<SqlValue>) -> Option<Vec<JsonValue>> {
    params
        .into_iter()
        .map(sql_value_to_json)
        .collect::<Result<_, _>>()
        .ok()
}

fn write_cbor<T: minicbor::Encode<()>>(
    memory: &WasmMemory,
    caller: &mut WasmCaller<'_, AddonState>,
    value: &T,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Ok(bytes) = minicbor::to_vec(value) else {
        return AbiError::Operation.as_i32();
    };
    write_output_with_retry_semantics(memory, caller, &bytes, out_ptr, out_cap, out_len_ptr)
}

pub(crate) type StorageTarget = Option<(
    String,
    std::sync::Arc<crate::mesh::iroh_manager::IrohMeshManager>,
)>;

fn sql_destination<'a>(
    state: &AddonState,
    org: &str,
    queries: impl IntoIterator<Item = &'a str>,
) -> Result<(String, StorageTarget, u64), AbiError> {
    let addon = &state.addon_id;
    let (epoch, configured) =
        crate::db::repository::sql_policy_snapshot(&state.db, org, addon, false)
            .map_err(|_| AbiError::NoAvailableTarget)?;
    if !configured {
        if state.manifest.collab_store.is_some() {
            bind_collection_store(state, None)?;
        }
        return Ok((String::new(), None, epoch));
    }
    let tables = proxy_tables(org, addon, queries).map_err(|error| error.as_abi())?;
    let mut primary = String::new();
    let mut destination: StorageTarget = None;
    let mut previous = None;
    for (table, write) in &tables {
        if *write || primary.is_empty() {
            primary = table.clone();
        }
        if previous == Some(table) {
            continue;
        }
        let target = central_storage_target(state, org, addon, table, "")?;
        if previous.is_none() {
            destination = target;
        } else if destination.as_ref().map(|(node, _)| node)
            != target.as_ref().map(|(node, _)| node)
        {
            return Err(AbiError::NoAvailableTarget);
        }
        previous = Some(table);
    }
    if crate::db::repository::get_sync_permission_epoch(&state.db, org).ok() != Some(epoch) {
        return Err(AbiError::NoAvailableTarget);
    }
    // The authority does not admit userless SQL. In particular a background
    // indexer must never request remote bodies to populate a local index.
    if destination.is_some() && state.user_id.as_deref().is_none_or(str::is_empty) {
        return Err(AbiError::Permission);
    }
    // A window can read the clock, removals and rows with separate queries.
    // Every one of them must come from the same store as the cursor.
    if state.manifest.collab_store.is_some() && !tables.is_empty() {
        bind_collection_store(state, destination.as_ref().map(|(peer, _)| peer.as_str()))?;
    }
    Ok((primary, destination, epoch))
}

/// An opaque, JS-safe discriminator, never an authorization token.
pub(crate) fn collection_origin(peer: Option<&str>) -> u64 {
    use sha2::{Digest, Sha256};
    let local;
    let node = match peer {
        Some(id) => id,
        None => {
            local = crate::sync::runtime::local_node_id();
            local.as_deref().unwrap_or("")
        }
    };
    let digest = Sha256::digest(node.as_bytes());
    u64::from_be_bytes(digest[..8].try_into().unwrap()) >> 11
}

pub(super) fn bind_collection_store(
    state: &AddonState,
    peer: Option<&str>,
) -> Result<u64, AbiError> {
    let origin = collection_origin(peer);
    let call = &state.call_provenance;
    let bound = match &call.ui {
        Some(stamp) => &stamp.ticket.store_origin,
        None => &call.background_store,
    };
    if *bound.get_or_init(|| origin) != origin {
        return Err(AbiError::NoAvailableTarget);
    }
    Ok(origin)
}

pub(crate) fn central_storage_target(
    state: &AddonState,
    org_id: &str,
    addon_id: &str,
    resource_type: &str,
    resource_id: &str,
) -> Result<StorageTarget, AbiError> {
    match storage_authority(
        &state.db,
        state.router.as_ref(),
        org_id,
        addon_id,
        resource_type,
        resource_id,
    ) {
        StorageAuthority::Remote(node, iroh) => Ok(Some((node, iroh))),
        StorageAuthority::Unknown => Err(AbiError::NoAvailableTarget),
        StorageAuthority::Local => Ok(None),
    }
}

/// Where a resource's SQL is held for this node.
pub(crate) enum StorageAuthority {
    /// On this node.
    Local,
    /// On another node, reached through the mesh.
    Remote(
        String,
        std::sync::Arc<crate::mesh::iroh_manager::IrohMeshManager>,
    ),
    /// The sync policy could not be read, or names another node this one
    /// cannot reach (no mesh): neither local nor reachable.
    Unknown,
}

pub(crate) fn storage_authority(
    db: &crate::db::DbPool,
    router: Option<&std::sync::Arc<crate::routing::router::Router>>,
    org_id: &str,
    addon_id: &str,
    resource_type: &str,
    resource_id: &str,
) -> StorageAuthority {
    let policy = match crate::db::repository::get_effective_sync_policy(
        db,
        org_id,
        addon_id,
        resource_type,
        resource_id,
    ) {
        Ok(Some(policy)) => policy,
        Ok(None) => return StorageAuthority::Local,
        Err(_) => return StorageAuthority::Unknown,
    };
    if !policy.is_enabled || !policy.mode.is_authority_backed() {
        return StorageAuthority::Local;
    }
    let Some(authority_node_id) = policy.authority_node_id else {
        // A permission-replicated store can be entirely peer-to-peer.
        return if policy.mode == crate::db::models::SyncPolicyMode::ReplicatedByPermission {
            StorageAuthority::Local
        } else {
            StorageAuthority::Unknown
        };
    };
    let Some(iroh) = router.and_then(|r| r.mesh_manager()) else {
        return StorageAuthority::Unknown;
    };
    if authority_node_id == iroh.node_id() {
        return StorageAuthority::Local;
    }
    if policy.mode.materializes_by_permission() {
        match crate::db::repository::can_node_receive_sync_resource(
            db,
            &iroh.node_id(),
            org_id,
            addon_id,
            resource_type,
            resource_id,
        ) {
            Ok(decision) if decision.allowed => return StorageAuthority::Local,
            Ok(_) => {}
            Err(_) => return StorageAuthority::Unknown,
        }
    }
    if !iroh.is_trusted(&authority_node_id)
        || !crate::collab::authority::same_environment(db, &authority_node_id).unwrap_or(false)
    {
        return StorageAuthority::Unknown;
    }
    StorageAuthority::Remote(authority_node_id, iroh)
}

pub(crate) fn run_async<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
}

pub(crate) fn proxy_error_to_abi(
    error: &crate::services::storage_proxy::StorageProxyError,
) -> AbiError {
    match error {
        crate::services::storage_proxy::StorageProxyError::Unsupported => {
            AbiError::NoAvailableTarget
        }
        crate::services::storage_proxy::StorageProxyError::Shutdown => AbiError::NoAvailableTarget,
        crate::services::storage_proxy::StorageProxyError::Timeout(_) => AbiError::Timeout,
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "not_declared"
                || code == "ddl_blocked"
                || code == "not_write_statement"
                || code == "internal_table_blocked"
                || code == "authority_denied" =>
        {
            AbiError::Permission
        }
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "sql_syntax" =>
        {
            AbiError::SqlSyntax
        }
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "sql_constraint" =>
        {
            AbiError::SqlConstraint
        }
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "timeout" =>
        {
            AbiError::Timeout
        }
        _ => AbiError::Operation,
    }
}

// =============================================================================
// Unit tests - the pure helpers live in storage_sql_exec.
// =============================================================================

#[cfg(test)]
mod tests {
    use crate::addon::storage_sql_exec::{is_ddl, is_read_only, query_hash_short};

    #[test]
    fn ddl_detection() {
        assert!(is_ddl("CREATE TABLE x (id INTEGER)"));
        assert!(is_ddl("  create table foo (id int)"));
        assert!(is_ddl("DROP TABLE x"));
        assert!(is_ddl("ALTER TABLE x ADD COLUMN y INTEGER"));
        assert!(is_ddl("PRAGMA journal_mode=DELETE"));
        assert!(is_ddl("VACUUM"));
        assert!(!is_ddl("SELECT * FROM x"));
        assert!(!is_ddl("INSERT INTO x VALUES (1)"));
        assert!(!is_ddl("UPDATE x SET y=1"));
        assert!(!is_ddl("DELETE FROM x"));
    }

    #[test]
    fn readonly_detection() {
        assert!(is_read_only("SELECT * FROM x"));
        assert!(is_read_only("  select 1"));
        assert!(is_read_only("WITH cte AS (SELECT 1) SELECT * FROM cte"));
        assert!(is_read_only("EXPLAIN SELECT 1"));
        assert!(!is_read_only("INSERT INTO x VALUES (1)"));
        assert!(!is_read_only("UPDATE x SET y=1"));
        assert!(!is_read_only("DELETE FROM x"));
    }

    #[test]
    fn query_hash_is_stable() {
        let q = "SELECT * FROM items WHERE id = ?";
        let h1 = query_hash_short(q);
        let h2 = query_hash_short(q);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 16);
    }

    #[test]
    fn is_ddl_blocks_comment_prefixed_ddl() {
        assert!(is_ddl("-- evil\nCREATE TABLE x (id INTEGER)"));
        assert!(is_ddl("/* evil */ CREATE TABLE x (id INTEGER)"));
        assert!(is_ddl("/* a */ -- b\nDROP TABLE items"));
        assert!(is_ddl("  -- foo\n  /* bar */ALTER TABLE x ADD COLUMN y"));
        assert!(!is_ddl("-- comment\nINSERT INTO x VALUES (1)"));
        assert!(!is_ddl("/* c */ SELECT 1"));
    }

    #[test]
    fn is_read_only_handles_leading_comments() {
        assert!(is_read_only("-- foo\nSELECT 1"));
        assert!(is_read_only(
            "/* foo */ WITH t AS (SELECT 1) SELECT * FROM t"
        ));
        assert!(!is_read_only("/* foo */ INSERT INTO x VALUES (1)"));
    }
}
