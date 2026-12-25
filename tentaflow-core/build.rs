// =============================================================================
// Plik: build.rs
// Opis: Build script - kompiluje addony do WASM (wasm32-wasip1) i pakuje je
//       jako dane osadzone w binarce (include_bytes!/include_str!).
//       Aktywny tylko gdy feature addon-runtime jest wlaczony.
// =============================================================================

use std::path::{Path, PathBuf};
use std::process::Command;

// Translation table rules shared with the crate, so the build refuses exactly
// what Core would refuse at runtime.
#[allow(dead_code)]
#[path = "src/addon/i18n_tables.rs"]
mod i18n_tables;

// The client.wasm step of bundled Rust addons; the addon SDK's test builds the
// template addon through the same file.
#[path = "build_client_wasm.rs"]
mod build_client_wasm;

fn main() {
    let out_dir_env = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // TENTAFLOW_FAST_BUILD=1 is a developer/test-only switch: it skips the
    // steps that dominate every rebuild of this crate but are irrelevant for
    // `cargo test`/`cargo check` (browser WASM codecs, addon compilation,
    // container context packing). Binaries built with it embed stale or
    // empty browser/addon/container assets and MUST NOT be shipped.
    println!("cargo:rerun-if-env-changed=TENTAFLOW_FAST_BUILD");
    // Declared unconditionally so the `cfg` below is known to rustc whether or
    // not this build sets it.
    println!("cargo::rustc-check-cfg=cfg(fast_build)");
    let fast_build = std::env::var("TENTAFLOW_FAST_BUILD")
        .map(|v| v == "1")
        .unwrap_or(false);
    if fast_build {
        println!(
            "cargo:warning=TENTAFLOW_FAST_BUILD=1: skipping wasm codec builds, addon compilation and container packing (dev/test only)"
        );
        // Visible to the crate itself, so the two tests that assert
        // `BUNDLED_ADDONS` is populated can mark themselves ignored here
        // instead of failing. They stay armed in every real build - an empty
        // `BUNDLED_ADDONS` in a shipped binary is exactly what they exist to
        // catch, and weakening the assertions would disarm that.
        println!("cargo:rustc-cfg=fast_build");
    }

    generate_process_calendar_data(&out_dir_env);

    // Compile the fused GPU crop-preprocess CUDA kernel (nvcc) and emit its link
    // flags. CUDA preprocessing is supported on Linux and Windows; macOS uses
    // Metal. Done early so a missing CUDA toolchain fails fast.
    compile_cuda_preprocess(&out_dir_env);

    // Skanuj manifesty serwisow tentaflow-containers/*/_services/*.toml,
    // waliduj semantycznie i wygeneruj services_generated.rs + services-manifest.js.
    // To musi byc PRZED dlugim WASM-buildem, zeby blad walidacji wykryl sie szybko.
    generate_services_manifest(&out_dir_env);

    // The editor's ProseMirror schema comes from the converter, the one
    // definition both sides read. Before the asset manifest, which hashes it.
    write_if_changed(
        &Path::new("www").join("js/generated/richdoc-schema.js"),
        tentaflow_richdoc::schema_js(),
    );
    // The renderers' value limits come from the table Core's tree walk
    // enforces, so the browser never refuses what Core let through.
    write_if_changed(
        &Path::new("www").join("js/generated/ui-limits.js"),
        tentaflow_sdk_spec::protocol::ui::limits::limits_js(),
    );

    println!("cargo:rerun-if-changed=../Cargo.toml");
    println!("cargo:rerun-if-changed=../Cargo.lock");
    println!("cargo:rerun-if-changed=build_client_wasm.rs");

    // Build every browser wasm binding (protocol codec, voxel renderer, quantum
    // simulator) and generate its wasm-bindgen JS glue under www/js/.
    // MUST run before generate_wwwroot_embed so the output reaches the embed.
    if !fast_build {
        for binding in BROWSER_WASM_BINDINGS {
            build_browser_wasm_bindings(binding);
        }
    }

    // Wygeneruj asset-manifest.js + sw-version.js + staly ASSET_BUILD_HASH z
    // SHA-256 calego frontu. MUSI byc PO wygenerowaniu wasm glue i
    // services-manifest.js (zeby wliczyc ich tresc) i PRZED wwwroot_embed
    // (zeby wynikowe pliki trafily do embed).
    generate_asset_manifest(&out_dir_env);

    // Generuj wwwroot_embed.rs - pliki statyczne wbudowane w binarie
    // (po wygenerowaniu services-manifest.js, zeby trafil do embed).
    generate_wwwroot_embed(&out_dir_env);

    // Pakuj kontekst dockerow (tentaflow-containers + shared Rust crates)
    // jako tar.gz wbudowany w binarce - deploy module rozpakowuje to do tmpdir
    // i robi `docker build` bez wymagania zewnetrznych zrodel.
    if fast_build {
        std::fs::write(out_dir_env.join("container_bundle.tar.gz"), b"").unwrap();
    } else {
        pack_container_contexts(&out_dir_env);
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let bundle_dir = out_dir.join("addon_bundles");
    std::fs::create_dir_all(&bundle_dir).unwrap();

    // Sprawdz czy wasm32-wasip1 target jest zainstalowany
    let has_wasm_target = !fast_build && check_wasm_target();

    // Zbierz informacje o skompilowanych addonach
    let mut bundled_addons: Vec<BundledAddonInfo> = Vec::new();

    let addons_dir = Path::new("addons");
    rerun_if_changed_recursive(addons_dir);
    // Bundled Rust addons build against the SDK and its macros by path, so a
    // change there must rebuild them (client.wasm in particular, whose
    // runtime and stubs live in the SDK).
    for sdk_crate in ["addon-sdk/sdk", "addon-sdk/macros"] {
        let sdk_crate = Path::new(sdk_crate);
        println!(
            "cargo:rerun-if-changed={}",
            sdk_crate.join("Cargo.toml").display()
        );
        rerun_if_changed_recursive(&sdk_crate.join("src"));
    }
    // The embeddings-chunker addon compiles this file of Core through `#[path]`.
    println!("cargo:rerun-if-changed=src/services/document/chunks.rs");
    // Bundled C# addons reference the C# SDK project, its [ServerFn] source
    // generator and build/TentaFlow.ServerFns.targets: a change there changes
    // their exports and server_fns.cbor on every platform.
    register_dotnet_tree(Path::new(DOTNET_SDK_DIR));
    if let Ok(entries) = std::fs::read_dir(addons_dir) {
        // read_dir order is the file system's; sorted, BUNDLED_ADDONS lists
        // the addons in the same order on every machine.
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for addon_dir in entries {
            if !addon_dir.is_dir() {
                continue;
            }
            let manifest_path = addon_dir.join("manifest.toml");
            if !manifest_path.exists() {
                continue;
            }

            // The attack fixture is built explicitly by sandbox security tests,
            // never distributed as an installable application.
            if addon_dir.file_name().and_then(|n| n.to_str()) == Some("malicious-addon") {
                continue;
            }

            // Checked for every bundled addon, also in fast builds that skip
            // the WASM: a missing locale or a drifted key set fails the build.
            let i18n_files = match i18n_tables::check_bundled_tables(&addon_dir) {
                Ok(files) => files,
                Err(e) => panic!(
                    "\n\nAddon '{}' - translation tables: {e}\n",
                    addon_dir.display()
                ),
            };

            // The manifest `runtime` field is the source of truth for which
            // toolchain builds the addon (must match language_adapter.rs):
            // "dotnet" → dotnet publish, everything else (wasmtime/wasmi, or
            // unset) → cargo. Gating on the manifest - not on which project
            // file happens to exist - keeps the build path aligned with the
            // adapter the host will select at load time.
            let manifest = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
            let metadata: BundleManifest = toml::from_str(&manifest)
                .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
            let is_dotnet = metadata.addon.runtime.as_deref() == Some("dotnet");
            let csproj = if is_dotnet {
                find_csproj(&addon_dir)
            } else {
                None
            };
            let is_rust = !is_dotnet && addon_dir.join("Cargo.toml").exists();
            if is_dotnet && csproj.is_none() {
                println!(
                    "cargo:warning=Addon '{}' - manifest runtime=\"dotnet\" ale brak pliku .csproj, pomijam",
                    addon_dir.file_name().unwrap().to_string_lossy()
                );
                continue;
            }
            if !is_rust && !is_dotnet {
                continue;
            }

            let addon_id = addon_dir.file_name().unwrap().to_string_lossy().to_string();
            assert_eq!(
                metadata.addon.id,
                addon_id,
                "{}: addon.id must match the directory name",
                manifest_path.display()
            );
            assert!(
                !metadata.addon.name.trim().is_empty(),
                "{}: addon.name must not be blank",
                manifest_path.display()
            );

            // Źródła addonów są śledzone bez wyników dotnet publish i Cargo.
            let src_dir = addon_dir.join("src");
            if src_dir.is_dir() {
                for src_entry in walkdir_rs(&src_dir) {
                    println!("cargo:rerun-if-changed={}", src_entry.display());
                }
            }
            if is_rust {
                println!(
                    "cargo:rerun-if-changed={}",
                    addon_dir.join("Cargo.toml").display()
                );
            }
            if csproj.is_some() {
                register_dotnet_tree(&addon_dir);
            }
            println!(
                "cargo:rerun-if-changed={}",
                addon_dir.join("manifest.toml").display()
            );
            if src_dir.is_dir() {
                println!("cargo:rerun-if-changed={}", src_dir.display());
            }
            if addon_dir.join("migrations").exists() {
                println!(
                    "cargo:rerun-if-changed={}",
                    addon_dir.join("migrations").display()
                );
            }
            if addon_dir.join("flows").exists() {
                println!(
                    "cargo:rerun-if-changed={}",
                    addon_dir.join("flows").display()
                );
            }

            println!(
                "cargo:warning=Addon '{}' - rozpoczynam budowanie WASM",
                addon_id
            );

            if is_dotnet {
                // Addon .NET (NativeAOT-LLVM) - dotnet publish do wasm32-wasip1.
                let wasm_path = match build_dotnet_addon(&addon_dir, &addon_id) {
                    Some(p) => p,
                    None => continue,
                };
                let bundle_addon_dir = bundle_dir.join(&addon_id);
                std::fs::create_dir_all(&bundle_addon_dir).unwrap();
                bundle_server(&wasm_path, &bundle_addon_dir, true);
                std::fs::copy(
                    addon_dir.join("manifest.toml"),
                    bundle_addon_dir.join("manifest.toml"),
                )
                .unwrap();
                for file in &["SKILL.md", "DESCRIPTION.md", "blocks.json", "icon.png"] {
                    let src = addon_dir.join(file);
                    if src.exists() {
                        std::fs::copy(&src, bundle_addon_dir.join(file)).ok();
                    }
                }
                copy_dir_flat(
                    &addon_dir.join("migrations"),
                    &bundle_addon_dir.join("migrations"),
                );
                copy_dir_flat(&addon_dir.join("flows"), &bundle_addon_dir.join("flows"));
                bundle_i18n(&bundle_addon_dir, &i18n_files);
                bundled_addons.push(BundledAddonInfo {
                    id: addon_id,
                    name: metadata.addon.name,
                    bundle_path: bundle_addon_dir,
                });
                continue;
            }

            if !has_wasm_target {
                println!(
                    "cargo:warning=Addon '{}' - pomijam: brak wasm32-wasip1 target \
                     (zainstaluj: rustup target add wasm32-wasip1)",
                    addon_id
                );
                continue;
            }

            // Kompiluj addon do WASM
            // WAZNE: usun RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS z parent process -
            // build-rust.sh ustawia flagi iOS (-mios-version-min, libclang_rt.ios.a)
            // ktore powoduja blad linkera WASM (rust-lld nie obsluguje flag iOS)
            // Osobny target omija blokade nadrzednego Cargo i wspoldzieli zaleznosci addonow.
            let addon_root = shared_wasm_target("target-addon-wasm");
            ensure_cachedir_tag(&addon_root);
            let addon_target = addon_root.join(tentaflow_sdk_spec::ADDON_WIRE_REV.to_string());
            let status = Command::new("cargo")
                .args([
                    "build",
                    "--locked",
                    "--target",
                    "wasm32-wasip1",
                    "--profile",
                    "release-wasm",
                ])
                .current_dir(&addon_dir)
                .env("CARGO_TARGET_DIR", &addon_target)
                .env_remove("RUSTFLAGS")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("CFLAGS")
                .env_remove("CXXFLAGS")
                .env_remove("IPHONEOS_DEPLOYMENT_TARGET")
                .status();

            match status {
                Ok(s) if s.success() => {
                    println!(
                        "cargo:warning=Addon '{}' - kompilacja WASM zakonczona pomyslnie",
                        addon_id
                    );
                }
                // A bundled Rust addon that does not build must fail the build:
                // skipping it shipped a binary with the addon silently missing.
                // The child's compiler output went to this script's stderr, which
                // cargo prints together with the panic.
                Ok(s) => panic!("Addon '{addon_id}' - WASM build failed ({s})"),
                Err(e) => panic!("Addon '{addon_id}' - could not run cargo: {e}"),
            }

            // Znajdz skompilowany .wasm - nazwa crate z Cargo.toml (zamien '-' na '_')
            let wasm_crate_name = read_crate_name(&addon_dir)
                .unwrap_or_else(|| format!("tentaflow_addon_{}", addon_id));
            let wasm_filename = format!("{}.wasm", wasm_crate_name);
            let wasm_path = addon_target
                .join("wasm32-wasip1/release-wasm")
                .join(&wasm_filename);

            if !wasm_path.exists() {
                panic!(
                    "Addon '{}' - built but no .wasm at {}",
                    addon_id,
                    wasm_path.display()
                );
            }

            // Skopiuj bundle (wasm + metadane) do OUT_DIR
            let bundle_addon_dir = bundle_dir.join(&addon_id);
            std::fs::create_dir_all(&bundle_addon_dir).unwrap();

            // Kopiuj WASM
            bundle_server(&wasm_path, &bundle_addon_dir, false);

            // A `[client]` table means the addon ships client.wasm, built from
            // the same crate with `--features client`; stamping, validation and
            // client_fns.cbor follow in the bundle generator.
            if let Some(memory_mb) = tentaflow_addon_wasm_check::client_memory_mb(&manifest)
                .unwrap_or_else(|e| panic!("Addon '{addon_id}' - manifest [client]: {e}"))
            {
                assert!(
                    check_wasm_browser_target(),
                    "Addon '{addon_id}' declares [client] but the wasm32-unknown-unknown \
                     target is missing (rustup target add wasm32-unknown-unknown)"
                );
                let client_root = shared_wasm_target("target-addon-client-wasm");
                ensure_cachedir_tag(&client_root);
                let client_target =
                    client_root.join(tentaflow_sdk_spec::ADDON_WIRE_REV.to_string());
                let client = build_client_wasm::build_client_wasm(
                    &addon_dir,
                    &wasm_crate_name,
                    memory_mb,
                    &client_target,
                )
                .unwrap_or_else(|e| panic!("Addon '{addon_id}' - {e}"));
                write_if_changed(
                    &bundle_addon_dir
                        .join(tentaflow_sdk_spec::protocol::ui::client_module::CLIENT_WASM_FILE),
                    // Stamped here already, so the generator's stamp rewrites
                    // nothing and the included file keeps its mtime.
                    tentaflow_addon_wasm_check::stamp(&client).unwrap(),
                );
            }

            // Kopiuj metadane
            std::fs::copy(
                addon_dir.join("manifest.toml"),
                bundle_addon_dir.join("manifest.toml"),
            )
            .unwrap();

            for file in &["SKILL.md", "DESCRIPTION.md", "blocks.json", "icon.png"] {
                let src = addon_dir.join(file);
                if src.exists() {
                    std::fs::copy(&src, bundle_addon_dir.join(file)).ok();
                }
            }

            // Kopiuj migracje jesli sa
            let migrations_dir = addon_dir.join("migrations");
            if migrations_dir.exists() {
                let dest_migrations = bundle_addon_dir.join("migrations");
                std::fs::create_dir_all(&dest_migrations).unwrap();
                if let Ok(entries) = std::fs::read_dir(&migrations_dir) {
                    for m in entries.flatten() {
                        std::fs::copy(m.path(), dest_migrations.join(m.file_name())).ok();
                    }
                }
            }

            // Kopiuj flows jesli sa
            let flows_dir = addon_dir.join("flows");
            if flows_dir.exists() {
                let dest_flows = bundle_addon_dir.join("flows");
                std::fs::create_dir_all(&dest_flows).unwrap();
                if let Ok(entries) = std::fs::read_dir(&flows_dir) {
                    for f in entries.flatten() {
                        std::fs::copy(f.path(), dest_flows.join(f.file_name())).ok();
                    }
                }
            }

            bundle_i18n(&bundle_addon_dir, &i18n_files);

            bundled_addons.push(BundledAddonInfo {
                id: addon_id,
                name: metadata.addon.name,
                bundle_path: bundle_addon_dir,
            });
        }
    }

    // Generuj plik Rust z osadzonymi danymi addonow
    generate_bundled_rs(&out_dir, &bundled_addons);
}

// =============================================================================
// GPU crop-preprocess CUDA kernel - nvcc compile + link flags
// =============================================================================

/// Compiles the fused-preprocess CUDA kernels (`cuda/crop_resize_normalize.cu`,
/// `cuda/nv12_to_rgb_resize_normalize.cu`) and the in-place privacy mosaic
/// (`cuda/nv12_mosaic_regions.cu`) into static libs in OUT_DIR via
/// nvcc i emituje flagi linkera dla bibliotek oraz runtime CUDA. Jawna funkcja
/// `vision-cuda-preprocess` włącza tę ścieżkę, więc buildy AMD/Intel nie wywołują
/// nvcc. `--fmad=false` zachowuje zgodność obliczeń próbkowania f64 z CPU
/// `resize_rgb` (kontrakcja FMA może zmienić zaokrąglenie na granicy Q8).
fn compile_cuda_preprocess(out_dir: &Path) {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS");
    let want = matches!(target_os.as_deref(), Ok("linux" | "windows"))
        && std::env::var_os("CARGO_FEATURE_INFERENCE_VISION_GPU").is_some()
        && std::env::var_os("CARGO_FEATURE_VISION_ORT").is_some()
        && std::env::var_os("CARGO_FEATURE_VISION_CUDA_PREPROCESS").is_some();
    if !want {
        return;
    }

    let windows = target_os.as_deref() == Ok("windows");
    let nvcc = locate_nvcc();
    // CUDA lib dir: <cuda-root>/lib64 on Linux, <cuda-root>\lib\x64 on Windows
    // (nvcc lives in <cuda-root>/bin).
    let cuda_lib_dir = nvcc
        .parent()
        .and_then(|bin| bin.parent())
        .map(|root| {
            if windows {
                root.join("lib").join("x64")
            } else {
                root.join("lib64")
            }
        })
        .filter(|p| p.is_dir());

    // Each fused kernel compiles to its own static lib in OUT_DIR. `--fmad=false`
    // keeps the shared f64 sampling math bit-for-bit with the CPU `resize_rgb`.
    // MSVC wants <name>.lib and the dynamic CRT Rust links; -fPIC is a GCC flag.
    for (src, name) in [
        ("cuda/crop_resize_normalize.cu", "tf_crop_resize"),
        ("cuda/nv12_to_rgb_resize_normalize.cu", "tf_nv12_preprocess"),
        ("cuda/nv12_mosaic_regions.cu", "tf_nv12_mosaic"),
    ] {
        let cu = Path::new(src);
        if !cu.exists() {
            panic!("CUDA preprocess source missing: {}", cu.display());
        }
        println!("cargo:rerun-if-changed={src}");

        let lib_path = if windows {
            out_dir.join(format!("{name}.lib"))
        } else {
            out_dir.join(format!("lib{name}.a"))
        };
        let mut cmd = Command::new(&nvcc);
        cmd.arg("-O3").arg("-Xcompiler");
        if windows {
            cmd.arg("/MD");
        } else {
            cmd.arg("-fPIC");
        }
        let status = cmd
            .arg("--fmad=false")
            .arg("-lib")
            .arg(cu)
            .arg("-o")
            .arg(&lib_path)
            .status()
            .unwrap_or_else(|e| panic!("failed to run nvcc ({}): {e}", nvcc.display()));
        if !status.success() {
            panic!("nvcc failed to compile {} (status {status})", cu.display());
        }
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=tf_crop_resize");
    println!("cargo:rustc-link-lib=static=tf_nv12_preprocess");
    println!("cargo:rustc-link-lib=static=tf_nv12_mosaic");
    if let Some(dir) = &cuda_lib_dir {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
    println!("cargo:rustc-link-lib=dylib=cudart");
    if !windows {
        // Debian/Ubuntu ship libcudart in the multiarch dir; keep both searchable.
        println!("cargo:rustc-link-search=native=/usr/lib/x86_64-linux-gnu");
        // nvcc-generated host stubs pull the C++ runtime (MSVC links it by default).
        println!("cargo:rustc-link-lib=dylib=stdc++");
    }
}

/// Locates nvcc: `$NVCC`, then the pinned/standard CUDA install paths
/// (`CUDA_PATH` on Windows), then PATH.
fn locate_nvcc() -> PathBuf {
    println!("cargo:rerun-if-env-changed=NVCC");
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    if let Ok(p) = std::env::var("NVCC") {
        return PathBuf::from(p);
    }
    if let Ok(root) = std::env::var("CUDA_PATH") {
        let cand = Path::new(&root).join("bin").join("nvcc.exe");
        if cand.exists() {
            return cand;
        }
    }
    for cand in ["/usr/local/cuda-13.0/bin/nvcc", "/usr/local/cuda/bin/nvcc"] {
        if Path::new(cand).exists() {
            return PathBuf::from(cand);
        }
    }
    PathBuf::from("nvcc")
}

// =============================================================================
// Struktury pomocnicze
// =============================================================================

#[derive(serde::Deserialize)]
struct BundleManifest {
    addon: BundleMetadata,
}

#[derive(serde::Deserialize)]
struct BundleMetadata {
    id: String,
    name: String,
    runtime: Option<String>,
}

struct BundledAddonInfo {
    id: String,
    name: String,
    bundle_path: PathBuf,
}

// =============================================================================
// Sprawdzanie dostepnosci wasm32-wasip1 target
// =============================================================================

fn check_wasm_target() -> bool {
    let output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output();

    match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            stdout.lines().any(|line| line.trim() == "wasm32-wasip1")
        }
        Err(_) => {
            println!(
                "cargo:warning=Nie udalo sie uruchomic rustup - pomijam sprawdzanie WASM target"
            );
            false
        }
    }
}

// Osobne cache WASM wspoldziela zaleznosci bez blokowania targetu nadrzednego Cargo.
/// Cargo's `CACHEDIR.TAG` at the root of a nested target directory: the
/// retention wrapper (`scripts/cargo-build.py`, `[nested_targets]`) prunes
/// only a root that carries it, and Cargo writes its own tag one level down
/// when the directory is split by wire revision.
fn ensure_cachedir_tag(dir: &Path) {
    std::fs::create_dir_all(dir).expect("Nie można utworzyć katalogu cache WASM");
    let cache_tag = dir.join("CACHEDIR.TAG");
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&cache_tag) {
        Ok(mut file) => std::io::Write::write_all(
            &mut file,
            b"Signature: 8a477f597d28d172789f06886806bc55\n# Cache Cargo dla WASM.\n",
        )
        .expect("Nie można zapisać znacznika cache WASM"),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("Nie można utworzyć znacznika cache WASM: {error}"),
    }
}

fn shared_wasm_target(directory: &str) -> PathBuf {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest.parent().unwrap_or(&manifest);
    repo_root.join(directory)
}

// =============================================================================
// Addony .NET - dotnet publish (NativeAOT-LLVM) do wasm32-wasip1
// =============================================================================

/// Znajduje plik .csproj w katalogu addonu (poziom root).
fn find_csproj(addon_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(addon_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e == "csproj").unwrap_or(false) {
            return Some(path);
        }
    }
    None
}

/// Marker `scripts/setup.sh` and `scripts/setup.ps1` touch after installing
/// the WASI SDK. While the SDK is missing build.rs watches it: Cargo cannot
/// watch a directory that does not exist yet, and a watched missing path
/// would rerun every build.
const WASI_SDK_INSTALL_MARKER: &str = "target-addon-dotnet/wasi-sdk-installed";

/// The WASI SDK of a native publish and its identity (path plus the `VERSION`
/// record: release, wasi-libc and LLVM revisions), or why there is none.
/// WASI_SDK_PATH wins; otherwise it is exactly the directory the setup
/// scripts install: `wasi-sdk-<WASI_SDK_VERSION>-<arch>-<os>` in the native
/// cache. The version must be the one NativeAOT-LLVM was built for - a newer
/// wasm-ld rejects its flags. Every variable read here is registered first.
fn resolve_wasi_sdk() -> Result<(PathBuf, String), String> {
    for var in [
        "WASI_SDK_PATH",
        "TENTAFLOW_NATIVE_CACHE",
        "XDG_CACHE_HOME",
        "HOME",
        "SystemDrive",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    // An empty variable counts as unset, as `${VAR:-default}` in setup.sh.
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let path = match var("WASI_SDK_PATH") {
        Some(path) => PathBuf::from(path),
        None => {
            let version = pinned_version("WASI_SDK_VERSION")
                .ok_or("brak WASI_SDK_VERSION w scripts/versions.env")?;
            let arch = match std::env::consts::ARCH {
                "x86_64" => "x86_64",
                "aarch64" => "arm64",
                other => return Err(format!("WASI SDK nie ma wydania dla architektury {other}")),
            };
            let os = match std::env::consts::OS {
                "linux" | "macos" | "windows" => std::env::consts::OS,
                other => return Err(format!("WASI SDK nie ma wydania dla systemu {other}")),
            };
            // Same default as scripts/native-libs/common.sh and scripts/lib/windows.ps1.
            let cache = var("TENTAFLOW_NATIVE_CACHE")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    if cfg!(windows) {
                        let drive = var("SystemDrive")
                            .map(|d| d.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "C:".to_string());
                        PathBuf::from(format!("{drive}\\")).join("tentaflow-native")
                    } else {
                        var("XDG_CACHE_HOME")
                            .map(PathBuf::from)
                            .unwrap_or_else(|| {
                                PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                                    .join(".cache")
                            })
                            .join("tentaflow-native-libs")
                    }
                });
            cache.join(format!("wasi-sdk-{version}-{arch}-{os}"))
        }
    };
    // Until the SDK is usable the install marker is watched: setup touches it
    // after an install, which unpacks the archive with its old mtimes, so
    // the SDK directory alone could miss a reinstall.
    let watch_install_marker = || {
        let marker = shared_wasm_target(WASI_SDK_INSTALL_MARKER);
        std::fs::create_dir_all(marker.parent().unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", marker.display()));
        if !marker.exists() {
            std::fs::write(&marker, b"").unwrap_or_else(|e| panic!("{}: {e}", marker.display()));
        }
        println!("cargo:rerun-if-changed={}", marker.display());
    };
    if !path.is_dir() {
        watch_install_marker();
        return Err(format!(
            "brak WASI SDK w {} (instaluje go scripts/setup.sh / scripts\\setup.ps1; \
             albo ustaw WASI_SDK_PATH)",
            path.display()
        ));
    }
    let version_file = path.join("VERSION");
    if !path.join("share/wasi-sysroot").is_dir() || !version_file.is_file() {
        // A broken install: the marker covers a reinstall by setup, the
        // existing directory a repair by hand; nothing missing is watched.
        watch_install_marker();
        println!("cargo:rerun-if-changed={}", path.display());
        return Err(format!(
            "niekompletny WASI SDK w {} (brak share/wasi-sysroot lub VERSION; \
             usun katalog i uruchom scripts/setup.sh / scripts\\setup.ps1)",
            path.display()
        ));
    }
    println!("cargo:rerun-if-changed={}", version_file.display());
    let version = std::fs::read_to_string(&version_file)
        .map_err(|e| format!("{}: {e}", version_file.display()))?;
    let identity = format!("wasi-sdk {}\n{}", path.display(), version.trim());
    Ok((path, identity))
}

/// Value of KEY in scripts/versions.env - the one place toolchain pins live.
fn pinned_version(key: &str) -> Option<String> {
    let path = Path::new("../scripts/versions.env");
    println!("cargo:rerun-if-changed={}", path.display());
    let content = std::fs::read_to_string(path).ok()?;
    content.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix('='))
            .map(str::to_string)
    })
}

/// Buduje addon .NET przez `dotnet publish -r wasi-wasm` (NativeAOT-LLVM,
/// bare module wasip1 przez IlcLlvmTarget + LinkerFlavor z Directory.Build.rsp
/// addonu). Zwraca sciezke do wynikowego .wasm albo None (skip z warningiem) -
/// jak Rustowa sciezka przy braku targetu wasm32-wasip1.
fn build_dotnet_addon(addon_dir: &Path, addon_name: &str) -> Option<PathBuf> {
    // Every toolchain input is registered before any early return, so a run
    // that skipped the addon for a missing or changed toolchain reruns once
    // the toolchain changes. The ILCompiler pin lives in versions.env; the
    // WASI SDK resolver registers what it reads itself.
    println!("cargo:rerun-if-env-changed=DOTNET_ROOT");
    println!("cargo:rerun-if-env-changed=PATH");
    println!("cargo:rerun-if-changed=../scripts/versions.env");
    println!("cargo:rerun-if-changed=addons/Directory.Build.props");

    let out = shared_wasm_target("target-addon-dotnet").join(addon_name);
    // NativeAOT-LLVM ships host packages for linux-x64, linux-arm64 and
    // win-x64 only, so on macOS the publish runs in a Linux container.
    let published = if cfg!(target_os = "macos") {
        publish_dotnet_in_container(addon_dir, addon_name, &out)
    } else {
        publish_dotnet_native(addon_dir, addon_name, &out)
    };
    if !published {
        return None;
    }
    println!(
        "cargo:warning=Addon '{}' - kompilacja WASM (.NET) zakonczona pomyslnie",
        addon_name
    );
    published_dotnet_wasm(&out.join(DOTNET_PUBLISH_SUBDIR)).pop()
}

/// The directory build.rs publishes a C# addon into, beside its
/// `inputs.sha256` stamp. It lies outside every source tree and only build.rs
/// writes it, so a `dotnet publish` by hand (which lands in the project's own
/// `bin/`) can never pass for the output of the stamped inputs.
const DOTNET_PUBLISH_SUBDIR: &str = "publish";
const DOTNET_ARTIFACTS_SUBDIR: &str = "artifacts";
/// The `dotnet` arguments of both publish paths, before `-o <publish>
/// --artifacts-path <artifacts>`. Part of the inputs hash: a change in how
/// the module is built invalidates every stamp.
const DOTNET_PUBLISH_ARGS: [&str; 5] = ["publish", "-c", "Release", "-r", "wasi-wasm"];
const DOTNET_STAMP_FILE: &str = "inputs.sha256";

/// Every .wasm in a publish directory.
fn published_dotnet_wasm(publish: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(publish)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "wasm"))
        .collect()
}

/// True when the stamp beside the publish directory names these inputs. The
/// stamp is removed before a publish starts and written only after its
/// outputs were checked, so a match proves the files came from these inputs.
fn dotnet_publish_is_current(out: &Path, inputs: &str) -> bool {
    std::fs::read_to_string(out.join(DOTNET_STAMP_FILE)).is_ok_and(|s| s == inputs)
        && published_dotnet_wasm(&out.join(DOTNET_PUBLISH_SUBDIR)).len() == 1
        && out
            .join(DOTNET_PUBLISH_SUBDIR)
            .join("server_fns.cbor")
            .is_file()
}

/// Drops the stamp, the previous outputs and every intermediate, and returns
/// the empty publish and MSBuild artifacts directories. A publish always
/// starts from a clean artifacts directory (`--artifacts-path`, which also
/// holds the SDK and generator projects' outputs): the incremental inputs of
/// the ILCompiler targets do not include the WASI SDK, so a module built
/// against another toolchain would otherwise be reused and stamped.
fn dotnet_publish_begin(out: &Path) -> (PathBuf, PathBuf) {
    let remove = |result: std::io::Result<()>, path: &Path| match result {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}: {e}", path.display()),
    };
    let stamp = out.join(DOTNET_STAMP_FILE);
    remove(std::fs::remove_file(&stamp), &stamp);
    let dirs = [DOTNET_PUBLISH_SUBDIR, DOTNET_ARTIFACTS_SUBDIR].map(|sub| {
        let dir = out.join(sub);
        remove(std::fs::remove_dir_all(&dir), &dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        dir
    });
    let [publish, artifacts] = dirs;
    (publish, artifacts)
}

/// Validates what a successful publish left - one module that passes the
/// server checks against its `server_fns.cbor` - and only then writes the
/// stamp.
fn dotnet_publish_finish(out: &Path, inputs: &str, addon_name: &str) -> bool {
    use tentaflow_addon_wasm_check as check;
    let publish = out.join(DOTNET_PUBLISH_SUBDIR);
    let refuse = |why: String| {
        println!("cargo:warning=Addon '{addon_name}' - {why}, pomijam");
        false
    };
    let wasm = published_dotnet_wasm(&publish);
    let [wasm] = wasm.as_slice() else {
        return refuse(format!("oczekiwano jednego .wasm w {}", publish.display()));
    };
    let descriptor = publish.join("server_fns.cbor");
    let checked = std::fs::read(wasm)
        .map_err(|e| e.to_string())
        .and_then(|bytes| check::stamp(&bytes).map_err(|e| e.to_string()))
        .and_then(|module| {
            let descriptor = std::fs::read(&descriptor).map_err(|e| e.to_string())?;
            check::validate_server(&module, &descriptor).map_err(|e| e.to_string())
        });
    if let Err(e) = checked {
        return refuse(format!("{}: {e}", wasm.display()));
    }
    write_if_changed(&out.join(DOTNET_STAMP_FILE), inputs);
    true
}

/// The dotnet SDK `dotnet publish` will use in `addon_dir` (global.json is
/// resolved from there): its version and the `sdk` directory it comes from.
/// That directory is registered, so installing or removing an SDK reruns
/// the build.
fn dotnet_sdk_identity(addon_dir: &Path) -> Option<String> {
    let run = |arg: &str| {
        Command::new("dotnet")
            .arg(arg)
            .current_dir(addon_dir)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let version = run("--version")?.trim().to_string();
    let sdks = run("--list-sdks")?;
    let base = sdks.lines().find_map(|line| {
        line.strip_prefix(version.as_str())?
            .trim()
            .strip_prefix('[')?
            .strip_suffix(']')
            .map(str::to_string)
    })?;
    println!("cargo:rerun-if-changed={base}");
    Some(format!("dotnet-sdk {version} {base}"))
}

/// `dotnet publish` on the host (Linux, Windows). Returns false after a
/// warning when the toolchain is missing or the publish fails. A matching
/// stamp skips the publish, which otherwise always rebuilds from a clean
/// artifacts directory (`dotnet_publish_begin`).
fn publish_dotnet_native(addon_dir: &Path, addon_name: &str, out: &Path) -> bool {
    let (wasi_sdk, wasi) = match resolve_wasi_sdk() {
        Ok(found) => found,
        Err(why) => {
            println!("cargo:warning=Addon '{addon_name}' - pomijam: {why}");
            return false;
        }
    };

    let Some(dotnet) = dotnet_sdk_identity(addon_dir) else {
        println!(
            "cargo:warning=Addon '{}' - pomijam: brak dotnet SDK w PATH \
             (zainstaluj .NET 10 SDK aby budowac addony C#)",
            addon_name
        );
        return false;
    };

    let inputs = dotnet_addon_inputs_hash(
        &[addon_dir, Path::new(DOTNET_SDK_DIR)],
        &[
            Path::new("addons/Directory.Build.props"),
            Path::new("../scripts/versions.env"),
        ],
        &format!("native\n{dotnet}\n{wasi}"),
    );
    if dotnet_publish_is_current(out, &inputs) {
        return true;
    }
    let (publish, artifacts) = dotnet_publish_begin(out);

    let status = Command::new("dotnet")
        .args(DOTNET_PUBLISH_ARGS)
        .arg("-o")
        .arg(&publish)
        .arg("--artifacts-path")
        .arg(&artifacts)
        .current_dir(addon_dir)
        .env("WASI_SDK_PATH", &wasi_sdk)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status();

    match status {
        Ok(s) if s.success() => dotnet_publish_finish(out, &inputs, addon_name),
        Ok(s) => {
            println!(
                "cargo:warning=Addon '{}' - blad dotnet publish (kod: {}), pomijam",
                addon_name, s
            );
            false
        }
        Err(e) => {
            println!(
                "cargo:warning=Addon '{}' - nie udalo sie uruchomic dotnet: {}, pomijam",
                addon_name, e
            );
            false
        }
    }
}

/// The C# SDK project (with its generator and MSBuild targets) every
/// bundled C# addon references, relative to this crate.
const DOTNET_SDK_DIR: &str = "../tentaflow-sdk-dotnet/TentaFlow.Sdk";

/// Named volume holding the container's NuGet cache across builds.
const DOTNET_ADDON_NUGET_VOLUME: &str = "tentaflow-dotnet-addons-nuget";

/// `dotnet publish` inside the image of `scripts/dotnet-addons/Dockerfile`.
/// The repo is mounted read-only at its host path, with only the addon, the
/// SDK project and the build-controlled output directory (publish and MSBuild
/// artifacts) writable, and
/// the container runs as the host uid. A matching stamp skips the container
/// when nothing changed since the last successful publish.
fn publish_dotnet_in_container(addon_dir: &Path, addon_name: &str, out: &Path) -> bool {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().unwrap_or(&manifest_dir).to_path_buf();
    let addon_dir = match addon_dir.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            println!("cargo:warning=Addon '{addon_name}' - {e}, pomijam");
            return false;
        }
    };
    // Both bundled C# addons reference this project (ProjectReference).
    let sdk_dir = repo_root.join("tentaflow-sdk-dotnet/TentaFlow.Sdk");
    let dockerfile = repo_root.join("scripts/dotnet-addons/Dockerfile");
    println!("cargo:rerun-if-changed={}", dockerfile.display());

    let Some((image, build_args, platform)) = dotnet_addon_image(&dockerfile) else {
        println!(
            "cargo:warning=Addon '{addon_name}' - pomijam: brak pinow obrazu .NET \
             w scripts/versions.env lub {}",
            dockerfile.display()
        );
        return false;
    };

    // The image tag hashes the Dockerfile and every pin it is built from
    // (dotnet SDK image digest, WASI SDK version and checksum).
    let inputs = dotnet_addon_inputs_hash(
        &[&addon_dir, &sdk_dir],
        &[
            &repo_root.join("tentaflow-core/addons/Directory.Build.props"),
            &repo_root.join("scripts/versions.env"),
        ],
        &format!("container\n{image}"),
    );
    if dotnet_publish_is_current(out, &inputs) {
        return true;
    }

    match Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
    {
        Ok(o) if o.status.success() => {}
        Ok(_) => {
            println!(
                "cargo:warning=Addon '{addon_name}' - pomijam: demon Dockera nie odpowiada \
                 (macOS buduje addony C# w kontenerze; uruchom: colima start --cpu 4 --memory 4)"
            );
            return false;
        }
        Err(_) => {
            println!(
                "cargo:warning=Addon '{addon_name}' - pomijam: brak docker w PATH \
                 (macOS buduje addony C# w kontenerze; brew install colima docker \
                 && colima start --cpu 4 --memory 4)"
            );
            return false;
        }
    }

    let image_present = Command::new("docker")
        .args(["image", "inspect", "--format", "{{.Id}}", &image])
        .output()
        .is_ok_and(|o| o.status.success());
    if !image_present {
        let mut build = Command::new("docker");
        build.args(["build", "--platform", platform, "-t", &image]);
        for (key, value) in &build_args {
            build.arg("--build-arg").arg(format!("{key}={value}"));
        }
        build.arg(dockerfile.parent().unwrap());
        if !build.status().is_ok_and(|s| s.success()) {
            println!("cargo:warning=Addon '{addon_name}' - blad budowania obrazu {image}, pomijam");
            return false;
        }
    }

    let id = |flag: &str| {
        Command::new("id")
            .arg(flag)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let (Some(uid), Some(gid)) = (id("-u"), id("-g")) else {
        println!("cargo:warning=Addon '{addon_name}' - nie mozna ustalic uid/gid, pomijam");
        return false;
    };
    let (publish, artifacts) = dotnet_publish_begin(out);
    let (Ok(out), Ok(publish), Ok(artifacts)) = (
        out.canonicalize(),
        publish.canonicalize(),
        artifacts.canonicalize(),
    ) else {
        println!(
            "cargo:warning=Addon '{addon_name}' - {} niedostepny, pomijam",
            out.display()
        );
        return false;
    };
    // `--mount`, not `-v`: with Colima a `-v` whose source and target are the
    // same host path ending in `:ro` mounts under a mangled target name.
    let bind = |path: &Path, readonly: bool| {
        let path = path.display();
        let ro = if readonly { ",readonly" } else { "" };
        format!("type=bind,src={path},dst={path}{ro}")
    };
    let status = Command::new("docker")
        .args(["run", "--rm", "--platform", platform])
        .arg("--user")
        .arg(format!("{uid}:{gid}"))
        .arg("--mount")
        .arg(format!(
            "type=volume,src={DOTNET_ADDON_NUGET_VOLUME},dst=/nuget"
        ))
        .arg("--mount")
        .arg(bind(&repo_root, true))
        .arg("--mount")
        .arg(bind(&addon_dir, false))
        .arg("--mount")
        .arg(bind(&sdk_dir, false))
        .arg("--mount")
        .arg(bind(&out, false))
        .arg("-w")
        .arg(&addon_dir)
        .arg(&image)
        .arg("dotnet")
        .args(DOTNET_PUBLISH_ARGS)
        .arg("-o")
        .arg(&publish)
        .arg("--artifacts-path")
        .arg(&artifacts)
        .status();
    match status {
        Ok(s) if s.success() => dotnet_publish_finish(&out, &inputs, addon_name),
        Ok(s) => {
            println!(
                "cargo:warning=Addon '{addon_name}' - blad dotnet publish w kontenerze (kod: {s}), pomijam"
            );
            false
        }
        Err(e) => {
            println!(
                "cargo:warning=Addon '{addon_name}' - nie udalo sie uruchomic docker: {e}, pomijam"
            );
            false
        }
    }
}

/// Image tag and build args of the .NET addon image. Every value comes from
/// scripts/versions.env and the tag is a hash of the Dockerfile plus those
/// values, so the image is built once per set of pins.
fn dotnet_addon_image(
    dockerfile: &Path,
) -> Option<(String, Vec<(&'static str, String)>, &'static str)> {
    use sha2::{Digest, Sha256};
    let (platform, wasi_host, wasi_sha_key) = match std::env::consts::ARCH {
        "aarch64" => ("linux/arm64", "arm64-linux", "WASI_SDK_SHA256_LINUX_ARM64"),
        _ => (
            "linux/amd64",
            "x86_64-linux",
            "WASI_SDK_SHA256_LINUX_X86_64",
        ),
    };
    let build_args = vec![
        ("DOTNET_SDK_IMAGE", pinned_version("DOTNET_SDK_IMAGE")?),
        ("DOTNET_SDK_CHANNEL", pinned_version("DOTNET_SDK_CHANNEL")?),
        (
            "DOTNET_SDK_IMAGE_DIGEST",
            pinned_version("DOTNET_SDK_IMAGE_DIGEST")?,
        ),
        ("WASI_SDK_VERSION", pinned_version("WASI_SDK_VERSION")?),
        ("WASI_SDK_HOST", wasi_host.to_string()),
        ("WASI_SDK_SHA256", pinned_version(wasi_sha_key)?),
    ];
    let mut hasher = Sha256::new();
    hasher.update(std::fs::read(dockerfile).ok()?);
    hasher.update(platform.as_bytes());
    for (key, value) in &build_args {
        hasher.update([0u8]);
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_bytes());
    }
    let tag = hex::encode(hasher.finalize());
    Some((
        format!("tentaflow-dotnet-addons:{}", &tag[..16]),
        build_args,
        platform,
    ))
}

/// True for the `bin/` and `obj/` beside a `.csproj`: MSBuild's default
/// BaseOutputPath and BaseIntermediateOutputPath, the only directories its
/// default item globs leave out of a project.
fn is_dotnet_output(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("bin" | "obj")
    ) && path.parent().is_some_and(|dir| find_csproj(dir).is_some())
}

/// The directories and files of a .NET source tree, everything but the
/// projects' outputs. MSBuild compiles every `*.cs` below a project
/// (EnableDefaultCompileItems), whatever its name or directory, so none of
/// the exclusions meant for other technologies (`target-*`, `node_modules`,
/// dot-directories) apply here: a superset of the inputs costs at most an
/// extra publish, a missed one a stale module.
fn dotnet_tree(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in walkdir::WalkDir::new(root)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| !is_dotnet_output(e.path()))
        .flatten()
    {
        if entry.file_type().is_dir() {
            dirs.push(entry.into_path());
        } else {
            files.push(entry.into_path());
        }
    }
    (dirs, files)
}

/// Registers a .NET source tree with Cargo. Its directories are registered
/// too: a file ADDED anywhere is compiled, and only a directory entry carries
/// that change. Cargo scans a registered directory recursively, so a project
/// root also covers its `bin/` and `obj/`; build.rs never writes there (its
/// publishes use `--artifacts-path` outside the source trees), only a manual
/// `dotnet build` does, which then reruns this script once.
fn register_dotnet_tree(root: &Path) {
    let (dirs, files) = dotnet_tree(root);
    for path in dirs.iter().chain(&files) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Hash of everything a publish reads: the .NET source trees of `dirs`, the
/// shared props and pins of `files`, the toolchain identity, the publish
/// arguments and the wire revision the SDK is generated for.
fn dotnet_addon_inputs_hash(dirs: &[&Path], files: &[&Path], toolchain: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut paths: Vec<PathBuf> = files.iter().map(|p| p.to_path_buf()).collect();
    for dir in dirs {
        paths.extend(dotnet_tree(dir).1);
    }
    paths.sort();
    let mut hasher = Sha256::new();
    hasher.update(toolchain.as_bytes());
    for arg in DOTNET_PUBLISH_ARGS
        .iter()
        .chain(&["-o", "--artifacts-path"])
    {
        hasher.update([0u8]);
        hasher.update(arg.as_bytes());
    }
    hasher.update(tentaflow_sdk_spec::ADDON_WIRE_REV.to_le_bytes());
    for path in &paths {
        hasher.update([0u8]);
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update([0u8]);
        hasher.update(std::fs::read(path).unwrap_or_default());
    }
    hex::encode(hasher.finalize())
}

/// Writes the checked translation tables into the bundle, replacing what an
/// earlier build left there: a locale file removed from the source must not
/// survive in `OUT_DIR` and be embedded again.
fn bundle_i18n(bundle_addon_dir: &Path, files: &[(String, String)]) {
    let dest = bundle_addon_dir.join(i18n_tables::I18N_DIR);
    if files.is_empty() {
        let _ = std::fs::remove_dir_all(&dest);
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&dest) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !files.iter().any(|(kept, _)| *kept == name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    for (name, content) in files {
        write_if_changed(&dest.join(name), content);
    }
}

/// Kopiuje pliki (plasko) z katalogu zrodlowego do docelowego, jesli istnieje.
fn copy_dir_flat(src: &Path, dest: &Path) {
    if !src.exists() {
        return;
    }
    std::fs::create_dir_all(dest).unwrap();
    if let Ok(entries) = std::fs::read_dir(src) {
        for e in entries.flatten() {
            std::fs::copy(e.path(), dest.join(e.file_name())).ok();
        }
    }
}

// =============================================================================
// Odczyt nazwy crate z Cargo.toml addonu
// =============================================================================

fn read_crate_name(addon_dir: &Path) -> Option<String> {
    let cargo_toml = std::fs::read_to_string(addon_dir.join("Cargo.toml")).ok()?;

    // Prosty parser - szukamy name = "..." w sekcji [package] lub [lib]
    // Preferuj [lib] name jesli istnieje, bo to nazwa wynikowego .wasm
    let mut in_lib = false;
    let mut lib_name = None;
    let mut package_name = None;

    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_lib = trimmed == "[lib]";
        }
        if trimmed.starts_with("name") {
            if let Some(val) = extract_toml_string_value(trimmed) {
                if in_lib {
                    lib_name = Some(val);
                } else if package_name.is_none() {
                    package_name = Some(val);
                }
            }
        }
    }

    // Nazwa WASM to lib name (jesli [lib] jest cdylib) lub package name z '-' -> '_'
    let name = lib_name.or(package_name)?;
    Some(name.replace('-', "_"))
}

fn extract_toml_string_value(line: &str) -> Option<String> {
    let parts: Vec<&str> = line.splitn(2, '=').collect();
    if parts.len() != 2 {
        return None;
    }
    let val = parts[1].trim().trim_matches('"');
    Some(val.to_string())
}

// =============================================================================
// Generowanie bundled_addons.rs z include_bytes!/include_str!
// =============================================================================

fn generate_bundled_rs(out_dir: &Path, addons: &[BundledAddonInfo]) {
    let mut code = String::new();

    code.push_str(
        "// =============================================================================\n",
    );
    code.push_str("// Plik: bundled_addons.rs (auto-generated by build.rs)\n");
    code.push_str("// Opis: Osadzone addony WASM - skompilowane z binarka.\n");
    code.push_str("//       NIE EDYTUJ RECZNIE - generowane automatycznie.\n");
    code.push_str(
        "// =============================================================================\n\n",
    );

    code.push_str("/// Pojedynczy wbudowany addon\n");
    code.push_str("pub struct BundledAddon {\n");
    code.push_str("    /// Package directory, also the manifest's addon.id.\n");
    code.push_str("    pub id: &'static str,\n");
    code.push_str("    /// Catalog label from addon.name.\n");
    code.push_str("    pub name: &'static str,\n");
    code.push_str("    /// Skompilowany modul WASM\n");
    code.push_str("    pub wasm_bytes: &'static [u8],\n");
    code.push_str("    pub client_wasm_bytes: &'static [u8],\n");
    code.push_str("    pub client_fns_cbor: &'static [u8],\n");
    code.push_str("    pub server_fns_cbor: &'static [u8],\n");
    code.push_str("    /// Zawartosc manifest.toml\n");
    code.push_str("    pub manifest_toml: &'static str,\n");
    code.push_str("    /// Zawartosc SKILL.md (moze byc pusta)\n");
    code.push_str("    pub skill_md: &'static str,\n");
    code.push_str("    /// Zawartosc DESCRIPTION.md (moze byc pusta)\n");
    code.push_str("    pub description_md: &'static str,\n");
    code.push_str("    /// Zawartosc blocks.json (moze byc pusta)\n");
    code.push_str("    pub blocks_json: &'static str,\n");
    code.push_str("    /// Pliki migracji SQL addona\n");
    code.push_str("    pub migrations: &'static [(&'static str, &'static str)],\n");
    code.push_str("    /// Pliki flow JSON addona\n");
    code.push_str("    pub flows: &'static [(&'static str, &'static str)],\n");
    code.push_str("    /// Translation tables `(\"<locale>.json\", content)`, sorted by name\n");
    code.push_str("    pub i18n: &'static [(&'static str, &'static str)],\n");
    code.push_str("}\n\n");

    code.push_str("/// Lista wszystkich wbudowanych addonow\n");
    code.push_str("pub static BUNDLED_ADDONS: &[BundledAddon] = &[\n");

    for addon in addons {
        let wasm_path = addon.bundle_path.join("addon.wasm");
        let manifest_path = addon.bundle_path.join("manifest.toml");
        let skill_path = addon.bundle_path.join("SKILL.md");
        let desc_path = addon.bundle_path.join("DESCRIPTION.md");
        let blocks_path = addon.bundle_path.join("blocks.json");
        let migrations_path = addon.bundle_path.join("migrations");
        let flows_path = addon.bundle_path.join("flows");

        // Plik WASM i manifest musza istniec
        if !wasm_path.exists() || !manifest_path.exists() {
            continue;
        }

        let manifest = std::fs::read_to_string(&manifest_path).unwrap();
        use tentaflow_addon_wasm_check as check;
        use tentaflow_sdk_spec::protocol::ui::client_module as abi;
        let client = check::client_memory_mb(&manifest).unwrap();
        if let Some(limit) = client {
            let path = addon.bundle_path.join(abi::CLIENT_WASM_FILE);
            let wasm = check::stamp(&std::fs::read(&path).unwrap()).unwrap();
            let descriptor = check::descriptor(&wasm, abi::CLIENT_FNS_SECTION).unwrap();
            // Both the approved input and the bytes served to the browser must fit.
            let instrumented = check::instrument_fuel(&wasm, &descriptor, limit)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            // The browser size gate measures the served bytes outside the signed bundle.
            write_if_changed(
                &shared_wasm_target("target-addon-client-wasm")
                    .join(format!("{}.instrumented.wasm", addon.id)),
                instrumented,
            );
            write_if_changed(&path, wasm);
            write_if_changed(&addon.bundle_path.join(abi::CLIENT_FNS_FILE), descriptor);
        }
        code.push_str("    BundledAddon {\n");
        code.push_str(&format!("        id: {:?},\n", addon.id));
        code.push_str(&format!("        name: {:?},\n", addon.name));
        code.push_str(&format!(
            "        wasm_bytes: include_bytes!(\"{}\"),\n",
            escape_path(&wasm_path)
        ));
        code.push_str(&format!(
            "        manifest_toml: include_str!(\"{}\"),\n",
            escape_path(&manifest_path)
        ));

        for (field, file) in [
            ("client_wasm_bytes", abi::CLIENT_WASM_FILE),
            ("client_fns_cbor", abi::CLIENT_FNS_FILE),
            ("server_fns_cbor", abi::SERVER_FNS_FILE),
        ] {
            let path = addon.bundle_path.join(file);
            if file == abi::SERVER_FNS_FILE || client.is_some() {
                code.push_str(&format!(
                    "        {field}: include_bytes!(\"{}\"),\n",
                    escape_path(&path)
                ));
            } else {
                code.push_str(&format!("        {field}: &[],\n"));
            }
        }
        if skill_path.exists() {
            code.push_str(&format!(
                "        skill_md: include_str!(\"{}\"),\n",
                escape_path(&skill_path)
            ));
        } else {
            code.push_str("        skill_md: \"\",\n");
        }

        if desc_path.exists() {
            code.push_str(&format!(
                "        description_md: include_str!(\"{}\"),\n",
                escape_path(&desc_path)
            ));
        } else {
            code.push_str("        description_md: \"\",\n");
        }

        if blocks_path.exists() {
            code.push_str(&format!(
                "        blocks_json: include_str!(\"{}\"),\n",
                escape_path(&blocks_path)
            ));
        } else {
            code.push_str("        blocks_json: \"\",\n");
        }

        code.push_str("        migrations: &[\n");
        if migrations_path.exists() {
            let mut migrations = std::fs::read_dir(&migrations_path)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "sql"))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            migrations.sort_by_key(|entry| entry.file_name());
            for migration in migrations {
                let path = migration.path();
                let name = migration.file_name().to_string_lossy().to_string();
                code.push_str(&format!(
                    "            (\"{}\", include_str!(\"{}\")),\n",
                    name,
                    escape_path(&path)
                ));
            }
        }
        code.push_str("        ],\n");

        code.push_str("        flows: &[\n");
        if flows_path.exists() {
            let mut flows = std::fs::read_dir(&flows_path)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            flows.sort_by_key(|entry| entry.file_name());
            for flow in flows {
                let path = flow.path();
                let name = flow.file_name().to_string_lossy().to_string();
                code.push_str(&format!(
                    "            (\"{}\", include_str!(\"{}\")),\n",
                    name,
                    escape_path(&path)
                ));
            }
        }
        code.push_str("        ],\n");

        code.push_str("        i18n: &[\n");
        let i18n_path = addon.bundle_path.join(i18n_tables::I18N_DIR);
        if i18n_path.exists() {
            let mut tables = std::fs::read_dir(&i18n_path)
                .map(|entries| entries.flatten().collect::<Vec<_>>())
                .unwrap_or_default();
            tables.sort_by_key(|entry| entry.file_name());
            for table in tables {
                code.push_str(&format!(
                    "            (\"{}\", include_str!(\"{}\")),\n",
                    table.file_name().to_string_lossy(),
                    escape_path(&table.path())
                ));
            }
        }
        code.push_str("        ],\n");

        code.push_str("    },\n");
    }

    code.push_str("];\n");

    let bundled_path = out_dir.join("bundled_addons.rs");
    std::fs::write(&bundled_path, code).unwrap();
}

/// Escapuje sciezke dla uzycia w include_bytes!/include_str! (backslashe na /)
fn escape_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

// =============================================================================
// Generowanie wwwroot_embed.rs - pliki statyczne dashboardu
// =============================================================================

/// Skanuje www/ rekurencyjnie i generuje wwwroot_embed.rs z include_bytes!
/// dla kazdego pliku. Rejestruje rerun-if-changed na kazdym pliku zeby cargo
/// automatycznie rekompilowalo po zmianie jakiegokolwiek zasobu www.
fn generate_wwwroot_embed(out_dir: &Path) {
    use sha2::{Digest, Sha256};
    let wwwroot = Path::new("www");
    if !wwwroot.exists() {
        // Brak www - generuj pusta funkcje lookup
        let code =
            "fn wwwroot_lookup(_path: &str) -> Option<(&'static str, &'static [u8], &'static str)> { None }\n";
        std::fs::write(out_dir.join("wwwroot_embed.rs"), code).unwrap();
        return;
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect_wwwroot_files(wwwroot, wwwroot, &mut files);

    // Rejestruj rerun-if-changed na kazdym pliku - cargo ZAWSZE rekompiluje
    // gdy jakikolwiek plik www sie zmieni
    println!("cargo:rerun-if-changed=www");
    for (_, abs_path) in &files {
        println!("cargo:rerun-if-changed={}", abs_path.display());
    }

    let mut code = String::new();
    code.push_str("// Auto-generated by build.rs - NIE EDYTUJ RECZNIE\n\n");

    // Generuj stale z include_bytes! dla kazdego pliku
    for (i, (rel_path, abs_path)) in files.iter().enumerate() {
        code.push_str(&format!(
            "static WWWROOT_FILE_{}: &[u8] = include_bytes!(\"{}\");\n",
            i,
            escape_path(abs_path)
        ));
        let _ = rel_path; // uzywany nizej w lookup
    }

    code.push_str("\n");

    // Generuj funkcje lookup - trzeci element to ETag (per-plik SHA-256, 16 hex).
    // Serwer uzywa go do warunkowych GET (If-None-Match -> 304), wiec caching w
    // przegladarce dziala ZAWSZE, niezaleznie od service workera/certa.
    code.push_str(
        "fn wwwroot_lookup(path: &str) -> Option<(&'static str, &'static [u8], &'static str)> {\n",
    );
    code.push_str("    match path {\n");

    for (i, (rel_path, abs_path)) in files.iter().enumerate() {
        let mime = guess_mime(rel_path);
        let bytes = std::fs::read(abs_path).unwrap_or_default();
        let mut h = Sha256::new();
        h.update(&bytes);
        let etag: String = h
            .finalize()
            .iter()
            .take(8)
            .map(|b| format!("{:02x}", b))
            .collect();
        code.push_str(&format!(
            "        \"{}\" => Some((\"{}\", WWWROOT_FILE_{}, \"{}\")),\n",
            rel_path, mime, i, etag
        ));
    }

    code.push_str("        _ => None,\n");
    code.push_str("    }\n");
    code.push_str("}\n");

    std::fs::write(out_dir.join("wwwroot_embed.rs"), code).unwrap();
}

/// Zapisuje plik tylko gdy tresc sie zmienila - bez tego przepisywanie
/// identycznej tresci bije mtime i wpada w petle rebuildu (rerun-if-changed=www).
fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) {
    let content = content.as_ref();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(existing) = std::fs::read(path) {
        if existing == content {
            return;
        }
    }
    std::fs::write(path, content).unwrap();
}

fn generate_process_calendar_data(out_dir: &Path) {
    use sha2::{Digest, Sha256};

    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let timezone = root.join("src/processes/data/tzdb/2026e");
    let legal = root.join("src/processes/data/holidays/PL-statutory-2026-10-02");
    let read = |path: &Path| {
        println!("cargo:rerun-if-changed={}", path.display());
        let metadata = std::fs::symlink_metadata(path)
            .unwrap_or_else(|error| panic!("calendar data {}: {error}", path.display()));
        assert!(
            metadata.is_file(),
            "calendar data must be a regular file: {}",
            path.display()
        );
        std::fs::read(path).unwrap()
    };
    let hash = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
    let tz_manifest: serde_json::Value =
        serde_json::from_slice(&read(&timezone.join("manifest.json"))).unwrap();
    let zones_bytes = read(&timezone.join("zones.json"));
    assert_eq!(
        hash(&zones_bytes),
        tz_manifest["dataset_sha256"].as_str().unwrap(),
        "calendar timezone bytes changed without a reviewed manifest"
    );
    let dataset: serde_json::Value = serde_json::from_slice(&zones_bytes).unwrap();
    assert_eq!(dataset["tzdb_release"], tz_manifest["release_id"]);
    assert_eq!(
        dataset["valid_from_utc_ms"],
        tz_manifest["horizon_start_ms"]
    );
    assert_eq!(dataset["valid_until_utc_ms"], tz_manifest["horizon_end_ms"]);
    let start = dataset["valid_from_utc_ms"].as_i64().unwrap();
    let end = dataset["valid_until_utc_ms"].as_i64().unwrap();
    assert_eq!((start, end), (1_703_980_800_000, 2_240_697_600_000));
    let zones = dataset["zones"].as_object().unwrap();
    assert_eq!(
        zones.len(),
        597,
        "calendar dataset must contain all reviewed zone names"
    );
    assert_eq!(
        zones.len() as u64,
        tz_manifest["zone_count"].as_u64().unwrap()
    );
    let mut names = zones.keys().map(String::as_str).collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        hash(names.join("\n").as_bytes()),
        tz_manifest["names_sha256"].as_str().unwrap()
    );
    for (name, zone) in zones {
        assert!(!name.is_empty() && name.is_ascii() && !name.contains(".."));
        assert_eq!(zone.as_object().unwrap().len(), 2);
        let mut previous_offset = zone["initial_offset_seconds"].as_i64().unwrap();
        assert!(previous_offset > -86_400 && previous_offset < 86_400);
        let transitions = zone["transitions"].as_array().unwrap();
        assert!(transitions.len() <= 128);
        let mut previous_at = start;
        for transition in transitions {
            assert_eq!(transition.as_object().unwrap().len(), 2);
            let at = transition["at_utc_ms"].as_i64().unwrap();
            let offset = transition["offset_seconds"].as_i64().unwrap();
            assert!(
                previous_at < at && at < end,
                "unordered/out-of-horizon transition in {name}"
            );
            assert!(offset > -86_400 && offset < 86_400 && offset != previous_offset);
            previous_at = at;
            previous_offset = offset;
        }
    }
    read(&timezone.join("LICENSE"));
    let legal_manifest: serde_json::Value =
        serde_json::from_slice(&read(&legal.join("manifest.json"))).unwrap();
    let legal_bytes = read(&legal.join("rules.json"));
    assert_eq!(
        hash(&legal_bytes),
        legal_manifest["rules_sha256"].as_str().unwrap()
    );
    let rules: serde_json::Value = serde_json::from_slice(&legal_bytes).unwrap();
    assert_eq!(rules["release_id"], legal_manifest["release_id"]);
    assert!(rules["sources"].as_array().unwrap().len() <= 8);
    assert!(rules["rules"].as_array().unwrap().len() <= 64);
    let audit_bytes = read(&legal.join("audit-source-manifest.json"));
    assert_eq!(
        hash(&audit_bytes),
        legal_manifest["audit_manifest_sha256"].as_str().unwrap()
    );
    assert_eq!(
        rules["audit_manifest_sha256"],
        legal_manifest["audit_manifest_sha256"]
    );
    let audit: serde_json::Value = serde_json::from_slice(&audit_bytes).unwrap();
    for source in legal_manifest["files"].as_array().unwrap() {
        let relative = Path::new(source["path"].as_str().unwrap());
        assert!(relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let bytes = read(&legal.join(relative));
        let digest = hash(&bytes);
        assert_eq!(digest, source["sha256"].as_str().unwrap());
        assert!(audit["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["sha256"].as_str() == Some(digest.as_str())));
    }
    for source in rules["sources"].as_array().unwrap() {
        assert!(audit["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["url"] == source["url"]
                && entry["sha256"] == source["sha256"]
                && entry["retrieved_on"] == source["retrieved_on"]));
    }
    println!("cargo:rerun-if-changed=../scripts/generate-process-timezones.py");
    let mut generated =
        String::from("// Generated from verified immutable calendar release bytes.\n");
    for (name, path) in [
        ("TZDB_JSON", timezone.join("zones.json")),
        ("TZDB_MANIFEST_JSON", timezone.join("manifest.json")),
        ("LEGAL_RELEASE_JSON", legal.join("rules.json")),
        ("LEGAL_AUDIT_JSON", legal.join("audit-source-manifest.json")),
    ] {
        generated.push_str(&format!(
            "pub(super) const {name}: &[u8] = include_bytes!({:?});\n",
            path
        ));
    }
    write_if_changed(&out_dir.join("process_calendar_data.rs"), generated);
}

/// Skanuje www/ i liczy zbiorczy SHA-256 calego frontu (ASSET_BUILD_HASH).
/// Generuje trzy artefakty z tego samego hasha:
///   - www/js/generated/asset-manifest.js - lista wszystkich zasobow +
///     ASSET_BUILD_HASH (browser: precache w service workerze + porownanie
///     w handshake WS),
///   - www/js/generated/sw-version.js - importScripts w service workerze; zmiana
///     hasha zmienia bajty importu => browser wykrywa update SW i przecacheowuje,
///   - $OUT_DIR/asset_build_hash.rs - staly Rust wysylany w MetaSchemaVersionAck.
/// Dzieki temu KAZDA zmiana frontu (JS/CSS/wasm glue/panel addona) wywoluje
/// odswiezenie cache i wykrycie nieaktualnego frontu przy (re)connect WS.
fn generate_asset_manifest(out_dir: &Path) {
    use sha2::{Digest, Sha256};

    let wwwroot = Path::new("www");
    // Pliki generowane w tym kroku wykluczamy z hasha (self-reference) -
    // inaczej ich wlasna tresc zmienialaby hash w nieskonczonosc.
    const SELF: &[&str] = &[
        "js/generated/asset-manifest.js",
        "js/generated/sw-version.js",
    ];

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if wwwroot.exists() {
        collect_wwwroot_files(wwwroot, wwwroot, &mut files);
    }
    // Deterministyczna kolejnosc - hash niezalezny od kolejnosci read_dir.
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut agg = Sha256::new();
    let mut list: Vec<String> = Vec::new();
    for (rel, abs) in &files {
        if SELF.contains(&rel.as_str()) {
            continue;
        }
        let bytes = std::fs::read(abs).unwrap_or_default();
        let mut fh = Sha256::new();
        fh.update(&bytes);
        let digest = fh.finalize();
        agg.update(rel.as_bytes());
        agg.update([0u8]);
        agg.update(digest);
        list.push(format!("/{}", rel));
    }
    let full: String = agg
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();
    let hash = &full[..16];

    let mut js = String::new();
    js.push_str("// Auto-generated by build.rs - NIE EDYTUJ RECZNIE\n");
    js.push_str(&format!("export const ASSET_BUILD_HASH = \"{}\";\n", hash));
    js.push_str("export const ASSET_MANIFEST = [\n");
    for p in &list {
        js.push_str(&format!("  {:?},\n", p));
    }
    js.push_str("];\n");
    write_if_changed(&wwwroot.join("js/generated/asset-manifest.js"), &js);

    // Classic worker importScripts - service worker nie moze importowac ESM,
    // wiec hash i pelna lista sa tu jako globalne (self.__ASSET_*).
    let mut sw = String::new();
    sw.push_str("// Auto-generated by build.rs - NIE EDYTUJ RECZNIE\n");
    sw.push_str(&format!("self.__ASSET_BUILD_HASH = {:?};\n", hash));
    sw.push_str("self.__ASSET_MANIFEST = [\n");
    for p in &list {
        sw.push_str(&format!("  {:?},\n", p));
    }
    sw.push_str("];\n");
    write_if_changed(&wwwroot.join("js/generated/sw-version.js"), &sw);

    std::fs::write(
        out_dir.join("asset_build_hash.rs"),
        format!("pub const ASSET_BUILD_HASH: &str = {:?};\n", hash),
    )
    .unwrap();
}

/// Rekurencyjnie zbiera pliki z katalogu www.
fn collect_wwwroot_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // www/node_modules holds the JS test toolchain (happy-dom); it must never reach the
            // embedded UI, the precache manifest or the binary.
            if entry.file_name() == "node_modules" {
                continue;
            }
            collect_wwwroot_files(base, &path, out);
        } else if path.is_file() {
            // Fixtures are test data for the *.test.js / benchmark files; they must not ship in the embedded UI.
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("-fixture.js"))
            {
                continue;
            }
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let abs = std::fs::canonicalize(&path).unwrap_or(path.clone());
            out.push((rel, abs));
        }
    }
}

/// Okreslenie MIME type na podstawie rozszerzenia pliku
fn guess_mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "mp3" => "audio/mpeg",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "map" => "application/json",
        "webp" => "image/webp",
        "txt" => "text/plain",
        "xml" => "application/xml",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Czy to build bez ANI JEDNEGO lokalnego silnika inferencji (edycja slim).
/// Czytane z features samego rdzenia, wiec sygnal jest ten sam niezaleznie od
/// tego, kto sklada liste features (binarka, testy, inny crate).
fn is_slim_edition() -> bool {
    const LOCAL_ENGINE_FEATURES: &[&str] = &[
        "CARGO_FEATURE_INFERENCE_WHISPER",
        "CARGO_FEATURE_INFERENCE_LLAMACPP",
        "CARGO_FEATURE_INFERENCE_SHERPA",
        "CARGO_FEATURE_INFERENCE_SUPERTONIC",
        "CARGO_FEATURE_INFERENCE_VISION_GPU",
        "CARGO_FEATURE_INFERENCE_MLX",
    ];
    LOCAL_ENGINE_FEATURES
        .iter()
        .all(|f| std::env::var_os(f).is_none())
}

/// Wpis katalogu, ktory edycja slim ZACHOWUJE mimo braku lokalnego silnika
/// inferencji: aplikacja CLI agenta (`category = "agents"`,
/// `runtime = "managed-cli"`).
///
/// Taki wpis nie ma wag ani backendu GPU: install sciaga wylacznie binarke
/// dostawcy, a mostek (`tentaflow-coding-agent-bridge`) dostarcza sama aplikacja
/// obok `tentaflow` - wiec nie jest tym, co slim wycina.
/// Predykat jest waski celowo: kazda inna kategoria i kazdy inny runtime
/// podlegaja zwyklym reguom slim.
fn is_managed_cli_agent(manifest: &services_manifest_build::ServiceManifest) -> bool {
    use services_manifest_build::{Category, NativeRuntime};
    manifest.engine.category == Category::Agents
        && manifest
            .deploy
            .native
            .as_ref()
            .is_some_and(|native| native.runtime == NativeRuntime::ManagedCli)
}

// =============================================================================
// Pakowanie kontekstu Docker (tentaflow-containers + shared Rust crates)
// w tar.gz wbudowany w binarce. Pozwala na deploy bez zewnetrznych zrodel.
// =============================================================================

fn pack_container_contexts(out_dir: &Path) {
    let workspace_root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .parent()
        .expect("tentaflow-core musi nalezec do workspace")
        .to_path_buf();
    let script = workspace_root.join("scripts/export-workspace.py");
    for path in ["Cargo.toml", "Cargo.lock", "scripts/export-workspace.py"] {
        println!(
            "cargo:rerun-if-changed={}",
            workspace_root.join(path).display()
        );
    }
    for path in ["tentaflow-containers", "vendor"] {
        rerun_if_changed_recursive(&workspace_root.join(path));
    }
    println!("cargo:rerun-if-changed=src/services/manifest/vocabulary.rs");
    println!("cargo:rerun-if-env-changed=TENTAFLOW_PYTHON");
    let python = if cfg!(windows) {
        std::env::var("TENTAFLOW_PYTHON").unwrap_or_else(|_| "python".into())
    } else {
        let resolver = workspace_root.join("scripts/ensure-python.sh");
        println!("cargo:rerun-if-changed={}", resolver.display());
        println!("cargo:rerun-if-env-changed=PATH");
        let output = Command::new("bash")
            .arg(resolver)
            .output()
            .expect("Could not run the Python interpreter resolver");
        assert!(
            output.status.success(),
            "Python 3.11+ is required to export container sources: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("Python interpreter path must be UTF-8")
            .trim()
            .to_owned()
    };
    let bundle_path = out_dir.join("container_bundle.tar.gz");
    let output = Command::new(python)
        .arg(script)
        .arg("--root")
        .arg(&workspace_root)
        .arg("--output")
        .arg(out_dir.join("container-workspace"))
        .arg("--archive")
        .arg(&bundle_path)
        .output()
        .expect("Eksport kontenerow wymaga Python 3.11+; uruchom scripts/setup");
    if !output.status.success() {
        panic!(
            "Eksport workspace kontenerow nieudany: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let members: Vec<String> = serde_json::from_slice(&output.stdout)
        .expect("Eksporter workspace musi zwrocic liste katalogow crate'ow");
    for member in members {
        rerun_if_changed_recursive(&workspace_root.join(member));
    }
    let size = std::fs::metadata(&bundle_path)
        .expect("Brak wyeksportowanego bundla")
        .len();
    println!(
        "cargo:warning=container_bundle.tar.gz spakowany ({} KB)",
        size / 1024
    );
}

// =============================================================================
// Generator manifestu serwisow - skanuje tentaflow-containers/*/_services/*.toml,
// waliduje semantycznie 4 reguly ze SCHEMA.md i emituje:
//   - $OUT_DIR/services_generated.rs       (Rust const z embedded JSON)
//   - www/js/generated/services-manifest.js  (ESM module dla GUI)
//
// UWAGA: typy serde sa duplikatem z src/services/manifest/types.rs.
// To wymuszone - build.rs i lib to osobne crates i nie moga dzielic kodu
// bez wydzielania osobnego mini-crate.
// =============================================================================

mod services_manifest_build {
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ServiceManifest {
        pub engine: Engine,
        pub deploy: DeploySection,
        #[serde(default, rename = "model_preset")]
        pub model_presets: Vec<ModelPreset>,
        /// Typed parameter schema dla wizard formularza i auto-tunera.
        /// Mirror runtime types z `services/manifest/types.rs::EngineParameter`.
        #[serde(default, rename = "parameter")]
        pub parameters: Vec<EngineParameter>,
        /// Sha256 of the docker build context tree; empty string when the
        /// manifest has no [deploy.docker] or uses compose_path only.
        #[serde(default)]
        pub docker_source_hash: String,
        /// Sha256 of the native build tree (binary/python-bundle); empty for
        /// embedded/external runtimes.
        #[serde(default)]
        pub native_source_hash: String,
        /// Mirror of runtime `ServiceManifest.required_assets` - runtime model
        /// files the bundle excludes (`*.onnx` & friends). Must be carried
        /// through, otherwise deploy never learns what to fetch.
        #[serde(default, rename = "required_asset")]
        pub required_assets: Vec<RequiredAsset>,
    }

    /// Mirror runtime `RequiredAsset`.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct RequiredAsset {
        pub path: String,
        pub mount_path: String,
        pub url: String,
        pub sha256: String,
        #[serde(default)]
        pub repo_path: Option<String>,
        #[serde(default)]
        pub env_var: Option<String>,
    }

    /// Mirror runtime `EngineParameter`. Build-time type - synchronizowany
    /// ręcznie z `services/manifest/types.rs`.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct EngineParameter {
        pub key: String,
        pub label_pl: String,
        pub label_en: String,
        pub kind: ParameterKind,
        #[serde(default)]
        pub range: Option<NumRange>,
        #[serde(default)]
        pub options: Option<Vec<String>>,
        pub default: serde_json::Value,
        pub bindings: Vec<ParameterBinding>,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum ParameterKind {
        Float,
        Int,
        Bool,
        Enum,
        String,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
    pub struct NumRange {
        pub min: f64,
        pub max: f64,
        #[serde(default)]
        pub step: Option<f64>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ParameterBinding {
        pub when: DeployTarget,
        #[serde(flatten)]
        pub target: BindingTarget,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum DeployTarget {
        Docker,
        NativeEmbedded,
        NativePythonBundle,
        NativeBinary,
        External,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum BindingTarget {
        Env {
            name: String,
        },
        LlamacppField {
            field: String,
        },
        WhisperField {
            field: String,
            #[serde(default)]
            request_override: bool,
        },
        MlxField {
            field: String,
            #[serde(default)]
            request_override: bool,
        },
        OllamaOptions {
            key: String,
        },
        PythonRequestBody {
            field: String,
        },
    }

    /// Mirror of runtime `AcceptedRequestFields`.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct AcceptedRequestFields {
        #[serde(default)]
        pub chat: Option<Vec<String>>,
        #[serde(default)]
        pub embeddings: Option<Vec<String>>,
        #[serde(default)]
        pub speech: Option<Vec<String>>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Engine {
        pub id: String,
        pub category: Category,
        pub name: String,
        pub description_pl: String,
        pub description_en: String,
        pub homepage: String,
        pub license: String,
        #[serde(default)]
        pub icon: Option<String>,
        #[serde(default)]
        pub resource_kind: Option<ResourceKind>,
        /// Mirror runtime Engine.provider.
        #[serde(default)]
        pub provider: Option<String>,
        #[serde(default)]
        pub requires_model: Option<bool>,
        #[serde(default)]
        pub gpu_supported: Option<bool>,
        /// Mirror of runtime `Engine.reverse_requests` - sidecars allowed to
        /// open streams back to Core (meeting bot).
        #[serde(default)]
        pub reverse_requests: bool,
        /// Tri-state DGX Spark gate. Mirror of runtime `Engine.dgx_spark`.
        #[serde(default)]
        pub dgx_spark: Option<bool>,
        /// Mirror of runtime `Engine.cluster_capable` - carried through so the
        /// GUI deploy wizard can offer the engine for cluster targets.
        #[serde(default)]
        pub cluster_capable: Option<bool>,
        /// Mirror of runtime `Engine.cluster_launch` ("ray" default / "vllm-mp").
        #[serde(default)]
        pub cluster_launch: Option<String>,
        /// Mirror of runtime `Engine.preset_only` - katalog chowa karte takiego
        /// silnika i pokazuje wylacznie jego kafelki modeli.
        #[serde(default)]
        pub preset_only: Option<bool>,
        /// Mirror of runtime `Engine.local_bearer`.
        #[serde(default)]
        pub local_bearer: bool,
        /// Mirror of runtime `Engine.model_from_disk`; the wizard reads it.
        #[serde(default)]
        pub model_from_disk: Option<String>,
        /// Mirror of runtime `Engine.accepted_request_fields`.
        #[serde(default)]
        pub accepted_request_fields: Option<AcceptedRequestFields>,
        /// Mirror of runtime `Engine.transcription_wav`.
        #[serde(default)]
        pub transcription_wav: bool,
        pub default_port: u16,
        pub api: ApiKind,
        pub version: String,
        /// Three independent capability axes (D.12). Each is `None` when
        /// the manifest defers to category defaults; an explicit empty
        /// list is invalid and rejected by validation.
        #[serde(default)]
        pub service_surfaces: Option<Vec<String>>,
        #[serde(default)]
        pub input_modalities: Option<Vec<String>>,
        #[serde(default)]
        pub output_modalities: Option<Vec<String>>,
        /// Mirror of the runtime `reasoning_levels`: without it the levels a
        /// manifest declares never reach the catalog, and the agent editor
        /// hides the reasoning field for every local model.
        #[serde(default)]
        pub reasoning_levels: Option<Vec<String>>,
        /// Mirror runtime `Engine.backend` - `"vllm"` for every vLLM-served
        /// engine. Must be carried through to the generated manifest so the GUI
        /// (deploy wizard + service editor) can gate the VRAM calculator on it.
        #[serde(default)]
        pub backend: Option<String>,
        /// Mirror of runtime `Engine.lifecycle`. Without it the field would be
        /// dropped when the TOML is re-serialised into the embedded JSON, and
        /// an `on-demand` engine would be deployed as a long-lived service.
        #[serde(default)]
        pub lifecycle: Option<EngineLifecycle>,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "kebab-case")]
    pub enum EngineLifecycle {
        Service,
        OnDemand,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
    #[serde(rename_all = "kebab-case")]
    pub enum Category {
        Llm,
        Stt,
        Tts,
        Embeddings,
        Reranker,
        Vision,
        ImageGen,
        VideoGen,
        MusicGen,
        Model3dGen,
        Agents,
        Tools,
        Training,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "kebab-case")]
    pub enum ApiKind {
        OpenaiCompatible,
        OllamaNative,
        SherpaTts,
        SherpaStt,
        Comfyui,
        Anthropic,
        AzureOpenai,
        Elevenlabs,
        Soniox,
        Custom,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
    #[serde(rename_all = "kebab-case")]
    pub enum ResourceKind {
        Ai,
        Infra,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DeploySection {
        #[serde(default)]
        pub docker: Option<DockerDeploy>,
        #[serde(default)]
        pub native: Option<NativeDeploy>,
        #[serde(default)]
        pub external: Option<ExternalDeploy>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DockerDeploy {
        #[serde(default)]
        pub context_path: Option<String>,
        #[serde(default)]
        pub compose_path: Option<String>,
        pub platforms: Vec<TargetOs>,
        #[serde(default)]
        pub download_image: Option<String>,
        #[serde(default)]
        pub download_size_mb: Option<u64>,
        /// Required as of Phase 6: declares whether TentaFlow wraps the
        /// container's HTTP API in a QUIC sidecar (`sidecar-quic`) or speaks
        /// HTTP directly to the host-mapped port (`direct-http`). Validated
        /// with a dedicated rule below so the error message is actionable when
        /// the field is missing.
        #[serde(default)]
        pub transport: Option<DockerTransport>,
        /// Build-args wspolne dla kazdej arch GPU + macierz per arch-tag -
        /// mirror runtime `DockerDeploy`. Musza tu byc, inaczej build.rs gubi
        /// te pola przy parsowaniu TOML → JSON (serde ignoruje nieznane).
        #[serde(default)]
        pub default_build_args: BTreeMap<String, String>,
        #[serde(default)]
        pub arch_variants: BTreeMap<String, DockerArchVariant>,
        /// Mirror of runtime `DockerDeploy.gpus`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub gpus: Option<String>,
        /// Mirror of runtime `DockerDeploy.gguf_model_mount`.
        #[serde(default)]
        pub gguf_model_mount: bool,
        /// Mirror of runtime `DockerDeploy.ggml_model_mount`.
        #[serde(default)]
        pub ggml_model_mount: bool,
        /// Mirror of runtime `DockerDeploy.devices`.
        #[serde(default)]
        pub devices: Vec<String>,
        /// Mirror of runtime `DockerDeploy.volumes`.
        #[serde(default)]
        pub volumes: Vec<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct DockerArchVariant {
        #[serde(default)]
        pub build_args: BTreeMap<String, String>,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "kebab-case")]
    pub enum DockerTransport {
        SidecarQuic,
        DirectHttp,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct NativeDeploy {
        pub platforms: Vec<TargetOs>,
        pub runtime: NativeRuntime,
        #[serde(default)]
        pub feature_flag: Option<String>,
        #[serde(default)]
        pub binary_path: Option<String>,
        #[serde(default)]
        pub bundle_path: Option<String>,
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "kebab-case")]
    pub enum NativeRuntime {
        Embedded,
        Binary,
        PythonBundle,
        ManagedCli,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ExternalDeploy {
        pub platforms: Vec<TargetOs>,
        #[serde(default)]
        pub detection_binary: String,
        pub detection_endpoint: String,
        #[serde(default = "default_health_path")]
        pub detection_health_path: String,
        #[serde(default)]
        pub requires_api_key: bool,
    }
    fn default_health_path() -> String {
        "/".to_string()
    }

    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
    #[serde(rename_all = "lowercase")]
    pub enum TargetOs {
        Linux,
        Macos,
        Windows,
        Ios,
        Android,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ModelPreset {
        pub id: String,
        pub display_name: String,
        pub repo: String,
        #[serde(default)]
        pub quantization: Option<String>,
        #[serde(default)]
        pub recommended: bool,
        /// Renders this preset as its own deployable catalog tile (featured
        /// model) while reusing the parent engine's deploy path.
        #[serde(default)]
        pub featured: bool,
        /// Mirror of runtime `ModelPreset.requires_gpu`.
        #[serde(default)]
        pub requires_gpu: Option<String>,
        /// Mirror of runtime `ModelPreset.voice`.
        #[serde(default)]
        pub voice: Option<String>,
        /// Per-preset overrides for the three capability axes. Same
        /// semantics as on `Engine` - `None` falls through to engine
        /// then category defaults; explicit empty list is rejected.
        #[serde(default)]
        pub service_surfaces: Option<Vec<String>>,
        #[serde(default)]
        pub input_modalities: Option<Vec<String>>,
        #[serde(default)]
        pub output_modalities: Option<Vec<String>>,
        /// Mirror of the runtime `reasoning_levels`: without it the levels a
        /// manifest declares never reach the catalog, and the agent editor
        /// hides the reasoning field for every local model.
        #[serde(default)]
        pub reasoning_levels: Option<Vec<String>>,
        /// vLLM speculative decoding pairing (mirror of runtime
        /// `ModelPreset` fields). `speculator_method` flows through to
        /// `--speculative-config '{"method": ...}'` unchanged.
        #[serde(default)]
        pub speculator_repo: Option<String>,
        #[serde(default)]
        pub speculator_method: Option<String>,
        #[serde(default)]
        pub speculator_num_tokens: Option<u32>,
        /// Mirror `ModelPreset::sampling` - bez tego pola serde po cichu gubi
        /// blok `[model_preset.sampling]`, a runtime czyta manifesty wlasnie
        /// z JSON-a generowanego tutaj.
        #[serde(default)]
        pub sampling: Option<SamplingDefaults>,
        /// Plik checkpointu image-gen (ComfyUI) pobierany z `repo` przy deployu.
        /// Mirror `ModelPreset::checkpoint_file` z `services/manifest/types.rs`.
        #[serde(default)]
        pub checkpoint_file: Option<String>,
        /// Warianty kwantyzacji tego samego modelu - kazdy to inne repo HF pod
        /// wybrana kwantyzacje. `repo`/`quantization` na preset = wariant „standard".
        /// Wizard pokazuje je jako wybor przy kalkulatorze i podmienia repo.
        #[serde(default, rename = "quant_variant")]
        pub quant_variants: Vec<QuantVariant>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct QuantVariant {
        pub quantization: String,
        pub repo: String,
        #[serde(default)]
        pub display_name: Option<String>,
    }

    /// Mirror `manifest::types::SamplingDefaults`.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SamplingDefaults {
        #[serde(default)]
        pub temperature: Option<f64>,
        #[serde(default)]
        pub top_p: Option<f64>,
        #[serde(default)]
        pub top_k: Option<i64>,
        #[serde(default)]
        pub min_p: Option<f64>,
    }

    // Single source of truth for the three wire-string allow-lists is
    // `src/services/manifest/vocabulary.rs`; we `include!` it so build-time
    // validation cannot drift from runtime validation. The included file
    // declares `pub const VALID_*` items at module scope.
    include!("src/services/manifest/vocabulary.rs");

    /// Whitelist regex `^[a-z0-9][a-z0-9_-]{0,63}$` dla engine.id.
    /// MUSI byc identyczna z `validate_engine_id` w runtime.
    fn is_valid_engine_id(id: &str) -> bool {
        let bytes = id.as_bytes();
        if bytes.is_empty() || bytes.len() > 64 {
            return false;
        }
        let first = bytes[0];
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return false;
        }
        bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    }

    /// Walidacja semantyczna identyczna z runtime - 4 reguly ze SCHEMA.md.
    pub fn validate(
        manifest: &ServiceManifest,
        containers_root: &std::path::Path,
    ) -> Result<(), Vec<String>> {
        let mut errors: Vec<String> = Vec::new();
        let eid = &manifest.engine.id;

        // Reguła 1: engine.id whitelist regex.
        if !is_valid_engine_id(eid) {
            errors.push(format!(
                "engine id = '{}' nie spelnia wymaganego formatu \
                 '^[a-z0-9][a-z0-9_-]{{0,63}}$' (1-64 znakow, kebab/snake_case)",
                eid
            ));
        }

        // Reguła 2: minimum jedna sekcja deploy.
        let d = &manifest.deploy;
        if d.docker.is_none() && d.native.is_none() && d.external.is_none() {
            errors.push(format!(
                "engine '{}': brak sekcji deploymentu - wymagana przynajmniej jedna z \
                 [deploy.docker], [deploy.native], [deploy.external]",
                eid
            ));
        }

        // Reguła 3: deploy.native.runtime spojny z polami.
        if let Some(n) = &d.native {
            match n.runtime {
                NativeRuntime::Embedded => {
                    // `feature_flag` jest opcjonalny - silniki ktorych
                    // backend (np. tract-onnx dla vision) jest zawsze
                    // wkompilowany na wszystkich platformach nie maja
                    // odpowiadajacej Cargo feature.
                    if n.binary_path.is_some() || n.bundle_path.is_some() {
                        errors.push(format!(
                            "engine '{}': deploy.native.runtime = embedded \
                             nie moze miec binary_path/bundle_path",
                            eid
                        ));
                    }
                }
                NativeRuntime::Binary => {
                    if n.binary_path.is_none()
                        || n.feature_flag.is_some()
                        || n.bundle_path.is_some()
                    {
                        errors.push(format!(
                            "engine '{}': deploy.native.runtime = binary wymaga pola \
                             binary_path (i nie moze miec feature_flag/bundle_path)",
                            eid
                        ));
                    }
                }
                NativeRuntime::PythonBundle => {
                    if n.bundle_path.is_none()
                        || n.feature_flag.is_some()
                        || n.binary_path.is_some()
                    {
                        errors.push(format!(
                            "engine '{}': deploy.native.runtime = python-bundle wymaga \
                             pola bundle_path (i nie moze miec feature_flag/binary_path)",
                            eid
                        ));
                    }
                }
                NativeRuntime::ManagedCli => {
                    if n.binary_path.is_none()
                        || n.feature_flag.is_some()
                        || n.bundle_path.is_some()
                    {
                        errors.push(format!(
                            "engine '{}': deploy.native.runtime = managed-cli wymaga pola \
                             binary_path (i nie moze miec feature_flag/bundle_path)",
                            eid
                        ));
                    }
                }
            }
        }

        if let Some(docker) = &d.docker {
            let has_context = docker
                .context_path
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            let has_compose = docker
                .compose_path
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            if has_context == has_compose {
                errors.push(format!(
                    "engine '{}': deploy.docker must define exactly one of context_path or compose_path",
                    eid
                ));
            }

            // Reguła 5 (Faza 6): kazda sekcja [deploy.docker] musi miec pole
            // `transport` ustawione na "sidecar-quic" lub "direct-http". Pole
            // jest typowane przez serde; Option=None tutaj oznacza ze plik TOML
            // pomijal klucz.
            if docker.transport.is_none() {
                errors.push(format!(
                    "engine '{}': [deploy.docker] is missing required `transport` field - \
                     set it to \"sidecar-quic\" (TentaFlow QUIC sidecar in front of the \
                     engine HTTP API) or \"direct-http\" (TentaFlow speaks HTTP directly \
                     to the host-mapped port).",
                    eid
                ));
            }
        }

        // Reguła 4: sciezki na dysku.
        if let Some(docker) = &d.docker {
            if let Some(path) = &docker.context_path {
                check_path(
                    containers_root,
                    path,
                    "deploy.docker.context_path",
                    eid,
                    &mut errors,
                );
            }
            if let Some(path) = &docker.compose_path {
                check_file(
                    containers_root,
                    path,
                    "deploy.docker.compose_path",
                    eid,
                    &mut errors,
                );
            }
        }
        if let Some(n) = &d.native {
            if let Some(p) = &n.binary_path {
                check_path(
                    containers_root,
                    p,
                    "deploy.native.binary_path",
                    eid,
                    &mut errors,
                );
            }
            if let Some(p) = &n.bundle_path {
                check_path(
                    containers_root,
                    p,
                    "deploy.native.bundle_path",
                    eid,
                    &mut errors,
                );
            }
        }

        // Capability axes (service_surfaces / input_modalities / output_modalities).
        // Each is Option<Vec<String>>; empty list is invalid, unknown values are
        // rejected. Mirrors `validate_engine` in src/services/manifest/validate.rs.
        validate_enum_list(
            "engine.service_surfaces",
            eid,
            manifest.engine.service_surfaces.as_deref(),
            VALID_SERVICE_SURFACES,
            &mut errors,
        );
        validate_enum_list(
            "engine.input_modalities",
            eid,
            manifest.engine.input_modalities.as_deref(),
            VALID_INPUT_MODALITIES,
            &mut errors,
        );
        validate_enum_list(
            "engine.output_modalities",
            eid,
            manifest.engine.output_modalities.as_deref(),
            VALID_OUTPUT_MODALITIES,
            &mut errors,
        );
        for preset in &manifest.model_presets {
            validate_enum_list(
                "model_preset.requires_gpu",
                eid,
                preset.requires_gpu.as_ref().map(std::slice::from_ref),
                VALID_GPU_CLASSES,
                &mut errors,
            );
            validate_enum_list(
                "model_preset.service_surfaces",
                eid,
                preset.service_surfaces.as_deref(),
                VALID_SERVICE_SURFACES,
                &mut errors,
            );
            validate_enum_list(
                "model_preset.input_modalities",
                eid,
                preset.input_modalities.as_deref(),
                VALID_INPUT_MODALITIES,
                &mut errors,
            );
            validate_enum_list(
                "model_preset.output_modalities",
                eid,
                preset.output_modalities.as_deref(),
                VALID_OUTPUT_MODALITIES,
                &mut errors,
            );
        }

        validate_parameters(manifest, &mut errors);
        validate_required_assets(manifest, &mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Walidacja sekcji [[required_asset]]: `path` to sama nazwa pliku w
    /// centralnym katalogu (bez separatorow), `mount_path` sciezka absolutna
    /// w kontenerze, `repo_path` (opcjonalny) sciezka wzgledna w repo bez
    /// `..`, URL http(s), sha256 jako 64 znaki lowercase hex. Bledna
    /// deklaracja zatrzymuje build - w deployu objawilaby sie dopiero jako
    /// silnik startujacy bez modelu.
    fn validate_required_assets(manifest: &ServiceManifest, errors: &mut Vec<String>) {
        let eid = &manifest.engine.id;
        let mut seen: std::collections::HashSet<&str> = Default::default();
        for asset in &manifest.required_assets {
            if !seen.insert(asset.path.as_str()) {
                errors.push(format!(
                    "engine '{}': required_asset.path '{}' zduplikowany",
                    eid, asset.path
                ));
            }
            let name_ok = !asset.path.is_empty()
                && !asset.path.contains('/')
                && !asset.path.contains('\\')
                && asset.path != "."
                && asset.path != "..";
            if !name_ok {
                errors.push(format!(
                    "engine '{}': required_asset.path '{}' musi byc sama nazwa pliku (bez separatorow sciezki)",
                    eid, asset.path
                ));
            }
            if !asset.mount_path.starts_with('/') {
                errors.push(format!(
                    "engine '{}': required_asset.mount_path '{}' musi byc sciezka absolutna",
                    eid, asset.mount_path
                ));
            }
            if let Some(repo) = &asset.repo_path {
                let p = std::path::Path::new(repo);
                let ok = p.is_relative()
                    && p.components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)));
                if !ok {
                    errors.push(format!(
                        "engine '{}': required_asset.repo_path '{}' musi byc wzgledna sciezka w repo",
                        eid, repo
                    ));
                }
            }
            if let Some(env) = &asset.env_var {
                let ok = !env.is_empty()
                    && env
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    && env.as_bytes()[0].is_ascii_uppercase();
                if !ok {
                    errors.push(format!(
                        "engine '{}': required_asset.env_var '{}' musi pasowac do '^[A-Z][A-Z0-9_]*$'",
                        eid, env
                    ));
                }
            }
            if !(asset.url.starts_with("https://") || asset.url.starts_with("http://")) {
                errors.push(format!(
                    "engine '{}': required_asset.url '{}' musi byc adresem http(s)",
                    eid, asset.url
                ));
            }
            if asset.sha256.len() != 64
                || !asset
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                errors.push(format!(
                    "engine '{}': required_asset.sha256 '{}' musi byc 64-znakowym lowercase hex",
                    eid, asset.sha256
                ));
            }
        }
    }

    /// Walidacja semantyczna sekcji [[parameter]]:
    ///   - klucze unikalne w obrebie engine,
    ///   - kind/range/options spojne (range dla float|int, options dla enum),
    ///   - default zgodny z kind i (gdy enum) z options,
    ///   - bindings niepusta,
    ///   - binding.when wskazuje na deploy section ktory manifest realnie ma,
    ///   - binding.target.Env.name pasuje do regex `^[A-Z][A-Z0-9_]*$`,
    ///   - binding.target.*Field/Options.field/key niepuste.
    fn validate_parameters(manifest: &ServiceManifest, errors: &mut Vec<String>) {
        let eid = &manifest.engine.id;
        let mut seen_keys: std::collections::HashSet<&str> = Default::default();
        for p in &manifest.parameters {
            // Klucz unikalny.
            if !seen_keys.insert(p.key.as_str()) {
                errors.push(format!(
                    "engine '{}': parameter.key '{}' zduplikowany",
                    eid, p.key
                ));
                continue;
            }
            // kind ↔ range/options spojnosc.
            match p.kind {
                ParameterKind::Float | ParameterKind::Int => {
                    if p.range.is_none() {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind={:?} wymaga range",
                            eid, p.key, p.kind
                        ));
                    }
                    if p.options.is_some() {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind={:?} nie powinien miec options",
                            eid, p.key, p.kind
                        ));
                    }
                }
                ParameterKind::Enum => {
                    let Some(opts) = &p.options else {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind=enum wymaga options",
                            eid, p.key
                        ));
                        continue;
                    };
                    if opts.is_empty() {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind=enum wymaga niepustej listy options",
                            eid, p.key
                        ));
                    }
                }
                ParameterKind::Bool | ParameterKind::String => {
                    if p.range.is_some() {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind={:?} nie powinien miec range",
                            eid, p.key, p.kind
                        ));
                    }
                    if p.options.is_some() && p.kind == ParameterKind::Bool {
                        errors.push(format!(
                            "engine '{}': parameter '{}' kind=bool nie powinien miec options",
                            eid, p.key
                        ));
                    }
                }
            }
            // Default zgodny z kind.
            let default_ok = match p.kind {
                ParameterKind::Float => p.default.is_f64() || p.default.is_i64(),
                ParameterKind::Int => p.default.is_i64() || p.default.is_u64(),
                ParameterKind::Bool => p.default.is_boolean(),
                ParameterKind::Enum => {
                    p.default.is_string()
                        && p.options.as_ref().is_some_and(|opts| {
                            opts.iter().any(|o| Some(o.as_str()) == p.default.as_str())
                        })
                }
                ParameterKind::String => p.default.is_string(),
            };
            if !default_ok {
                errors.push(format!(
                    "engine '{}': parameter '{}' default '{}' niezgodny z kind={:?}",
                    eid, p.key, p.default, p.kind
                ));
            }
            // Default w zakresie (gdy range).
            if let Some(range) = p.range {
                let value = p
                    .default
                    .as_f64()
                    .or_else(|| p.default.as_i64().map(|v| v as f64));
                if let Some(v) = value {
                    if v < range.min || v > range.max {
                        errors.push(format!(
                            "engine '{}': parameter '{}' default {} poza zakresem [{}, {}]",
                            eid, p.key, v, range.min, range.max
                        ));
                    }
                }
            }
            // Bindings niepusta.
            if p.bindings.is_empty() {
                errors.push(format!(
                    "engine '{}': parameter '{}' wymaga przynajmniej jednego binding",
                    eid, p.key
                ));
                continue;
            }
            // Walidacja per binding.
            for (i, b) in p.bindings.iter().enumerate() {
                // when musi pasowac do deklarowanej deploy section.
                let target_present = match b.when {
                    DeployTarget::Docker => manifest.deploy.docker.is_some(),
                    DeployTarget::NativeEmbedded => manifest
                        .deploy
                        .native
                        .as_ref()
                        .is_some_and(|n| n.runtime == NativeRuntime::Embedded),
                    DeployTarget::NativePythonBundle => manifest
                        .deploy
                        .native
                        .as_ref()
                        .is_some_and(|n| n.runtime == NativeRuntime::PythonBundle),
                    DeployTarget::NativeBinary => manifest
                        .deploy
                        .native
                        .as_ref()
                        .is_some_and(|n| n.runtime == NativeRuntime::Binary),
                    DeployTarget::External => manifest.deploy.external.is_some(),
                };
                if !target_present {
                    errors.push(format!(
                        "engine '{}': parameter '{}' binding[{}] when={:?} \
                         wskazuje na deploy method ktorej manifest nie deklaruje",
                        eid, p.key, i, b.when
                    ));
                }
                // Walidacja pol target.
                match &b.target {
                    BindingTarget::Env { name } => {
                        if !is_valid_env_name(name) {
                            errors.push(format!(
                                "engine '{}': parameter '{}' binding[{}] env.name '{}' \
                                 niezgodny z regex '^[A-Z][A-Z0-9_]*$'",
                                eid, p.key, i, name
                            ));
                        }
                    }
                    BindingTarget::LlamacppField { field }
                    | BindingTarget::WhisperField { field, .. }
                    | BindingTarget::MlxField { field, .. }
                    | BindingTarget::PythonRequestBody { field } => {
                        if field.trim().is_empty() {
                            errors.push(format!(
                                "engine '{}': parameter '{}' binding[{}] field jest pusty",
                                eid, p.key, i
                            ));
                        }
                    }
                    BindingTarget::OllamaOptions { key } => {
                        if key.trim().is_empty() {
                            errors.push(format!(
                                "engine '{}': parameter '{}' binding[{}] ollama_options.key jest pusty",
                                eid, p.key, i
                            ));
                        }
                    }
                }
            }
        }
    }

    fn is_valid_env_name(name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let mut chars = name.chars();
        let first = chars.next().unwrap();
        if !first.is_ascii_uppercase() {
            return false;
        }
        chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    }

    fn validate_enum_list(
        field: &str,
        engine_id: &str,
        value: Option<&[String]>,
        allowed: &[&str],
        errors: &mut Vec<String>,
    ) {
        let Some(list) = value else {
            return;
        };
        if list.is_empty() {
            errors.push(format!(
                "engine '{}': {} jest pusta lista - uzyj braku pola, \
                 zeby fallback do category default",
                engine_id, field
            ));
            return;
        }
        for v in list {
            if !allowed.iter().any(|a| *a == v.as_str()) {
                errors.push(format!(
                    "engine '{}': {} zawiera nieznana wartosc '{}' \
                     (dozwolone: {:?})",
                    engine_id, field, v, allowed
                ));
            }
        }
    }

    fn check_path(
        root: &std::path::Path,
        rel: &str,
        field: &str,
        engine_id: &str,
        errors: &mut Vec<String>,
    ) {
        let full = root.join(rel);
        if !full.is_dir() {
            errors.push(format!(
                "engine '{}': sciezka {} = '{}' nie istnieje na dysku ({})",
                engine_id,
                field,
                rel,
                full.display()
            ));
        }
    }

    fn check_file(
        root: &std::path::Path,
        rel: &str,
        field: &'static str,
        engine_id: &str,
        errors: &mut Vec<String>,
    ) {
        let full = root.join(rel);
        if !full.is_file() {
            errors.push(format!(
                "engine '{}': sciezka {} = '{}' nie istnieje na dysku",
                engine_id, field, rel
            ));
        }
    }
}

/// Files/extensions excluded from the deterministic source-tree hash. These
/// are either local build artifacts, editor cruft, or virtualenv state that
/// must not affect whether a container source is considered "updated".
const HASH_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
];

const HASH_SKIP_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "Cargo.lock"];

/// Returns true when the path component should be skipped while walking the
/// source tree for hashing.
fn hash_should_skip(name: &str) -> bool {
    if name.starts_with("target-") || name.starts_with("target_") || name.starts_with(".build-") {
        return true;
    }
    if HASH_SKIP_DIRS.iter().any(|d| *d == name) {
        return true;
    }
    if HASH_SKIP_FILES.iter().any(|f| *f == name) {
        return true;
    }
    if name.ends_with(".pyc") || name.ends_with(".pyo") {
        return true;
    }
    false
}

/// Sledzi pliki zrodlowe, pomijajac regenerowalne targety i srodowiska runtime.
/// Cargo obserwuje wskazany katalog rekurencyjnie, dlatego rejestrujemy same pliki.
/// The .NET projects in a tree are registered by `register_dotnet_tree`;
/// their outputs are skipped here, or every publish would rerun the build.
fn rerun_if_changed_recursive(root: &Path) {
    use walkdir::WalkDir;
    if !root.exists() {
        return;
    }
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            !is_dotnet_output(entry.path())
                && !hash_should_skip(&entry.file_name().to_string_lossy())
                && !entry.path().ends_with("tentaflow-containers/output")
        })
        .flatten()
    {
        if entry.file_type().is_file() {
            println!("cargo:rerun-if-changed={}", entry.path().display());
        }
    }
}

fn compute_source_hash(root: &Path) -> String {
    use sha2::{Digest, Sha256};
    use walkdir::WalkDir;

    if root.is_file() {
        println!("cargo:rerun-if-changed={}", root.display());
        let bytes = std::fs::read(root).unwrap_or_else(|error| {
            panic!("cannot hash runtime source {}: {error}", root.display())
        });
        let mut hasher = Sha256::new();
        hasher.update(
            root.file_name()
                .expect("source filename")
                .to_string_lossy()
                .as_bytes(),
        );
        hasher.update([0u8]);
        hasher.update(bytes);
        return hex::encode(hasher.finalize());
    }

    if !root.is_dir() {
        return String::new();
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !hash_should_skip(&name)
        });

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = match entry.path().strip_prefix(root) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        // Śledzone są te same źródła, które uczestniczą w hashu, bez artefaktów.
        println!("cargo:rerun-if-changed={}", entry.path().display());
        files.push((rel, entry.path().to_path_buf()));
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (rel, abs) in &files {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        match std::fs::read(abs) {
            Ok(bytes) => hasher.update(&bytes),
            Err(e) => {
                println!(
                    "cargo:warning=compute_source_hash: skip {}: {}",
                    abs.display(),
                    e
                );
            }
        }
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

/// Łączy hashe źródeł z wielu katalogów w jeden (deterministycznie, w kolejności
/// podania). Każdy `compute_source_hash` emituje też rerun-if-changed per plik,
/// więc edycja treści w DOWOLNYM z katalogów triggeruje rerun build.rs. Używane
/// dla docker_source_hash obejmującego context (Dockerfile/entrypoint) + python
/// bundle (server.py), które obraz dockera materializuje razem.
/// Jawne źródła COPY względem root kontekstu Dockera. Pomija etapy, globy
/// i całe repo, żeby hash obejmował tylko wskazane źródła obrazu.
fn dockerfile_external_copy_sources(dockerfile: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dockerfile) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("COPY ") else {
            continue;
        };
        let mut args: Vec<&str> = rest.split_whitespace().collect();
        if args
            .iter()
            .any(|a| *a == "--from" || a.starts_with("--from="))
        {
            continue;
        }
        args.retain(|a| !a.starts_with("--"));
        // Ostatni argument jest ścieżką docelową wewnątrz obrazu.
        args.pop();
        for src in args {
            let path = Path::new(src);
            if !src.is_empty()
                && !src.contains(['*', '?', '[', ']', '$'])
                && path
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                out.push(src.to_string());
            }
        }
    }
    out
}

fn compute_source_hash_multi(roots: &[PathBuf]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for root in roots {
        hasher.update(compute_source_hash(root).as_bytes());
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

fn generate_services_manifest(out_dir: &Path) {
    use services_manifest_build::{validate, ResourceKind, ServiceManifest};
    use std::collections::HashSet;

    let workspace_root = Path::new("..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(".."));
    let containers_dir = workspace_root.join("tentaflow-containers");

    if !containers_dir.is_dir() {
        println!(
            "cargo:warning=generate_services_manifest: brak {} - generuje pusty rejestr",
            containers_dir.display()
        );
        write_generated(out_dir, "[]");
        write_js_module(Path::new("www/js/generated/services-manifest.js"), "[]");
        return;
    }

    // Skanuj wszystkie kategorie (top-level dirs w tentaflow-containers).
    let mut manifest_files: Vec<PathBuf> = Vec::new();
    let entries = match std::fs::read_dir(&containers_dir) {
        Ok(e) => e,
        Err(e) => {
            panic!(
                "generate_services_manifest: nie mozna odczytac {}: {}",
                containers_dir.display(),
                e
            );
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // Pomin podkatalogi techniczne (zaczynajace sie od '_', np. _schema).
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('_') {
            continue;
        }
        let services_dir = path.join("_services");
        if !services_dir.is_dir() {
            continue;
        }
        // Rerun-if-changed dla katalogu (lapie dodanie/usuniecie pliku) ORAZ
        // dla kazdego pliku .toml osobno. Na APFS mtime katalogu NIE zmienia
        // sie przy edycji zawartosci pliku, wiec sam katalog nie wystarcza -
        // bez per-plik watch edycja manifestu nie przebudowuje binarki i
        // zostaje stary baked manifest (np. brak featured preset).
        println!("cargo:rerun-if-changed={}", services_dir.display());

        let svc_entries = match std::fs::read_dir(&services_dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for svc in svc_entries.flatten() {
            let p = svc.path();
            if p.extension().and_then(|s| s.to_str()) == Some("toml") {
                println!("cargo:rerun-if-changed={}", p.display());
                manifest_files.push(p);
            }
        }
    }

    // Stabilna kolejnosc - sortujemy alfabetycznie sciezki.
    manifest_files.sort();

    let mut loaded: Vec<ServiceManifest> = Vec::new();
    let mut seen_engine_ids: HashSet<String> = HashSet::new();

    for file in &manifest_files {
        let content = match std::fs::read_to_string(file) {
            Ok(c) => c,
            Err(e) => panic!("Nie mozna odczytac manifestu '{}': {}", file.display(), e),
        };

        let mut manifest: ServiceManifest = match toml::from_str(&content) {
            Ok(m) => m,
            Err(e) => panic!("Bledny TOML w manifescie '{}':\n  {}", file.display(), e),
        };

        // Walidacja semantyczna - 4 reguly.
        if let Err(errs) = validate(&manifest, &containers_dir) {
            let joined = errs
                .iter()
                .map(|s| format!("  - {}", s))
                .collect::<Vec<_>>()
                .join("\n");
            panic!(
                "Walidacja manifestu '{}' nieudana:\n{}",
                file.display(),
                joined
            );
        }

        // Compute source-tree hashes for docker and native deploy variants.
        // These seed the `deployed_source_hash` column for each service row
        // and later let the dashboard flag "update available".
        if let Some(docker) = manifest.deploy.docker.as_ref() {
            if let Some(ctx) = docker.context_path.as_deref() {
                let ctx_path = containers_dir.join(ctx);
                // docker_source_hash MUSI obejmować WSZYSTKIE źródła, które obraz
                // dockera materializuje - context_path (Dockerfile, entrypoint.sh)
                // ORAZ python-bundle (server.py + helpery), bo Dockerfile COPY'uje
                // go z `deploy.native.bundle_path`. Bez bundla zmiana server.py
                // była niewykrywalna → dashboard nie pokazywał "Aktualizuj".
                let mut roots = vec![ctx_path.clone()];
                for rel in dockerfile_external_copy_sources(&ctx_path.join("Dockerfile")) {
                    roots.push(workspace_root.join(rel));
                }
                if let Some(native) = manifest.deploy.native.as_ref() {
                    if let Some(rel) = native
                        .binary_path
                        .as_deref()
                        .or(native.bundle_path.as_deref())
                    {
                        roots.push(containers_dir.join(rel));
                    }
                }
                manifest.docker_source_hash = compute_source_hash_multi(&roots);
            }
        }
        if let Some(native) = manifest.deploy.native.as_ref() {
            let native_root = native
                .binary_path
                .as_deref()
                .or(native.bundle_path.as_deref());
            if let Some(rel) = native_root {
                let path = containers_dir.join(rel);
                rerun_if_changed_recursive(&path);
                let mut roots = vec![path.clone()];
                if path.join("Cargo.toml").is_file() {
                    roots.extend([
                        workspace_root.join("Cargo.toml"),
                        workspace_root.join("Cargo.lock"),
                    ]);
                }
                if native.runtime == services_manifest_build::NativeRuntime::ManagedCli {
                    // Wspólny sandbox jest kompilowany przez #[path] spoza crate'a bridge.
                    for name in [
                        "process_sandbox.rs",
                        "macos_supervisor.rs",
                        "linux_sandbox_net.rs",
                    ] {
                        let shared = containers_dir.join("agents/native").join(name);
                        assert!(
                            shared.is_file(),
                            "managed CLI sandbox source is missing: {}",
                            shared.display()
                        );
                        roots.push(shared);
                    }
                }
                manifest.native_source_hash = if roots.len() == 1 {
                    compute_source_hash(&path)
                } else {
                    compute_source_hash_multi(&roots)
                };
            }
        }

        // Globalna unikalnosc engine.id cross-file (poza 4 regulami per-file).
        if !seen_engine_ids.insert(manifest.engine.id.clone()) {
            panic!(
                "Walidacja manifestu '{}' nieudana:\n  - duplikat engine.id = '{}' \
                 (ten sam id w innym pliku _services)",
                file.display(),
                manifest.engine.id
            );
        }

        loaded.push(manifest);
    }

    // Edycja slim: bez zadnego lokalnego silnika inferencji nie ma czym uruchomic
    // kontenera z modelem, wiec katalog pokazuje tylko to, co na takim wezle
    // realnie dziala - uslugi uzytkowe (`resource_kind = "infra"`: searxng,
    // browser-renderer, milvus, iroh-relay, test-runner) oraz dostawcow, ktorzy
    // zyja wylacznie po zdalnym API (`[deploy.external]` jako jedyna sekcja).
    // Filtrujemy TU, w jednym generatorze, bo z niego powstaja OBIE sciezki:
    // rejestr Rust (services_generated.rs) i katalog GUI (services-manifest.js).
    // Inaczej dashboard pokazywalby kafelki, ktorych backend odmawia uruchomic.
    //
    // JEDYNY wyjatek: silniki kategorii `agents` z `runtime = "managed-cli"`.
    // Slim znaczy "bez LOKALNEGO silnika INFERENCJI", a aplikacja CLI agenta
    // (Claude Code, Codex, Grok Build, Muse Code) nie jest silnikiem modelu -
    // nie ma wag, nie wymaga GPU i sciaga wylacznie binarke dostawcy. Bez tego
    // wyjatku slim nie mialby ani jednego wpisu kategorii `agents`, wiec
    // zarzadzanie kontami agentow nie mialoby czego pokazac.
    if is_slim_edition() {
        let before = loaded.len();
        // Bramka na samym wyjatku, w tym jednym buildzie, ktory go stosuje:
        // kazdy wpis agents/managed-cli obecny przed filtrem musi byc obecny po
        // nim. Cicho wyciety wpis to katalog bez zarzadzania kontami agentow,
        // a taki blad widac dopiero na wezle.
        let managed_cli_before = loaded.iter().filter(|m| is_managed_cli_agent(m)).count();
        loaded.retain(|m| {
            m.engine.resource_kind == Some(ResourceKind::Infra)
                || m.deploy.external.is_some()
                || is_managed_cli_agent(m)
        });
        // Silnik dostepny i zdalnie, i lokalnie (ollama) zostaje w katalogu, ale
        // wylacznie jako endpoint - lokalny deploy sciaga model, czyli dokladnie
        // to, czego slim nie robi. Wpis managed-cli zachowuje swoje `[deploy.native]`:
        // to wlasnie ta sekcja jest runtime'em, ktory slim ma zainstalowac.
        let mut trimmed = 0usize;
        for m in loaded.iter_mut() {
            if !is_managed_cli_agent(m)
                && m.engine.resource_kind != Some(ResourceKind::Infra)
                && (m.deploy.docker.is_some() || m.deploy.native.is_some())
            {
                m.deploy.docker = None;
                m.deploy.native = None;
                trimmed += 1;
            }
        }
        let managed_cli_after = loaded.iter().filter(|m| is_managed_cli_agent(m)).count();
        assert_eq!(
            managed_cli_after, managed_cli_before,
            "Edycja slim: wpis agents/managed-cli nie przezyl filtra katalogu \
             ({managed_cli_before} przed, {managed_cli_after} po) - aplikacja CLI \
             agenta nie jest lokalnym silnikiem inferencji i slim ma ja pokazywac"
        );
        println!(
            "cargo:warning=Edycja slim: katalog ograniczony do {} pozycji z {} \
             (ukryto silniki modelowe; {} zostawiono tylko jako zdalny endpoint)",
            loaded.len(),
            before,
            trimmed
        );
    }

    // Serializuj wszystko do JSON. pretty dla GUI, compact dla embed Rust (size).
    let json_compact = serde_json::to_string(&loaded)
        .expect("Bug: ServiceManifest powinien serializowac sie do JSON bez bledow");
    let json_pretty = serde_json::to_string_pretty(&loaded)
        .expect("Bug: ServiceManifest powinien serializowac sie do JSON bez bledow");

    write_generated(out_dir, &json_compact);

    // GUI module - zapisujemy do www, ale podajemy sciezke wzgledem build.rs CWD.
    let js_path = Path::new("www/js/generated/services-manifest.js");
    if let Some(parent) = js_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    write_js_module(js_path, &json_pretty);

    println!(
        "cargo:warning=Manifest serwisow: zaladowano {} silnikow z {} plikow TOML",
        loaded.len(),
        manifest_files.len()
    );
}

fn write_generated(out_dir: &Path, json: &str) {
    // Raw string z separatorem ###" ... "### - JSON nie zawiera tej sekwencji,
    // wiec brak konfliktow nawet z escapowanymi cudzyslowami w stringach.
    let code = format!(
        "// Auto-generated by build.rs - NIE EDYTUJ RECZNIE.\n\
         // Zawiera zserializowany JSON wszystkich manifestow z _services/.\n\
         pub const GENERATED_MANIFEST_JSON: &str = r###\"{}\"###;\n",
        json
    );
    let path = out_dir.join("services_generated.rs");
    std::fs::write(&path, code)
        .unwrap_or_else(|e| panic!("Nie mozna zapisac {}: {}", path.display(), e));
}

fn write_js_module(path: &Path, json_pretty: &str) {
    // Bez wall-clock timestampu - tresc musi byc DETERMINISTYCZNA, bo wchodzi do
    // ASSET_BUILD_HASH (build.rs generate_asset_manifest). Zmienny timestamp
    // powodowalby nowy hash przy KAZDYM buildzie backendu i falszywy komunikat
    // "nowa wersja" mimo braku zmian frontu.
    let content = format!(
        "// =============================================================================\n\
         // Plik: services-manifest.js\n\
         // Opis: AUTO-GENERATED przez build.rs - nie edytuj recznie.\n\
         //       Zrodlo: tentaflow-containers/*/_services/*.toml\n\
         // =============================================================================\n\
         \n\
         export const SCHEMA_VERSION = 2;\n\
         export const SERVICES = {};\n",
        json_pretty
    );
    write_if_changed(path, content);
}

// =============================================================================
// Browser wasm bindings - build + wasm-bindgen JS glue
// =============================================================================

/// One browser artefact: a crate built for wasm32-unknown-unknown whose
/// wasm-bindgen glue lands under www/js/ and is then embedded into the binary
/// by generate_wwwroot_embed.
struct BrowserWasmBinding {
    /// Keep compute kernels independent of the UI size budgets.
    profile: &'static str,
    /// Crate directory, relative to tentaflow-core.
    crate_dir: &'static str,
    /// Extra crates whose sources feed this glue: an edit there must regenerate
    /// it, or the browser decodes against stale metadata.
    extra_sources: &'static [&'static str],
    /// Cargo features the browser build needs.
    features: &'static [&'static str],
    /// The .wasm cargo produces - the crate's lib name with '-' as '_'.
    artifact: &'static str,
    /// Where the glue is written and what it is called: `<out_name>.js` plus
    /// `<out_name>_bg.wasm`.
    out_js_dir: &'static str,
    out_name: &'static str,
    /// Files the module reads while it runs, from beside its glue.
    beside: &'static [&'static str],
    /// Also emit the wasm2js twin. Off for the voxel renderer: it needs WebGL
    /// or WebGPU, which the environments without WebAssembly lack as well, and
    /// its twin would add ~29 MB to the binary for nothing.
    js_twin: bool,
}

/// Every browser binding the dashboard ships, in the order main() builds them.
const BROWSER_WASM_BINDINGS: &[BrowserWasmBinding] = &[
    // Envelope + MessageBody codec for the dashboard. Its decode is
    // schema-driven (component/inline wire metadata comes from
    // tentaflow-sdk-spec), so both that spec and the protocol crate are sources.
    BrowserWasmBinding {
        profile: build_client_wasm::UI_PROFILE,
        crate_dir: "../tentaflow-protocol-wasm",
        extra_sources: &["../tentaflow-protocol", "../tentaflow-sdk-spec"],
        features: &[],
        artifact: "tentaflow_protocol_wasm",
        out_js_dir: "www/js/protocol",
        out_name: "wasm_glue",
        beside: &[],
        js_twin: true,
    },
    // WebGPU/WebGL voxel point-cloud renderer of the robot LiDAR tab.
    BrowserWasmBinding {
        profile: "release-wasm",
        crate_dir: "../tentaflow-voxel-wasm",
        extra_sources: &[],
        features: &[],
        artifact: "tentaflow_voxel_wasm",
        out_js_dir: "www/js/voxel",
        out_name: "voxel_glue",
        beside: &[],
        js_twin: false,
    },
    // TentaQuant tier T0: the OQ3 parser, the IR and the state-vector simulator
    // in the browser.
    BrowserWasmBinding {
        profile: "release-wasm",
        crate_dir: "../tentaflow-quantum",
        extra_sources: &[],
        features: &["wasm"],
        artifact: "tentaflow_quantum",
        out_js_dir: "www/js/quantum",
        out_name: "quantum_glue",
        beside: &[],
        js_twin: true,
    },
    // Browser-side checks of what an addon client module asks the host to do
    // (fragment validation, K11 write boundary, declared actions) and the CBOR
    // the host hands the module. Loaded only for a panel with a client module,
    // which needs WebAssembly anyway, so no wasm2js twin.
    BrowserWasmBinding {
        profile: build_client_wasm::UI_PROFILE,
        crate_dir: "../tentaflow-ui-validate-wasm",
        extra_sources: &["../tentaflow-sdk-spec"],
        features: &[],
        artifact: "tentaflow_ui_validate_wasm",
        out_js_dir: "www/js/sdk-runtime",
        out_name: "ui_validate_glue",
        beside: &[],
        js_twin: false,
    },
    // The way in and the screens written in Rust (www/js/lib/rust-screen.js).
    BrowserWasmBinding {
        profile: build_client_wasm::UI_PROFILE,
        crate_dir: "../tentaflow-console-web",
        extra_sources: &[
            "../tentaflow-console",
            "../tentaflow-view",
            "../tentaflow-view-web",
            "../tentaflow-protocol",
        ],
        features: &[],
        artifact: "tentaflow_console_web",
        out_js_dir: "www/js/console",
        out_name: "console_glue",
        beside: &[
            "../tentaflow-console-web/src/ear.js",
            "../tentaflow-view/data/portrait.mesh",
        ],
        js_twin: true,
    },
];

/// Builds one browser binding and runs the wasm-bindgen CLI (target=web) over
/// the result.
///
/// Non-blocking by contract: a missing crate, a missing wasm32-unknown-unknown
/// target, no wasm-bindgen CLI in PATH or a failed cargo build is a
/// cargo:warning and no artefact, never a build error. The dashboard then
/// starts without that piece - no codec (codec.js raises an ImportError at GUI
/// start, which tells the developer to refresh the pipeline), no LiDAR
/// renderer, or a circuit Studio that falls back to T1 over the binary protocol
/// (plan 6.1).
///
/// wasm-bindgen itself failing is the one hard error: it means the .wasm was
/// produced but the JS glue beside it is stale or inconsistent, which used to
/// ship a dashboard whose schema_version disagreed with the server and dropped
/// every WebSocket tick.
fn build_browser_wasm_bindings(binding: &BrowserWasmBinding) {
    let crate_dir = Path::new(binding.crate_dir);
    let out_js_dir = Path::new(binding.out_js_dir);
    // Warnings name the crate, which is what a developer greps for.
    let label = crate_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(binding.out_name);

    if !crate_dir.exists() {
        println!(
            "cargo:warning={}: no crate at {}, skipping the JS glue",
            label,
            crate_dir.display()
        );
        return;
    }

    // Filtr pomija artefakty, które nie są źródłami modułu WASM.
    println!("cargo:rerun-if-changed={}/Cargo.toml", crate_dir.display());
    rerun_if_changed_recursive(&crate_dir.join("src"));
    for source in binding.extra_sources {
        let source_dir = Path::new(source);
        println!("cargo:rerun-if-changed={}/Cargo.toml", source_dir.display());
        // What a crate takes into itself lies beside its code.
        for part in ["src", "style", "words", "data"] {
            rerun_if_changed_recursive(&source_dir.join(part));
        }
    }

    if !check_wasm_browser_target() {
        println!(
            "cargo:warning={label}: no wasm32-unknown-unknown target \
             (install: rustup target add wasm32-unknown-unknown), skipping the JS glue"
        );
        return;
    }

    // The wasm-bindgen CLI version must match the crate dependency; a mismatch
    // produces glue that cannot instantiate the module.
    let workspace: toml::Value = toml::from_str(
        &std::fs::read_to_string("../Cargo.toml").expect("Brak Cargo.toml workspace"),
    )
    .expect("Nieprawidlowy Cargo.toml workspace");
    let required_bindgen = workspace["workspace"]["dependencies"]["wasm-bindgen"]
        .as_str()
        .expect("workspace.dependencies.wasm-bindgen musi zawierac wersje");
    let bindgen_version = detect_wasm_bindgen_version().unwrap_or_else(|| "unknown".to_string());
    if bindgen_version == "unknown" {
        println!(
            "cargo:warning={label}: no wasm-bindgen CLI in PATH \
             (install: cargo install wasm-bindgen-cli --version {required_bindgen} --locked), skipping"
        );
        return;
    }
    if bindgen_version != required_bindgen.trim_start_matches('=') {
        panic!("wasm-bindgen {bindgen_version} nie pasuje do workspace {required_bindgen}");
    }

    let isolated_target = shared_wasm_target("target-browser-wasm");

    let mut build = Command::new("cargo");
    build.args([
        "build",
        "--locked",
        "--target",
        "wasm32-unknown-unknown",
        "--profile",
        binding.profile,
    ]);
    if !binding.features.is_empty() {
        build.arg("--features").arg(binding.features.join(","));
    }
    let status = build
        .current_dir(crate_dir)
        .env("CARGO_TARGET_DIR", &isolated_target)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CFLAGS")
        .env_remove("CXXFLAGS")
        .env_remove("IPHONEOS_DEPLOYMENT_TARGET")
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:warning={label}: wasm32 build OK");
        }
        Ok(s) => {
            println!("cargo:warning={label}: cargo build exited with {s}, skipping the glue");
            return;
        }
        Err(e) => {
            println!("cargo:warning={label}: could not run cargo: {e}, skipping");
            return;
        }
    }

    let wasm_file = isolated_target
        .join("wasm32-unknown-unknown")
        .join(binding.profile)
        .join(format!("{}.wasm", binding.artifact));
    if !wasm_file.exists() {
        println!(
            "cargo:warning={}: no resulting .wasm at {}, skipping",
            label,
            wasm_file.display()
        );
        return;
    }

    // Starszy build mógł utworzyć target przed Cargo, bez standardowego znacznika.
    ensure_cachedir_tag(&isolated_target);

    let generated_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap())
        .join("browser-bindgen")
        .join(binding.out_name);
    // Everything in this directory is copied into `www/js`, so it holds this
    // run's wasm-bindgen output and nothing an earlier build left there.
    if generated_dir.exists() {
        std::fs::remove_dir_all(&generated_dir).unwrap();
    }
    std::fs::create_dir_all(&generated_dir).unwrap();
    let status = Command::new("wasm-bindgen")
        .args(["--target", "web", "--out-dir"])
        .arg(&generated_dir)
        .args(["--out-name", binding.out_name, "--no-typescript"])
        .arg(&wasm_file)
        .status();

    match status {
        Ok(s) if s.success() => {
            for entry in walkdir::WalkDir::new(&generated_dir).follow_links(false) {
                let entry = entry.expect("Nie można odczytać wygenerowanego wasm-bindgen");
                if entry.file_type().is_file() {
                    let relative = entry.path().strip_prefix(&generated_dir).unwrap();
                    let bytes = std::fs::read(entry.path()).unwrap();
                    write_if_changed(&out_js_dir.join(relative), bytes);
                }
            }
            println!(
                "cargo:warning={}: wasm-bindgen ({}) wrote the glue to {}",
                label,
                bindgen_version,
                out_js_dir.display()
            );
            for file in binding.beside {
                let name = Path::new(file).file_name().unwrap();
                write_if_changed(&out_js_dir.join(name), std::fs::read(file).unwrap());
            }
            if binding.js_twin {
                emit_js_twin(binding, label, &generated_dir, out_js_dir);
            }
        }
        Ok(s) => {
            panic!(
                "wasm-bindgen ({label}) exited with {s} - the JS glue may disagree with the \
                 .wasm. Check that `wasm-bindgen --version` matches the wasm-bindgen \
                 dependency in {}/Cargo.toml. Reinstall: \
                 `cargo install wasm-bindgen-cli --version <X.Y.Z> --locked`.",
                crate_dir.display()
            );
        }
        Err(e) => {
            panic!("could not run wasm-bindgen ({label}): {e}");
        }
    }
}

/// Writes `<out_name>_asm.js`: the same module compiled to plain JavaScript by
/// wasm2js, loaded by `js/wasm-fallback.js` only where WebAssembly is missing
/// (iOS Lockdown Mode disables it in every WKWebView). Optional by design - no
/// wasm2js in PATH removes a stale twin and warns, the dashboard then simply has
/// no fallback.
fn emit_js_twin(
    binding: &BrowserWasmBinding,
    label: &str,
    generated_dir: &Path,
    out_js_dir: &Path,
) {
    let twin = out_js_dir.join(format!("{}_asm.js", binding.out_name));
    let wasm = generated_dir.join(format!("{}_bg.wasm", binding.out_name));
    // Beside the bindgen directory, not in it: that one is copied into `www/js`.
    let raw = generated_dir.with_file_name(format!("{}_asm.raw.js", binding.out_name));

    let status = Command::new("wasm2js")
        .arg(&wasm)
        .arg("-o")
        .arg(&raw)
        .args([
            "--enable-bulk-memory",
            "--enable-sign-ext",
            "--enable-nontrapping-float-to-int",
            "--enable-mutable-globals",
            "--enable-multivalue",
            "--enable-reference-types",
        ])
        .status();
    let produced = match status {
        Ok(s) if s.success() => std::fs::read_to_string(&raw).ok(),
        _ => None,
    };
    // A twin whose i64 metadata is wrong decodes integers wrongly or throws,
    // so an unreadable signature drops the twin like a missing wasm2js.
    let i64_boundary = match std::fs::read(&wasm)
        .map_err(|e| e.to_string())
        .and_then(|bytes| i64_boundary(&bytes))
    {
        Ok(boundary) => boundary,
        Err(e) => {
            let _ = std::fs::remove_file(&twin);
            println!(
                "cargo:warning={label}: cannot read the i64 signatures of {} ({e}), \
                 skipping the JS fallback for browsers without WebAssembly",
                wasm.display()
            );
            return;
        }
    };
    let Some(module) = produced
        .as_deref()
        .and_then(|js| asm_module_to_factory(js, &i64_boundary))
    else {
        let _ = std::fs::remove_file(&twin);
        println!(
            "cargo:warning={label}: no wasm2js (install binaryen) or it failed, \
             skipping the JS fallback for browsers without WebAssembly"
        );
        return;
    };
    write_if_changed(&twin, module);
}

/// wasm2js emits an ES module that instantiates itself against hard-wired
/// imports; the fallback loader needs the bare `asmFunc(imports)` factory so it
/// can hand it the glue's own import object.
fn asm_module_to_factory(js: &str, i64_boundary: &I64Boundary) -> Option<String> {
    let cut = js.find("\nvar retasmFunc = asmFunc({")?;
    let mut body = String::new();
    for line in js[..cut].lines().filter(|l| !l.starts_with("import ")) {
        body.push_str(line);
        body.push('\n');
    }
    // Native memory.grow detaches the old ArrayBuffer, and the glue relies on
    // that (`byteLength === 0`) to drop its cached views. wasm2js just allocates
    // a new buffer, so the glue would keep writing into the stale one.
    const GROW: &str = "buffer = newBuffer;";
    if body.matches(GROW).count() != 1 {
        return None;
    }
    let mut out = body.replacen(
        GROW,
        "var oldBuffer = buffer;\n   buffer = newBuffer;\n   try { structuredClone(oldBuffer, { transfer: [oldBuffer] }); } catch (e) {}",
        1,
    );
    out.push_str("export { asmFunc };\n");
    out.push_str(&format!(
        "export const i64Results = {};\n",
        serde_json::to_string(&i64_boundary.results).ok()?
    ));
    out.push_str(&format!(
        "export const i64Imports = {};\n",
        serde_json::to_string(&i64_boundary.imports).ok()?
    ));
    Some(out)
}

/// wasm2js lowers every i64 to an i32 pair on both sides of the module
/// boundary: a parameter becomes (low, high), and a result is the low word with
/// the high word passed through `env.setTempRet0` (an export's) or read from
/// `env.getTempRet0` (an import's). The glue speaks BigInt in both directions,
/// so the loader needs every signature that carries an i64.
struct I64Boundary {
    /// Exports that return an i64.
    results: Vec<String>,
    /// Imports with an i64 parameter or result: what the module calls with
    /// lowered pairs, or expects a lowered result from.
    imports: Vec<I64Import>,
}

#[derive(serde::Serialize)]
struct I64Import {
    module: String,
    name: String,
    params: Vec<String>,
    result: Option<String>,
}

/// Parameter types and the one result type of function type `index`.
fn i64_signature(
    types: &[wasmparser::FuncType],
    index: u32,
) -> Result<(Vec<String>, Option<String>), String> {
    let ty = types
        .get(index as usize)
        .ok_or_else(|| format!("type {index} out of range"))?;
    let names =
        |list: &[wasmparser::ValType]| list.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    let (params, results) = (names(ty.params()), names(ty.results()));
    if results.len() > 1 && results.iter().any(|ty| ty == "i64") {
        return Err(format!(
            "type {index} returns several values, one of them an i64"
        ));
    }
    Ok((params, results.into_iter().next()))
}

/// Read from the module's own type, import, function and export sections.
/// wasm2js lowers one i64 result only, so a multi-value signature carrying an
/// i64 is refused rather than described wrongly.
fn i64_boundary(wasm: &[u8]) -> Result<I64Boundary, String> {
    use wasmparser::{ExternalKind, FuncType, Parser, Payload, TypeRef};

    let mut types: Vec<FuncType> = Vec::new();
    // Function index space: imported functions first, then defined ones.
    let mut functions: Vec<u32> = Vec::new();
    let mut boundary = I64Boundary {
        results: Vec::new(),
        imports: Vec::new(),
    };
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.map_err(|e| e.to_string())? {
            Payload::TypeSection(reader) => {
                for ty in reader.into_iter_err_on_gc_types() {
                    types.push(ty.map_err(|e| e.to_string())?);
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import.map_err(|e| e.to_string())?;
                    let (TypeRef::Func(index) | TypeRef::FuncExact(index)) = import.ty else {
                        continue;
                    };
                    functions.push(index);
                    let (params, result) = i64_signature(&types, index)?;
                    if params.iter().chain(result.iter()).any(|ty| ty == "i64") {
                        boundary.imports.push(I64Import {
                            module: import.module.to_string(),
                            name: import.name.to_string(),
                            params,
                            result,
                        });
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for index in reader {
                    functions.push(index.map_err(|e| e.to_string())?);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|e| e.to_string())?;
                    if export.kind != ExternalKind::Func {
                        continue;
                    }
                    let index = *functions
                        .get(export.index as usize)
                        .ok_or_else(|| format!("export {} names no function", export.name))?;
                    if i64_signature(&types, index)?.1.as_deref() == Some("i64") {
                        boundary.results.push(export.name.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    boundary.results.sort();
    boundary
        .imports
        .sort_by(|a, b| (&a.module, &a.name).cmp(&(&b.module, &b.name)));
    Ok(boundary)
}

/// Sprawdza czy wasm32-unknown-unknown jest zainstalowany (browser target).
fn check_wasm_browser_target() -> bool {
    let output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output();
    match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            stdout
                .lines()
                .any(|line| line.trim() == "wasm32-unknown-unknown")
        }
        Err(_) => false,
    }
}

fn copy_descriptor(src: &Path, dst: &Path) {
    let path = src.join("server_fns.cbor");
    let bytes = match std::fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("{}: {e}", path.display()),
    };
    write_if_changed(&dst.join("server_fns.cbor"), bytes);
}

fn bundle_server(path: &Path, dst: &Path, dotnet: bool) {
    use tentaflow_addon_wasm_check as check;
    let wasm = check::stamp(&std::fs::read(path).unwrap()).unwrap();
    use tentaflow_sdk_spec::protocol::ui::client_module as abi;
    let descriptor = dst.join(abi::SERVER_FNS_FILE);
    if dotnet {
        // A stale generated SDK must never acquire the current stamp.
        let sdk = include_str!("../tentaflow-sdk-dotnet/TentaFlow.Sdk/Components.g.cs");
        let rev = format!("public const int Rev = {};", check::WIRE_REV);
        assert!(
            sdk.lines().any(|line| line.trim() == rev),
            "stale AddonWire.Rev"
        );
        copy_descriptor(path.parent().unwrap(), dst);
    } else {
        write_if_changed(
            &descriptor,
            check::descriptor(&wasm, abi::SERVER_FNS_SECTION).unwrap(),
        );
    }
    check::validate_server(&wasm, &std::fs::read(descriptor).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    write_if_changed(&dst.join("addon.wasm"), wasm);
}

/// Zwraca wersje zainstalowanego wasm-bindgen CLI (np. "0.2.100") lub None.
fn detect_wasm_bindgen_version() -> Option<String> {
    let output = Command::new("wasm-bindgen")
        .args(["--version"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // Format: "wasm-bindgen 0.2.100"
    text.split_whitespace().nth(1).map(|s| s.to_string())
}

/// Recursively collect all file paths under `dir`. No external crate needed.
fn walkdir_rs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walkdir_rs(&path));
            } else {
                files.push(path);
            }
        }
    }
    files
}
