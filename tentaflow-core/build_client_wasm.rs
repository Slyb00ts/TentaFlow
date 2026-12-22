// =============================================================================
// File: build_client_wasm.rs - the client.wasm build step of bundled Rust addons
// Purpose: for an addon whose manifest has a `[client]` table, build the
// browser module from the same crate (`--features client`,
// wasm32-unknown-unknown, own target dir), with the memory maximum and the
// 256 KiB stack fixed at link time, then drop the one export the linker adds
// for the SDK's getrandom backend. The rest (manifest `[client]` table, descriptor sections, wire stamp,
// validation) is `tentaflow-addon-wasm-check`. Included by `build.rs`
// (`#[path]`) and by the SDK test that builds the template addon both ways,
// so both run this exact code. Depends on std, `tentaflow-sdk-spec`,
// `wasmparser` and `wasm-encoder`.
// =============================================================================

use std::path::Path;
use std::process::Command;

use tentaflow_sdk_spec::protocol::ui::client_module::CLIENT_STACK_BYTES;

pub const UI_PROFILE: &str = "release-wasm-ui";

/// Exports the linker adds for `#[no_mangle]` symbols that only exist to be
/// linked by name (getrandom's custom backend). Nothing outside the module
/// may call them, and a client module exports exactly §4.2.
const LINKER_ONLY_EXPORTS: &[&str] = &["__getrandom_v03_custom"];

/// `CARGO_ENCODED_RUSTFLAGS` of the client build: the memory maximum and the
/// stack at link time, and getrandom's custom backend. Every `[client]
/// max_memory_mb` the manifest check admits (1-64) is a whole number of wasm
/// pages above the 256 KiB stack, so wasm-ld accepts each of them.
fn client_rustflags(max_memory_mb: u16) -> String {
    [
        format!(
            "-Clink-arg=--max-memory={}",
            u64::from(max_memory_mb) * 1024 * 1024
        ),
        format!("-Clink-arg=-zstack-size={CLIENT_STACK_BYTES}"),
        "--cfg".to_string(),
        "getrandom_backend=\"custom\"".to_string(),
    ]
    .join("\x1f")
}

/// Builds `client.wasm` of the addon crate in `addon_dir` into `target_dir`
/// (its own directory: the server build keeps `target-addon-wasm`) and
/// returns the linked module with the linker-only exports removed. The Cargo
/// artifact is left as Cargo wrote it; the result exists only in memory until
/// the caller writes the package file. The environment is cleaned like the
/// server build's: a parent's iOS flags break wasm-ld.
pub fn build_client_wasm(
    addon_dir: &Path,
    crate_name: &str,
    max_memory_mb: u16,
    target_dir: &Path,
) -> Result<Vec<u8>, String> {
    let rustflags = client_rustflags(max_memory_mb);
    let status = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--target",
            "wasm32-unknown-unknown",
            "--features",
            "client",
            "--profile",
            UI_PROFILE,
        ])
        .current_dir(addon_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags)
        .env_remove("RUSTFLAGS")
        .env_remove("CFLAGS")
        .env_remove("CXXFLAGS")
        .env_remove("IPHONEOS_DEPLOYMENT_TARGET")
        .status()
        .map_err(|e| format!("could not run cargo: {e}"))?;
    if !status.success() {
        return Err(format!("client.wasm build failed ({status})"));
    }
    let wasm = target_dir
        .join("wasm32-unknown-unknown")
        .join(UI_PROFILE)
        .join(format!("{crate_name}.wasm"));
    let bytes = std::fs::read(&wasm).map_err(|e| format!("{}: {e}", wasm.display()))?;
    remove_exports(&bytes, LINKER_ONLY_EXPORTS).map_err(|e| format!("{}: {e}", wasm.display()))
}

/// The module with the export section rewritten without `names`; every
/// other section is copied as it is. The functions stay linked (they are
/// called internally).
fn remove_exports(wasm: &[u8], names: &[&str]) -> Result<Vec<u8>, String> {
    use wasm_encoder::{ExportSection, Module, RawSection};
    use wasmparser::{Parser, Payload};

    let mut module = Module::new();
    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|e| e.to_string())?;
        if let Payload::ExportSection(reader) = &payload {
            let mut exports = ExportSection::new();
            for export in reader.clone() {
                let export = export.map_err(|e| e.to_string())?;
                if !names.contains(&export.name) {
                    exports.export(export.name, export.kind.into(), export.index);
                }
            }
            module.section(&exports);
        } else if let Some((id, range)) = payload.as_section() {
            module.section(&RawSection {
                id,
                data: &wasm[range],
            });
        }
    }
    Ok(module.finish())
}
