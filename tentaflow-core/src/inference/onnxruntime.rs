// =============================================================================
// File: inference/onnxruntime.rs - the ONNX Runtime already mapped into the process
// =============================================================================
//
// On Linux sherpa-onnx links the shared ONNX Runtime (DT_NEEDED), so it is in
// the process before `ort` (load-dynamic) opens anything. `ort` must dlopen
// that very object: a second copy found by a directory search (another inode,
// or a system libonnxruntime) would run two runtimes side by side.

use std::path::PathBuf;

/// Path under which the loader mapped the process's ONNX Runtime, if one is
/// mapped. dlopen of this exact path returns the already-loaded object.
#[cfg(target_os = "linux")]
pub fn mapped_onnxruntime() -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: the symbol name is a NUL-terminated literal; RTLD_DEFAULT only
    // searches objects already in the global scope and loads nothing.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"OrtGetApiBase".as_ptr()) };
    if symbol.is_null() {
        return None;
    }
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: `symbol` is an address inside a mapped object and `info` is a
    // valid out-parameter; dladdr only fills it in.
    if unsafe { libc::dladdr(symbol, &mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: dli_fname points at the loader's NUL-terminated l_name, which
    // lives as long as the object stays mapped (it is never unloaded).
    let name = unsafe { CStr::from_ptr(info.dli_fname) };
    let path = PathBuf::from(OsStr::from_bytes(name.to_bytes()));
    let is_runtime = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("libonnxruntime.so"));
    is_runtime.then_some(path)
}

/// Other platforms do not link a shared ONNX Runtime at start-up.
#[cfg(not(target_os = "linux"))]
pub fn mapped_onnxruntime() -> Option<PathBuf> {
    None
}

/// `ort` runs in `load-dynamic` mode, so it needs to locate `libonnxruntime` at
/// runtime. We set `ORT_DYLIB_PATH` once - the runtime already mapped into the
/// process first, then the binary dir and standard locations - so a deploy
/// needs no env wiring.
pub(crate) fn ensure_ort_dylib() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // The runtime sherpa-onnx linked wins, even over ORT_DYLIB_PATH: any
        // other copy would be a second ONNX Runtime in the process.
        if let Some(mapped) = crate::inference::onnxruntime::mapped_onnxruntime() {
            std::env::set_var("ORT_DYLIB_PATH", &mapped);
            tracing::info!("[onnxruntime] ORT_DYLIB_PATH -> {} (already mapped)", mapped.display());
            return;
        }
        if std::env::var_os("ORT_DYLIB_PATH").is_some() {
            return;
        }
        let libname = if cfg!(target_os = "macos") {
            "libonnxruntime.dylib"
        } else if cfg!(target_os = "windows") {
            "onnxruntime.dll"
        } else {
            "libonnxruntime.so"
        };
        let mut search_dirs: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                search_dirs.push(dir.to_path_buf());
                search_dirs.push(dir.join("lib"));
            }
        }
        // Deployments can put only a versioned library in the platform linker directory.
        let linker_var = if cfg!(target_os = "macos") {
            "DYLD_LIBRARY_PATH"
        } else if cfg!(target_os = "windows") {
            "PATH"
        } else {
            "LD_LIBRARY_PATH"
        };
        if let Some(paths) = std::env::var_os(linker_var) {
            for dir in std::env::split_paths(&paths) {
                search_dirs.push(dir);
            }
        }
        for base in [
            "/usr/lib",
            "/usr/lib64",
            "/usr/local/lib",
            "/opt/onnxruntime/lib",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
        ] {
            search_dirs.push(std::path::PathBuf::from(base));
        }

        let found = search_dirs.iter().map(|d| d.join(libname)).find(|p| p.exists())
            .or_else(|| find_versioned_dylib(&search_dirs, libname));
        if let Some(found) = found {
            std::env::set_var("ORT_DYLIB_PATH", &found);
            tracing::info!("[onnxruntime] ORT_DYLIB_PATH -> {}", found.display());
        } else {
            tracing::warn!(
                "[onnxruntime] nie znaleziono {libname} (ani wersjonowanego) - ort load-dynamic zawiedzie"
            );
        }
    });
}

fn find_versioned_dylib(dirs: &[std::path::PathBuf], libname: &str) -> Option<std::path::PathBuf> {
    let prefix = format!("{libname}.");
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix))
            {
                return Some(entry.path());
            }
        }
    }
    None
}
