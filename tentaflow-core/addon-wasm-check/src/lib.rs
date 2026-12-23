// ============ File: lib.rs - Static addon ABI checks shared by Core and its bundler. ============
mod fuel;
use anyhow::{bail, ensure, Result};
use std::collections::{HashMap, HashSet};
use tentaflow_sdk_spec::protocol::ui::{
    client_module::{self as abi, AbiFn, AbiTy},
    panel::CLIENT_MODULE_MAX_MEMORY_MB,
};
use wasmparser::{
    Encoding, ExternalKind, Parser, Payload, TypeRef,
    ValType::{self, I32, I64},
    Validator, WasmFeatures,
};

pub const INSTRUMENTER_VERSION: u32 = 1;
pub const WIRE_REV: u32 = tentaflow_sdk_spec::ADDON_WIRE_REV as u32;
const REV_SECTION: &str = "tentaflow.wire_rev";
/// The refusal of a module that names its revision more than once: the SDK
/// writes it, so the addon's own code must not.
pub const DUPLICATE_REV: &str = "duplicate tentaflow.wire_rev";

pub fn client_memory_mb(manifest: &str) -> Result<Option<u16>> {
    let table = toml::from_str::<toml::Table>(manifest)?;
    let Some(client) = table.get("client") else {
        return Ok(None);
    };
    let client = client
        .as_table()
        .ok_or_else(|| anyhow::anyhow!("expected [client] table"))?;
    let limit = match client.get("max_memory_mb") {
        None => i64::from(abi::CLIENT_DEFAULT_MAX_MEMORY_MB),
        Some(v) => v
            .as_integer()
            .ok_or_else(|| anyhow::anyhow!("expected integer max_memory_mb"))?,
    };
    ensure!(
        (1..=i64::from(CLIENT_MODULE_MAX_MEMORY_MB)).contains(&limit),
        "max_memory_mb outside 1-64"
    );
    Ok(Some(limit as u16))
}

pub fn stamp(bytes: &[u8]) -> Result<Vec<u8>> {
    use wasm_encoder::{CustomSection, Module, RawSection};
    let mut m = Module::new();
    for p in Parser::new(0).parse_all(bytes) {
        let p = p?;
        match &p {
            Payload::Version { encoding, .. } => {
                ensure!(*encoding == Encoding::Module, "expected core wasm")
            }
            Payload::CustomSection(c) if c.name() == REV_SECTION => continue,
            _ => {}
        }
        if let Some((id, range)) = p.as_section() {
            m.section(&RawSection {
                id,
                data: bytes
                    .get(range)
                    .ok_or_else(|| anyhow::anyhow!("truncated section"))?,
            });
        }
    }
    m.section(&CustomSection {
        name: REV_SECTION.into(),
        data: WIRE_REV.to_le_bytes().as_slice().into(),
    });
    Ok(m.finish())
}

pub fn wire_rev(bytes: &[u8]) -> Result<u32> {
    let mut rev = None;
    for p in Parser::new(0).parse_all(bytes) {
        match p? {
            Payload::Version { encoding, .. } => {
                ensure!(encoding == Encoding::Module, "expected core wasm")
            }
            Payload::CustomSection(c) if c.name() == REV_SECTION => {
                // The linker joins sections of one name, so two revisions
                // written in one build stand in a single section.
                let joined = c.data().len() > 4 && c.data().len() % 4 == 0;
                ensure!(rev.is_none() && !joined, DUPLICATE_REV);
                rev = Some(u32::from_le_bytes(c.data().try_into()?));
            }
            _ => {}
        }
    }
    rev.ok_or_else(|| anyhow::anyhow!("missing {REV_SECTION}"))
}

pub fn descriptor(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    for p in Parser::new(0).parse_all(bytes) {
        if let Payload::CustomSection(c) = p? {
            if c.name() == name {
                result.extend_from_slice(c.data());
            }
        }
    }
    Ok(result)
}

pub const BUNDLED_ONLY: &str = "client_code_bundled_only";

pub fn reject_external_code(bytes: &[u8]) -> Result<()> {
    for p in Parser::new(0).parse_all(bytes) {
        if let Payload::ExportSection(s) = p? {
            for e in s {
                let name = e?.name;
                ensure!(!reserved(name), BUNDLED_ONLY);
            }
        }
    }
    Ok(())
}

fn reserved(name: &str) -> bool {
    [
        abi::SERVER_FN_EXPORT_PREFIX,
        abi::AUTH_REPLAY_EXPORT_PREFIX,
        abi::CLIENT_FN_EXPORT_PREFIX,
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

fn matches_signature(t: &wasmparser::FuncType, sig: AbiFn) -> bool {
    let convert = |kind: &AbiTy| -> ValType {
        match kind {
            AbiTy::I32 => I32,
            AbiTy::I64 => I64,
        }
    };
    t.params()
        .iter()
        .copied()
        .eq(sig.params.iter().map(convert))
        && t.results()
            .iter()
            .copied()
            .eq(sig.results.iter().map(convert))
}

pub fn validate_server(bytes: &[u8], data: &[u8]) -> Result<()> {
    let mut exports = HashMap::new();
    for f in abi::decode_server_fns(data)? {
        exports.insert(f.export_name(), abi::SERVER_FN_EXPORT_SIG);
        if let Some(name) = f.auth_export_name() {
            exports.insert(name, abi::AUTH_REPLAY_EXPORT_SIG);
        }
    }
    validate(bytes, exports, ModuleKind::Server)
}

/// Only for an executor whose bytes differ from a local server bundle.
/// Its RPC exports are unreachable. Package admission always checks the descriptor.
pub fn validate_server_without_rpc(bytes: &[u8]) -> Result<()> {
    validate(bytes, HashMap::new(), ModuleKind::ServerWithoutRpc)
}

pub fn validate_client(bytes: &[u8], data: &[u8], memory_mb: u16) -> Result<()> {
    check_client(bytes, data, memory_mb, false)
}

pub fn instrument_fuel(bytes: &[u8], data: &[u8], memory_mb: u16) -> Result<Vec<u8>> {
    validate_client(bytes, data, memory_mb)?;
    let derived = fuel::instrument(bytes)?;
    check_client(&derived, data, memory_mb, true)?;
    Ok(derived)
}

fn check_client(bytes: &[u8], data: &[u8], memory_mb: u16, derived: bool) -> Result<()> {
    ensure!(
        (1..=CLIENT_MODULE_MAX_MEMORY_MB).contains(&memory_mb),
        "invalid memory limit"
    );
    ensure!(bytes.len() <= 2 * 1024 * 1024, "client exceeds 2 MiB");
    let mut exports: HashMap<_, _> = abi::CLIENT_FIXED_EXPORTS
        .iter()
        .map(|f| (f.name.to_owned(), *f))
        .collect();
    for handler in abi::decode_client_fns(data)? {
        exports.insert(handler.export_name(), abi::CLIENT_FN_EXPORT_SIG);
    }
    if derived {
        for f in [
            AbiFn {
                name: "__tf_fuel_set",
                params: &[AbiTy::I64],
                results: &[],
            },
            AbiFn {
                name: "__tf_fuel_get",
                params: &[],
                results: &[AbiTy::I64],
            },
        ] {
            exports.insert(f.name.to_owned(), f);
        }
    }
    validate(bytes, exports, ModuleKind::Client { memory_mb, derived })
}

enum ModuleKind {
    Server,
    ServerWithoutRpc,
    Client { memory_mb: u16, derived: bool },
}

fn validate(bytes: &[u8], mut exports: HashMap<String, AbiFn>, kind: ModuleKind) -> Result<()> {
    ensure!(wire_rev(bytes)? == WIRE_REV, "wrong wire revision");
    let (memory_mb, derived) = match kind {
        ModuleKind::Client { memory_mb, derived } => (Some(memory_mb), derived),
        _ => (None, false),
    };
    let client = memory_mb.is_some();
    let features = if client {
        WasmFeatures::WASM1
            | WasmFeatures::BULK_MEMORY
            | WasmFeatures::REFERENCE_TYPES
            | WasmFeatures::SIGN_EXTENSION
            | WasmFeatures::SATURATING_FLOAT_TO_INT
            | WasmFeatures::MULTI_VALUE
    } else {
        WasmFeatures::default()
    };
    Validator::new_with_features(features).validate_all(bytes)?;
    let mut types = Vec::new();
    let mut funcs = Vec::new();
    let mut imports = HashSet::new();
    let mut imported_functions = 0;
    let mut memory = false;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::TypeSection(s) => {
                for t in s.into_iter_err_on_gc_types() {
                    types.push(t?);
                }
            }
            Payload::ImportSection(s) => {
                for i in s.into_imports() {
                    let i = i?;
                    if client {
                        ensure!(
                            i.module == abi::CLIENT_IMPORT_MODULE && imports.insert(i.name),
                            "invalid client import {}.{}",
                            i.module,
                            i.name
                        );
                        let TypeRef::Func(idx) = i.ty else {
                            bail!("non-function import")
                        };
                        let sig = abi::CLIENT_IMPORTS
                            .iter()
                            .find(|f| f.name == i.name && (derived || f.name != "fuel_exhausted"))
                            .ok_or_else(|| anyhow::anyhow!("forbidden import {}", i.name))?;
                        let t = &types[idx as usize];
                        ensure!(
                            matches_signature(t, *sig),
                            "invalid import signature {}",
                            i.name
                        );
                    } else {
                        ensure!(
                            matches!(i.module, "tentaflow" | "wasi_snapshot_preview1" | "wasi"),
                            "forbidden server import {}.{}",
                            i.module,
                            i.name
                        );
                    }
                    if let TypeRef::Func(idx) = i.ty {
                        funcs.push(idx);
                        imported_functions += 1;
                    }
                }
            }
            Payload::FunctionSection(s) => {
                for f in s {
                    funcs.push(f?);
                }
            }
            Payload::ExportSection(s) => {
                for e in s {
                    let e = e?;
                    if !client && !reserved(e.name) {
                        continue;
                    }
                    if matches!(kind, ModuleKind::ServerWithoutRpc)
                        && (e.name.starts_with(abi::SERVER_FN_EXPORT_PREFIX)
                            || e.name.starts_with(abi::AUTH_REPLAY_EXPORT_PREFIX))
                    {
                        continue;
                    }
                    if client && e.name == "memory" && e.kind == ExternalKind::Memory {
                        memory = true;
                        continue;
                    }
                    let Some(sig) = exports.remove(e.name) else {
                        bail!("forbidden export {}", e.name)
                    };
                    ensure!(
                        e.kind == ExternalKind::Func && e.index >= imported_functions,
                        "expected defined function {}",
                        e.name
                    );
                    let ty = funcs
                        .get(e.index as usize)
                        .ok_or_else(|| anyhow::anyhow!("unknown function"))?;
                    let t = &types[*ty as usize];
                    ensure!(
                        matches_signature(t, sig),
                        "invalid export signature {}",
                        e.name
                    );
                }
            }
            Payload::MemorySection(s) if client => {
                ensure!(s.count() == 1, "expected one memory");
                for m in s {
                    ensure!(
                        m?.maximum
                            .is_some_and(|max| max <= u64::from(memory_mb.unwrap()) * 16),
                        "invalid memory maximum"
                    );
                }
            }
            Payload::TableSection(s) if client => {
                ensure!(s.count() <= 1, "too many tables");
                for t in s {
                    ensure!(
                        t?.ty.maximum.is_some_and(|max| max <= 10_000),
                        "invalid table maximum"
                    );
                }
            }
            Payload::DataSection(s) if client => {
                let mut size = 0;
                for d in s {
                    size += d?.data.len();
                }
                ensure!(size <= 4 * 1024 * 1024, "data exceeds 4 MiB");
            }
            Payload::StartSection { .. } if client => bail!("client start section"),
            _ => {}
        }
    }
    ensure!(exports.is_empty(), "missing exports {:?}", exports.keys());
    ensure!(!client || memory, "missing memory export");
    ensure!(
        !derived || imports.contains("fuel_exhausted"),
        "missing fuel trap"
    );
    Ok(())
}
