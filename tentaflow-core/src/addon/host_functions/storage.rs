// =============================================================================
// Plik: addon/host_functions/storage.rs
// Opis: Host functions Storage API - sandboxowany key-value store per addon.
//       Kazdy addon widzi tylko swoje dane, izolacja przez addon_id + klucz
//       zakresu (org lub org+user, patrz AddonState::storage_scope_key) trzymany
//       w kolumnie `instance_id`. Klucz jest niezalezny od instancji WASM.
// Uprawnienia: "storage" (get/set/delete/list). Fail-closed - brak uprawnienia
//              blokuje dostep do storage zanim dotknie DB. Scoping per addon_id
//              jest wymuszony przez zapytania SQL.
// =============================================================================

use super::abi_helpers::PayloadKind;
use super::cbor_io::write_cbor_capped;
use super::{
    audit_log, check_permission, get_memory, read_guest_bytes, read_guest_string,
    write_guest_output, AddonState, WasmCaller, ABI_ERR_NOT_FOUND, ABI_ERR_OPERATION,
    ABI_ERR_PERMISSION, ABI_ERR_TIMEOUT, ABI_OK,
};
use crate::addon::errors::AbiError;
use tentaflow_protocol::mesh::{StorageProxyRequestKind, StorageProxyRequestPayload};
use tentaflow_sdk_spec::StorageListOutput;

/// CR-009: Maksymalna dlugosc klucza storage (1024 bajtow)
const MAX_KEY_LENGTH: usize = 1024;

/// CR-009: Maksymalny rozmiar wartosci storage (1 MB)
const MAX_VALUE_SIZE: usize = 1_048_576;

/// CR-009: Maksymalna liczba kluczy per addon
const MAX_KEYS_PER_ADDON: i64 = 10_000;

// =============================================================================
// storage_get - pobranie wartosci po kluczu
// =============================================================================

/// Host function: pobiera wartosc z sandboxowanego storage addonu.
///
/// ABI:
/// - key_ptr/key_len: klucz (UTF-8)
/// - out_ptr/out_cap: bufor na wartosc
/// - out_len_ptr: ile bajtow zapisano
/// - Zwraca: ABI_OK, ABI_ERR_NOT_FOUND lub kod bledu
pub fn storage_get(
    mut caller: WasmCaller<'_, AddonState>,
    key_ptr: i32,
    key_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return ABI_ERR_OPERATION,
    };

    let key = match read_guest_string(&memory, &caller, key_ptr, key_len) {
        Some(s) => s.to_string(),
        None => return ABI_ERR_OPERATION,
    };

    // CR-009: Walidacja dlugosci klucza
    if key.len() > MAX_KEY_LENGTH {
        audit_log(
            caller.data(),
            "storage.get",
            Some("storage"),
            Some(&key[..64]),
            "error",
            Some("klucz za długi (max 1024B)"),
        );
        return ABI_ERR_OPERATION;
    }

    // Sprawdz uprawnienie storage (ro)
    if !check_permission(caller.data(), "storage", None) {
        audit_log(
            caller.data(),
            "storage.get",
            Some("storage"),
            Some(&key),
            "denied",
            None,
        );
        return ABI_ERR_PERMISSION;
    }

    let addon_id = caller.data().addon_id.clone();
    // Storage scope key (org- or user-scoped, per manifest) - NOT the WASM
    // instance id. Carried through the `instance_id`-named DB column / proxy
    // field so multiple pooled instances of the same scope share storage.
    let instance_id = caller.data().storage_scope_key();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());

    let target = match central_kv_target(caller.data(), &org_id, &addon_id, &instance_id, &key) {
        Ok(target) => target,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id,
            addon_id: addon_id.clone(),
            resource_type: "addon.kv".to_string(),
            resource_id: kv_resource_id(&instance_id, &key),
            actor_user_id: caller.data().user_id.clone(),
            kind: StorageProxyRequestKind::KvGet {
                instance_id: instance_id.clone(),
                key: key.clone(),
            },
        };
        return match super::sql::run_async(crate::services::storage_proxy::remote_kv_get(
            iroh.as_ref(),
            &authority_node_id,
            request,
            crate::services::storage_proxy::DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(Some(data)) => {
                audit_log(
                    caller.data(),
                    "storage.get",
                    Some("storage"),
                    Some(&key),
                    "ok",
                    Some("central_authority"),
                );
                write_guest_output(&memory, &mut caller, out_ptr, out_cap, out_len_ptr, &data)
            }
            Ok(None) => ABI_ERR_NOT_FOUND,
            Err(e) => storage_proxy_error_to_legacy(&e),
        };
    }

    // Pobierz z DB
    let value: Option<Vec<u8>> = {
        match caller.data().db.read() {
            Ok(conn) => {
                // Strict scope isolation - exact (addon_id, scope_key) match, bez fallbacku
                conn.query_row(
                    "SELECT storage_value FROM addon_storage \
                     WHERE addon_id = ?1 AND instance_id = ?2 AND storage_key = ?3",
                    rusqlite::params![&addon_id, &instance_id, &key],
                    |row| row.get(0),
                )
                .ok()
            }
            Err(_) => return ABI_ERR_OPERATION,
        }
    };

    match value {
        Some(data) => {
            audit_log(
                caller.data(),
                "storage.get",
                Some("storage"),
                Some(&key),
                "ok",
                None,
            );
            write_guest_output(&memory, &mut caller, out_ptr, out_cap, out_len_ptr, &data)
        }
        None => {
            audit_log(
                caller.data(),
                "storage.get",
                Some("storage"),
                Some(&key),
                "ok",
                Some("not found"),
            );
            ABI_ERR_NOT_FOUND
        }
    }
}

// =============================================================================
// storage_set - zapisanie wartosci pod kluczem
// =============================================================================

/// Host function: zapisuje wartosc w sandboxowanym storage addonu.
///
/// ABI:
/// - key_ptr/key_len: klucz (UTF-8)
/// - value_ptr/value_len: wartosc (bajty)
/// - Zwraca: ABI_OK lub kod bledu
pub fn storage_set(
    mut caller: WasmCaller<'_, AddonState>,
    key_ptr: i32,
    key_len: i32,
    value_ptr: i32,
    value_len: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return ABI_ERR_OPERATION,
    };

    let key = match read_guest_string(&memory, &caller, key_ptr, key_len) {
        Some(s) => s.to_string(),
        None => return ABI_ERR_OPERATION,
    };

    // CR-009: Walidacja dlugosci klucza
    if key.len() > MAX_KEY_LENGTH {
        audit_log(
            caller.data(),
            "storage.set",
            Some("storage"),
            Some(&key[..64]),
            "error",
            Some("klucz za długi (max 1024B)"),
        );
        return ABI_ERR_OPERATION;
    }

    let value = match read_guest_bytes(&memory, &caller, value_ptr, value_len) {
        Some(b) => b.to_vec(),
        None => return ABI_ERR_OPERATION,
    };

    // CR-009: Walidacja rozmiaru wartosci
    if value.len() > MAX_VALUE_SIZE {
        audit_log(
            caller.data(),
            "storage.set",
            Some("storage"),
            Some(&key),
            "error",
            Some("wartość za duża (max 1MB)"),
        );
        return ABI_ERR_OPERATION;
    }

    // Sprawdz uprawnienie storage (rw)
    if !check_permission(caller.data(), "storage", None) {
        audit_log(
            caller.data(),
            "storage.set",
            Some("storage"),
            Some(&key),
            "denied",
            None,
        );
        return ABI_ERR_PERMISSION;
    }

    let addon_id = caller.data().addon_id.clone();
    // Storage scope key (org- or user-scoped, per manifest) - NOT the WASM
    // instance id. Carried through the `instance_id`-named DB column / proxy
    // field so multiple pooled instances of the same scope share storage.
    let instance_id = caller.data().storage_scope_key();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
    let actor_user_id = caller.data().user_id.clone();
    let value_size = value.len() as i64;

    let target = match central_kv_target(caller.data(), &org_id, &addon_id, &instance_id, &key) {
        Ok(target) => target,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id,
            addon_id: addon_id.clone(),
            resource_type: "addon.kv".to_string(),
            resource_id: kv_resource_id(&instance_id, &key),
            actor_user_id,
            kind: StorageProxyRequestKind::KvSet {
                instance_id: instance_id.clone(),
                key: key.clone(),
                value,
            },
        };
        return match super::sql::run_async(crate::services::storage_proxy::remote_kv_set(
            iroh.as_ref(),
            &authority_node_id,
            request,
            crate::services::storage_proxy::DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(_) => {
                audit_log(
                    caller.data(),
                    "storage.set",
                    Some("storage"),
                    Some(&key),
                    "ok",
                    Some("central_authority"),
                );
                ABI_OK
            }
            Err(e) => storage_proxy_error_to_legacy(&e),
        };
    }

    // Sprawdz limit storage
    let within_limit = {
        match caller.data().db.read() {
            Ok(conn) => {
                // Pobierz aktualny rozmiar storage addonu
                let current_size: i64 = conn.query_row(
                    "SELECT COALESCE(SUM(value_size_bytes), 0) FROM addon_storage WHERE addon_id = ?1",
                    rusqlite::params![&addon_id],
                    |row| row.get(0),
                ).unwrap_or(0);

                // Pobierz limit
                let limit_mb: i64 = conn
                    .query_row(
                        "SELECT storage_limit_mb FROM addon_resource_limits WHERE addon_id = ?1",
                        rusqlite::params![&addon_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(100);

                // Konwencja: `storage_limit_mb = 0` w DB oznacza brak
                // limitu (addony bez explicit `[resources].storage_total_mb`
                // w manifescie maja default 0 z lifecycle.rs:151).
                // Bez tego store_set ZAWSZE failowal z ABI_ERR_OPERATION
                // bo `current + value <= 0` jest false.
                if limit_mb == 0 {
                    true
                } else {
                    let limit_bytes = limit_mb * 1024 * 1024;
                    current_size + value_size <= limit_bytes
                }
            }
            Err(_) => return ABI_ERR_OPERATION,
        }
    };

    if !within_limit {
        audit_log(
            caller.data(),
            "storage.set",
            Some("storage"),
            Some(&key),
            "error",
            Some("storage limit exceeded"),
        );
        return ABI_ERR_OPERATION;
    }

    // CR-009: Sprawdz limit liczby kluczy per addon
    let key_count_ok = {
        match caller.data().db.read() {
            Ok(conn) => {
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM addon_storage WHERE addon_id = ?1",
                        rusqlite::params![&addon_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                count < MAX_KEYS_PER_ADDON
            }
            Err(_) => return ABI_ERR_OPERATION,
        }
    };

    if !key_count_ok {
        audit_log(
            caller.data(),
            "storage.set",
            Some("storage"),
            Some(&key),
            "error",
            Some(&format!(
                "limit kluczy przekroczony (max {})",
                MAX_KEYS_PER_ADDON
            )),
        );
        return ABI_ERR_OPERATION;
    }

    let capture = crate::sync::kv_capture::KvWriteCapture::new(
        org_id,
        addon_id.clone(),
        instance_id.clone(),
        key.clone(),
        Some(value.clone()),
        actor_user_id,
    );

    // Zapisz w DB (INSERT OR REPLACE)
    let result = {
        match caller.data().db.write() {
            Ok(mut conn) => {
                let tx = match conn.transaction() {
                    Ok(tx) => tx,
                    Err(e) => return storage_set_error(caller.data(), &key, e),
                };
                let write_result = tx.execute(
                    "INSERT OR REPLACE INTO addon_storage \
                     (addon_id, instance_id, storage_key, storage_value, value_size_bytes, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'))",
                    rusqlite::params![&addon_id, &instance_id, &key, &value, value_size],
                );
                if let Err(e) = write_result {
                    return storage_set_error(caller.data(), &key, e);
                }
                if let Err(e) = crate::sync::kv_capture::record_kv_write_capture(&tx, &capture) {
                    return storage_set_error(caller.data(), &key, e);
                }
                tx.commit()
            }
            Err(_) => return ABI_ERR_OPERATION,
        }
    };

    match result {
        Ok(_) => {
            if let Err(e) =
                crate::sync::kv_capture::ledger_kv_capture_now(&caller.data().db, &capture)
            {
                tracing::warn!("storage.set sync capture failed: {}", e);
            }
            audit_log(
                caller.data(),
                "storage.set",
                Some("storage"),
                Some(&key),
                "ok",
                None,
            );
            ABI_OK
        }
        Err(e) => {
            let msg = e.to_string();
            audit_log(
                caller.data(),
                "storage.set",
                Some("storage"),
                Some(&key),
                "error",
                Some(&msg),
            );
            ABI_ERR_OPERATION
        }
    }
}

// =============================================================================
// storage_delete - usuwanie klucza
// =============================================================================

/// Host function: usuwa klucz z sandboxowanego storage addonu.
///
/// ABI:
/// - key_ptr/key_len: klucz (UTF-8)
/// - Zwraca: ABI_OK lub kod bledu
pub fn storage_delete(mut caller: WasmCaller<'_, AddonState>, key_ptr: i32, key_len: i32) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return ABI_ERR_OPERATION,
    };

    let key = match read_guest_string(&memory, &caller, key_ptr, key_len) {
        Some(s) => s.to_string(),
        None => return ABI_ERR_OPERATION,
    };

    // Sprawdz uprawnienie storage (rwd - delete wymaga 'd')
    if !check_permission(caller.data(), "storage", None) {
        audit_log(
            caller.data(),
            "storage.delete",
            Some("storage"),
            Some(&key),
            "denied",
            None,
        );
        return ABI_ERR_PERMISSION;
    }

    let addon_id = caller.data().addon_id.clone();
    // Storage scope key (org- or user-scoped, per manifest) - NOT the WASM
    // instance id. Carried through the `instance_id`-named DB column / proxy
    // field so multiple pooled instances of the same scope share storage.
    let instance_id = caller.data().storage_scope_key();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
    let actor_user_id = caller.data().user_id.clone();
    let target = match central_kv_target(caller.data(), &org_id, &addon_id, &instance_id, &key) {
        Ok(target) => target,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id,
            addon_id: addon_id.clone(),
            resource_type: "addon.kv".to_string(),
            resource_id: kv_resource_id(&instance_id, &key),
            actor_user_id,
            kind: StorageProxyRequestKind::KvDelete {
                instance_id: instance_id.clone(),
                key: key.clone(),
            },
        };
        return match super::sql::run_async(crate::services::storage_proxy::remote_kv_delete(
            iroh.as_ref(),
            &authority_node_id,
            request,
            crate::services::storage_proxy::DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(_) => {
                audit_log(
                    caller.data(),
                    "storage.delete",
                    Some("storage"),
                    Some(&key),
                    "ok",
                    Some("central_authority"),
                );
                ABI_OK
            }
            Err(e) => storage_proxy_error_to_legacy(&e),
        };
    }
    let capture = crate::sync::kv_capture::KvWriteCapture::new(
        org_id,
        addon_id.clone(),
        instance_id.clone(),
        key.clone(),
        None,
        actor_user_id,
    );

    let result = {
        match caller.data().db.write() {
            Ok(mut conn) => {
                let tx = match conn.transaction() {
                    Ok(tx) => tx,
                    Err(e) => return storage_delete_error(caller.data(), &key, e),
                };
                let write_result = tx.execute(
                    "DELETE FROM addon_storage WHERE addon_id = ?1 AND instance_id = ?2 AND storage_key = ?3",
                    rusqlite::params![&addon_id, &instance_id, &key],
                );
                if let Err(e) = write_result {
                    return storage_delete_error(caller.data(), &key, e);
                }
                if let Err(e) = crate::sync::kv_capture::record_kv_write_capture(&tx, &capture) {
                    return storage_delete_error(caller.data(), &key, e);
                }
                tx.commit()
            }
            Err(_) => return ABI_ERR_OPERATION,
        }
    };

    match result {
        Ok(_) => {
            if let Err(e) =
                crate::sync::kv_capture::ledger_kv_capture_now(&caller.data().db, &capture)
            {
                tracing::warn!("storage.delete sync capture failed: {}", e);
            }
            audit_log(
                caller.data(),
                "storage.delete",
                Some("storage"),
                Some(&key),
                "ok",
                None,
            );
            ABI_OK
        }
        Err(e) => {
            let msg = e.to_string();
            audit_log(
                caller.data(),
                "storage.delete",
                Some("storage"),
                Some(&key),
                "error",
                Some(&msg),
            );
            ABI_ERR_OPERATION
        }
    }
}

fn storage_set_error<E: std::fmt::Display>(data: &AddonState, key: &str, error: E) -> i32 {
    let msg = error.to_string();
    audit_log(
        data,
        "storage.set",
        Some("storage"),
        Some(key),
        "error",
        Some(&msg),
    );
    ABI_ERR_OPERATION
}

fn storage_delete_error<E: std::fmt::Display>(data: &AddonState, key: &str, error: E) -> i32 {
    let msg = error.to_string();
    audit_log(
        data,
        "storage.delete",
        Some("storage"),
        Some(key),
        "error",
        Some(&msg),
    );
    ABI_ERR_OPERATION
}

// =============================================================================
// storage_list - lista kluczy z opcjonalnym prefixem
// =============================================================================

/// Host function: listuje klucze w storage addonu z opcjonalnym prefixem.
///
/// ABI:
/// - prefix_ptr/prefix_len: prefix filtrowania (0,0 = wszystkie)
/// - out_ptr/out_cap/out_len_ptr: output CBOR `StorageListOutput`; a buffer
///   too small returns `OutputBufferTooSmall` with the required size
/// - Returns 0 or an `AbiError` code
pub fn storage_list(
    mut caller: WasmCaller<'_, AddonState>,
    prefix_ptr: i32,
    prefix_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    let prefix = if prefix_ptr != 0 && prefix_len > 0 {
        read_guest_string(&memory, &caller, prefix_ptr, prefix_len).map(|s| s.to_string())
    } else {
        None
    };

    // Sprawdz uprawnienie storage (ro)
    if !check_permission(caller.data(), "storage", None) {
        audit_log(
            caller.data(),
            "storage.list",
            Some("storage"),
            prefix.as_deref(),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    let addon_id = caller.data().addon_id.clone();
    // Storage scope key (org- or user-scoped, per manifest) - NOT the WASM
    // instance id. Carried through the `instance_id`-named DB column / proxy
    // field so multiple pooled instances of the same scope share storage.
    let instance_id = caller.data().storage_scope_key();
    let org_id = caller
        .data()
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());

    let target = match central_kv_list_target(caller.data(), &org_id, &addon_id) {
        Ok(target) => target,
        Err(error) => return error.as_i32(),
    };
    if let Some((authority_node_id, iroh)) = target {
        let request = StorageProxyRequestPayload {
            request_id: String::new(),
            from_node_id: iroh.node_id(),
            org_id,
            addon_id: addon_id.clone(),
            resource_type: "addon.kv".to_string(),
            resource_id: String::new(),
            actor_user_id: caller.data().user_id.clone(),
            kind: StorageProxyRequestKind::KvList {
                instance_id: instance_id.clone(),
                prefix: prefix.clone(),
            },
        };
        return match super::sql::run_async(crate::services::storage_proxy::remote_kv_list(
            iroh.as_ref(),
            &authority_node_id,
            request,
            crate::services::storage_proxy::DEFAULT_STORAGE_PROXY_TIMEOUT,
        )) {
            Ok(keys) => {
                audit_log(
                    caller.data(),
                    "storage.list",
                    Some("storage"),
                    prefix.as_deref(),
                    "ok",
                    Some("central_authority"),
                );
                write_cbor_capped(
                    &memory,
                    &mut caller,
                    &StorageListOutput { keys },
                    out_ptr,
                    out_cap,
                    out_len_ptr,
                    PayloadKind::ServiceCall,
                )
            }
            Err(e) => storage_proxy_error_to_abi(&e).as_i32(),
        };
    }

    let keys: Vec<String> = {
        let conn = match caller.data().db.read() {
            Ok(c) => c,
            Err(_) => return AbiError::Operation.as_i32(),
        };

        let result = if let Some(ref pfx) = prefix {
            let like_pattern = format!("{}%", pfx);
            // VULN-037: Strict per-instance isolation
            let mut stmt = match conn.prepare(
                "SELECT storage_key FROM addon_storage \
                 WHERE addon_id = ?1 AND instance_id = ?2 AND storage_key LIKE ?3 \
                 ORDER BY storage_key",
            ) {
                Ok(s) => s,
                Err(_) => return AbiError::Operation.as_i32(),
            };
            let rows: Vec<String> = match stmt.query_map(
                rusqlite::params![&addon_id, &instance_id, &like_pattern],
                |row| row.get::<_, String>(0),
            ) {
                Ok(r) => r.filter_map(|r| r.ok()).collect(),
                Err(_) => return AbiError::Operation.as_i32(),
            };
            rows
        } else {
            // VULN-037: Strict per-instance isolation
            let mut stmt = match conn.prepare(
                "SELECT storage_key FROM addon_storage \
                 WHERE addon_id = ?1 AND instance_id = ?2 \
                 ORDER BY storage_key",
            ) {
                Ok(s) => s,
                Err(_) => return AbiError::Operation.as_i32(),
            };
            let rows: Vec<String> = match stmt
                .query_map(rusqlite::params![&addon_id, &instance_id], |row| {
                    row.get::<_, String>(0)
                }) {
                Ok(r) => r.filter_map(|r| r.ok()).collect(),
                Err(_) => return AbiError::Operation.as_i32(),
            };
            rows
        };

        result
    };

    audit_log(
        caller.data(),
        "storage.list",
        Some("storage"),
        prefix.as_deref(),
        "ok",
        None,
    );

    write_cbor_capped(
        &memory,
        &mut caller,
        &StorageListOutput { keys },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

fn central_kv_target(
    state: &AddonState,
    org_id: &str,
    addon_id: &str,
    instance_id: &str,
    key: &str,
) -> Result<super::sql::StorageTarget, AbiError> {
    super::sql::central_storage_target(
        state,
        org_id,
        addon_id,
        "addon.kv",
        &kv_resource_id(instance_id, key),
    )
}

fn central_kv_list_target(
    state: &AddonState,
    org_id: &str,
    addon_id: &str,
) -> Result<super::sql::StorageTarget, AbiError> {
    super::sql::central_storage_target(state, org_id, addon_id, "addon.kv", "")
}

pub(crate) fn kv_resource_id(instance_id: &str, key: &str) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(instance_id.as_bytes());
    hasher.update([0]);
    hasher.update(key.as_bytes());
    format!("{}:{}", instance_id, hex::encode(hasher.finalize()))
}

fn storage_proxy_error_to_legacy(error: &crate::services::storage_proxy::StorageProxyError) -> i32 {
    match error {
        crate::services::storage_proxy::StorageProxyError::Timeout(_) => ABI_ERR_TIMEOUT,
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "authority_denied" =>
        {
            ABI_ERR_PERMISSION
        }
        _ => ABI_ERR_OPERATION,
    }
}

/// The same mapping as `storage_proxy_error_to_legacy`, for `storage_list`,
/// which answers in `AbiError` codes.
fn storage_proxy_error_to_abi(
    error: &crate::services::storage_proxy::StorageProxyError,
) -> AbiError {
    match error {
        crate::services::storage_proxy::StorageProxyError::Shutdown => AbiError::NoAvailableTarget,
        crate::services::storage_proxy::StorageProxyError::Timeout(_) => AbiError::Timeout,
        crate::services::storage_proxy::StorageProxyError::Remote { code, .. }
            if code == "authority_denied" =>
        {
            AbiError::Permission
        }
        _ => AbiError::Operation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::event_bus::EventBus;
    use crate::addon::host_functions::check_permission;
    use crate::addon::host_functions::network::NetworkConnectionManager;
    use crate::addon::permissions::PermissionChecker;
    use crate::addon::AddonManifest;
    use parking_lot::Mutex;
    use std::path::Path;
    use std::sync::Arc;

    fn make_state(permissions: Vec<String>) -> AddonState {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        AddonState {
            addon_id: "storage-test-addon".to_string(),
            instance_id: "t".to_string(),
            user_id: None,
            org_id: None,
            db: db.clone(),
            permissions,
            event_bus: Arc::new(EventBus::new()),
            permission_checker: Arc::new(PermissionChecker::new(db)),
            fuel_consumed: 0,
            is_system_call: true,
            call_provenance: crate::addon::AddonCallProvenance::addon(),
            rate_limiter: None,
            net_manager: Arc::new(Mutex::new(NetworkConnectionManager::new())),
            settings_cipher: Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32])),
            manifest: Arc::new(AddonManifest::default()),
            memory_limit: 64 * 1024 * 1024,
            oauth_refresh_guard: std::sync::Arc::new(
                crate::addon::oauth_refresh_guard::OAuthRefreshGuard::new(),
            ),
            router: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
        }
    }

    #[test]
    fn storage_read_denied_without_permission() {
        // Addon bez uprawnienia "storage" - get/set/delete/list odrzucone.
        let state = make_state(vec!["llm".to_string()]);
        assert!(
            !check_permission(&state, "storage", None),
            "Brak 'storage' w permissions → Denied"
        );
    }
}
