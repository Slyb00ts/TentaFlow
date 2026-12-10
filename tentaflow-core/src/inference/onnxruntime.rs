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
