// =============================================================================
// Plik: addon/host_functions/user.rs
// Opis: Host functions User API - informacje o aktualnym uzytkowniku
//       i sprawdzanie uprawnien. Addon moze sprawdzic kim jest uzytkownik
//       i czy ma konkretne uprawnienie.
// Uprawnienia: "user_info" (get_current). user_check_permission jest sam
//              meta-zapytaniem i nie wymaga osobnego uprawnienia - zwraca
//              wynik bez efektow ubocznych.
// =============================================================================

use tentaflow_sdk_spec::UserInfoOutput;

use super::abi_helpers::PayloadKind;
use super::cbor_io::write_cbor_capped;
use super::{audit_log, check_permission, get_memory, read_guest_string, AddonState, WasmCaller};
use crate::addon::errors::AbiError;

// =============================================================================
// user_get_current - informacje o aktualnym uzytkowniku
// =============================================================================

/// Host function: who the call acts for.
///
/// ABI: (out_ptr, out_cap, out_len_ptr) -> i32, output CBOR `UserInfoOutput`.
/// Returns 0, `AbiError::Permission` without "user_info", `NotFound` for a
/// user id without an account, `Operation` on a DB error, or the
/// `write_cbor_capped` retry codes.
pub fn user_get_current(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    if !check_permission(caller.data(), "user_info", None) {
        audit_log(
            caller.data(),
            "user.get_current",
            Some("user_info"),
            None,
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    let info = match caller.data().user_id.clone() {
        // A system call acts for no user.
        None => UserInfoOutput {
            id: None,
            username: "system".into(),
            display_name: Some("System".into()),
            email: None,
            groups: vec!["system".into()],
        },
        Some(user_id) => match load_user(&caller.data().db, user_id) {
            Ok(info) => info,
            Err(code) => return code,
        },
    };

    audit_log(
        caller.data(),
        "user.get_current",
        Some("user_info"),
        None,
        "ok",
        None,
    );

    write_cbor_capped(
        &memory,
        &mut caller,
        &info,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// The account row and group names of `user_id`, or the ABI code to return.
fn load_user(db: &crate::db::DbPool, user_id: String) -> Result<UserInfoOutput, i32> {
    let conn = db.read().map_err(|_| AbiError::Operation.as_i32())?;
    let (username, display_name, email) = conn
        .query_row(
            "SELECT username, display_name, email FROM user_accounts WHERE id = ?1",
            rusqlite::params![user_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|_| AbiError::NotFound.as_i32())?;
    let mut stmt = conn
        .prepare(
            "SELECT g.name FROM user_groups g \
             JOIN group_members gm ON g.id = gm.group_id \
             WHERE gm.user_id = ?1",
        )
        .map_err(|_| AbiError::Operation.as_i32())?;
    let groups = stmt
        .query_map(rusqlite::params![user_id], |row| row.get(0))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    Ok(UserInfoOutput {
        id: Some(user_id),
        username,
        display_name,
        email,
        groups,
    })
}

// =============================================================================
// user_check_permission - sprawdzenie uprawnienia
// =============================================================================

/// Host function: whether the current user holds a permission. Permissions
/// are granted or not, with no access levels.
///
/// ABI: (permission_type_ptr, permission_type_len, resource_ptr, resource_len)
/// -> i32, both UTF-8 text, the resource optional (`resource_len` 0).
/// Returns 0 when granted (always for a system call), `AbiError::Permission`
/// when refused.
pub fn user_check_permission(
    mut caller: WasmCaller<'_, AddonState>,
    permission_type_ptr: i32,
    permission_type_len: i32,
    resource_ptr: i32,
    resource_len: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    let permission_type =
        match read_guest_string(&memory, &caller, permission_type_ptr, permission_type_len) {
            Some(s) => s.to_string(),
            None => return AbiError::Operation.as_i32(),
        };

    let resource = if resource_ptr != 0 && resource_len > 0 {
        read_guest_string(&memory, &caller, resource_ptr, resource_len).map(|s| s.to_string())
    } else {
        None
    };

    let user_id = match caller.data().user_id.clone() {
        Some(id) => id,
        None => return AbiError::Ok.as_i32(), // Systemowe wywolanie - zawsze przyznane
    };

    let granted = caller
        .data()
        .permission_checker
        .check(
            &caller.data().addon_id,
            &user_id,
            &permission_type,
            resource.as_deref(),
        )
        .is_granted();

    if granted {
        AbiError::Ok.as_i32()
    } else {
        AbiError::Permission.as_i32()
    }
}
