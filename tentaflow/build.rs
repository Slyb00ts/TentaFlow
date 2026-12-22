// =============================================================================
// Plik: build.rs
// Opis: Buduje skladniki natywne dystrybuowane razem z `tentaflow`:
//        1. macOS: swift/MLXBridge przez `xcodebuild` (Metal shadery → metallib)
//        2. Wszystkie platformy: tentaflow-meeting (sidecar Teams) z
//           `tentaflow-containers/agents/native/teams-bot/`. Binarka laduje
//           obok `tentaflow` w target/<profile>/, deploy.native runtime=binary
//           jej szuka tam.
//        3. Wszystkie platformy: tentaflow-coding-agent-bridge (mostek CLI
//           agentow) z `tentaflow-containers/agents/native/coding-agent-bridge/`.
//           Laduje obok `tentaflow`, a services/deploy/managed_cli.rs bierze go
//           stamtad przy instalacji silnika - wezel nie kompiluje mostka u siebie.
// =============================================================================

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../Cargo.toml");
    println!("cargo:rerun-if-changed=../Cargo.lock");
    set_platform_link_args();
    copy_native_dynamic_libs();
    copy_isolated_whisper_dylib();
    copy_zvec_dylib();
    build_mlx_bridge();
    build_kokoro_bridge();
    build_meeting_bot();
    build_coding_agent_bridge();
}

// Kopiuje aktualny vendored libzvec_c_api (.so/.dylib) PLASKO do target/<profile>,
// nadpisując poprzednią kopię. Powód: deploy uruchamia binarkę z
// `LD_LIBRARY_PATH=target/<profile>`, który MA pierwszeństwo nad rpath do vendora.
// Gdy `build-zvec.sh` przebuduje vendored .so (np. po dodaniu izolacji symboli
// protobuf), stara kopia w target shadow'owała świeży vendored → binarka ładowała
// nieaktualną bibliotekę (crash `corrupted size` na Linuxie z dwiema kopiami protobuf).
// Pełna kopia bajtów (nie hardlink) + rerun-if-changed gwarantuje świeżość.
fn copy_zvec_dylib() {
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let (platform, libname) = match target.as_str() {
        "linux" => ("linux-x86_64", "libzvec_c_api.so"),
        "macos" => ("macos-arm64", "libzvec_c_api.dylib"),
        _ => return,
    };
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let src = manifest
        .join("..")
        .join("tentaflow-zvec-sys")
        .join("vendor")
        .join("lib")
        .join(platform)
        .join(libname);
    if !src.exists() {
        return;
    }
    println!("cargo:rerun-if-changed={}", src.display());

    let dst = cargo_target_dir().join(libname);
    let _ = std::fs::remove_file(&dst);
    if let Err(e) = std::fs::copy(&src, &dst) {
        println!(
            "cargo:warning=tentaflow: kopia zvec {} -> {} nieudana: {}",
            src.display(),
            dst.display(),
            e
        );
    }
}

// ----- Platform linker flags -------------------------------------------------
// Rpath $ORIGIN: biblioteki z native-libs/<platform>/lib-dynamic (onnxruntime,
// zvec, pdfium) oraz izolowany whisper (libwhisper_tf.so) sa kopiowane do target/<profile>/ przy
// buildzie. Bez rpath binarka szukalaby ich tylko w systemowych sciezkach
// (/usr/lib, LD_LIBRARY_PATH) i padla z "error while loading shared libraries".
// $ORIGIN = szukaj obok exe. macOS uzywa @loader_path (build_mlx_bridge).
//
// whisper.cpp i llama.cpp NIE dziela juz statycznego ggml: whisper jest
// izolowanym dylibem z prywatnym (ukrytym) ggml (patrz build-whisper-cpp.sh +
// whisper-rs-sys/build.rs), wiec znikla potrzeba `--allow-multiple-definition`
// (Linux) / `/FORCE:MULTIPLE` (MSVC) - symbole ggml_* whispera nie trafiaja juz
// do glownego linku binarki.
fn set_platform_link_args() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "linux" => {
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
            add_native_dynamic_rpath();
        }
        "windows" => {
            // Rust and every native library in native-libs use the DLL CRT
            // (/MD), but cuda.lib of some CUDA toolkits (13.3) asks for the
            // static one; two CRTs in one process keep separate heaps. A link
            // arg from a -sys crate never reaches the binary, so it lives here.
            if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
                println!("cargo:rustc-link-arg-bins=/NODEFAULTLIB:libcmt.lib");
            }
        }
        "macos" => {
            // Na macOS dylib zvec ma install name `@rpath/libzvec_c_api.dylib`,
            // wiec binarka potrzebuje absolutnego rpath do zwendorowanego katalogu
            // (analogicznie jak Linux). Rpath @loader_path/target_dir ustawia
            // build_mlx_bridge - tu chodzi tylko o vendor zvec.
            add_native_dynamic_rpath();
        }
        _ => {}
    }
}

fn add_native_dynamic_rpath() {
    let platform = match native_platform() {
        Some(v) => v,
        None => return,
    };
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let lib_dir = manifest
        .join("../native-libs")
        .join(platform)
        .join("lib-dynamic");
    if let Ok(abs) = lib_dir.canonicalize() {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", abs.display());
    }
}

// Kopiuje dynamiczne biblioteki przygotowane przez scripts/native-libs/build-all.*
// obok binarki. Biblioteki z DT_NEEDED muszą istnieć przed startem procesu, więc
// build.rs jest właściwym miejscem na ten krok dla lokalnych i release buildów.
fn copy_native_dynamic_libs() {
    let platform = match native_platform() {
        Some(v) => v,
        None => return,
    };
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dynamic_dir = manifest
        .join("../native-libs")
        .join(platform)
        .join("lib-dynamic");
    println!("cargo:rerun-if-changed={}", dynamic_dir.display());
    if !dynamic_dir.exists() {
        return;
    }

    let target_dir = cargo_target_dir();
    let entries = match std::fs::read_dir(&dynamic_dir) {
        Ok(entries) => entries,
        Err(e) => {
            println!(
                "cargo:warning=tentaflow: nie moge odczytac {}: {}",
                dynamic_dir.display(),
                e
            );
            return;
        }
    };

    // Usun stare wersjonowane libonnxruntime z targetu zanim skopiujemy aktualne -
    // po bumpie wersji (np. 1.22.0 -> 1.26.0) zostawalyby OBA pliki, a ort
    // load-dynamic (probe w supertonic.rs) wybralby niedeterministycznie stary.
    if let Ok(target_entries) = std::fs::read_dir(&target_dir) {
        for e in target_entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let versioned_ort = name.starts_with("libonnxruntime.so")
                || (name.starts_with("libonnxruntime.") && name.ends_with(".dylib"));
            if versioned_ort {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    for entry in entries.flatten() {
        let dest = target_dir.join(entry.file_name());
        if let Err(e) = copy_runtime_entry(&entry.path(), &dest) {
            println!(
                "cargo:warning=tentaflow: copy native runtime {} -> {} nieudane: {}",
                entry.path().display(),
                dest.display(),
                e
            );
        }
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path");
    }
}

// Kopiuje IZOLOWANY dylib whispera (libwhisper_tf.so / .dll) PLASKO obok
// binarki. whisper-rs-sys linkuje go dynamicznie i liczy na $ORIGIN w runtime,
// a `copy_native_dynamic_libs` odtwarza tylko strukture katalogow lib-dynamic
// (whisper-cpp/<variant>/...), wiec sam .so nie laduje plasko tam gdzie szuka
// loader. Apple pomijamy - tam STT idzie przez MLX, whisper.cpp sie nie linkuje.
fn copy_isolated_whisper_dylib() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" || target_os == "ios" {
        return;
    }
    let platform = match native_platform() {
        Some(v) => v,
        None => return,
    };
    let variant =
        std::env::var("WHISPER_CPP_NATIVE_VARIANT").unwrap_or_else(|_| "multi".to_string());
    let fname = match target_os.as_str() {
        "windows" => "whisper_tf.dll",
        _ => "libwhisper_tf.so",
    };
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest
        .join("../native-libs")
        .join(&platform)
        .join("lib-dynamic")
        .join("whisper-cpp")
        .join(&variant)
        .join(fname);
    println!("cargo:rerun-if-changed={}", src.display());
    if !src.exists() {
        return;
    }
    let dest = cargo_target_dir().join(fname);
    let _ = std::fs::remove_file(&dest);
    if std::fs::hard_link(&src, &dest).is_err() {
        if let Err(e) = std::fs::copy(&src, &dest) {
            println!(
                "cargo:warning=tentaflow: copy isolated whisper {} -> {} nieudane: {}",
                src.display(),
                dest.display(),
                e
            );
        }
    }
}

fn native_platform() -> Option<String> {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").ok()?;
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").ok()?;
    let arch = match target_arch.as_str() {
        "x86_64" => "x86_64",
        "aarch64" => {
            if target_os == "linux" {
                "aarch64"
            } else {
                "arm64"
            }
        }
        _ => return None,
    };
    let os = match target_os.as_str() {
        "linux" => "linux",
        "macos" => "macos",
        "windows" => "windows",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

fn copy_runtime_entry(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(src)?;
    if metadata.is_dir() {
        let _ = std::fs::remove_dir_all(dst);
        return copy_dir_recursive(src, dst);
    }
    let _ = std::fs::remove_file(dst);
    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(src)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, dst)?;
            return Ok(());
        }
        #[cfg(windows)]
        {
            let resolved = src.parent().unwrap_or_else(|| std::path::Path::new(".")).join(target);
            std::fs::copy(resolved, dst)?;
            return Ok(());
        }
    }
    match std::fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => std::fs::copy(src, dst).map(|_| ()),
    }
}

/// Resolves the Swift package graph of `package_dir` into `xcode_build_dir`
/// and patches the pinned mlx-swift checkout so it compiles with new SDKs.
///
/// The pinned PrismML mlx-swift fork calls `Logger.isEnabled(type:)`, which
/// the macOS 27 SDK marks as available only from macOS 26.4, while the package
/// still deploys to macOS 14, so the compiler rejects it (upstream fixed this
/// in 0.33 by going through `OSLog.isEnabled(type:)`, which exists since
/// macOS 10.12). Nobody can push a fixed fork, so the checkout is patched in
/// place before the real build. Returns false when resolution itself failed.
fn resolve_and_patch_mlx_swift(
    package_dir: &std::path::Path,
    scheme: &str,
    xcode_build_dir: &std::path::Path,
) -> bool {
    let resolved = Command::new("xcodebuild")
        .args([
            "-resolvePackageDependencies",
            "-scheme",
            scheme,
            "-skipMacroValidation",
            "-skipPackagePluginValidation",
            "-derivedDataPath",
        ])
        .arg(xcode_build_dir)
        .current_dir(package_dir)
        .output();
    match &resolved {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            println!("cargo:warning=tentaflow: xcodebuild -resolvePackageDependencies {scheme} nieudane ({})", out.status);
            report_command_tail("xcodebuild resolve", &out.stdout, &out.stderr);
            return false;
        }
        Err(e) => {
            println!("cargo:warning=tentaflow: nie udalo sie uruchomic xcodebuild (resolve {scheme}): {e}");
            return false;
        }
    }
    let logging =
        xcode_build_dir.join("SourcePackages/checkouts/mlx-swift/Source/MLX/Logging.swift");
    let Ok(source) = std::fs::read_to_string(&logging) else {
        // No mlx-swift in this package graph, nothing to patch.
        return true;
    };
    if !source.contains("logger.isEnabled(type: level)") {
        // Already patched, or the pin moved to a revision with the upstream fix.
        return true;
    }
    let patched = source
        .replace(
            "        private let logger: os.Logger\n",
            "        private let logger: os.Logger\n        private let osLog: OSLog\n",
        )
        .replace(
            "            self.logger = Logger(subsystem: \"mlx-swift\", category: label)\n",
            "            self.logger = Logger(subsystem: \"mlx-swift\", category: label)\n            self.osLog = OSLog(subsystem: \"mlx-swift\", category: label)\n",
        )
        .replace("logger.isEnabled(type: level)", "osLog.isEnabled(type: level)");
    if !patched.contains("self.osLog = OSLog(") || !patched.contains("private let osLog: OSLog") {
        println!(
            "cargo:warning=tentaflow: nie udalo sie zalatac {} (zmieniony uklad pliku) - mlx-swift moze sie nie skompilowac",
            logging.display()
        );
        return true;
    }
    // SwiftPM checks sources out read-only, so replace the file instead of
    // writing through the existing (read-only) one.
    let _ = std::fs::remove_file(&logging);
    if let Err(e) = std::fs::write(&logging, patched) {
        println!(
            "cargo:warning=tentaflow: zapis lat {} nieudany: {e}",
            logging.display()
        );
    }
    true
}

// ----- MLX Swift bridge (macOS only) -----------------------------------------
/// Deployment target of the Swift bridges (MLXBridge, KokoroBridge). The
/// pinned mlx-swift fork's `Logging.swift` calls `Logger.isEnabled(type:)`
/// without an availability guard, and SDKs from 26.4 on mark it macOS 26.4+,
/// so any lower target fails to compile the `MLX` package target. A package's
/// own `platforms` cannot raise a dependency's target; only this build
/// setting reaches every target. Lowering it needs an mlx-swift pin carrying
/// the upstream logging fix (#493). Must match the bridges' `platforms` and
/// the Swift step of `release.yml`.
const SWIFT_BRIDGE_DEPLOYMENT_TARGET: &str = "MACOSX_DEPLOYMENT_TARGET=26.4";

fn build_mlx_bridge() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let package_dir = manifest_dir
        .parent()
        .expect("tentaflow-core/.. musi istniec")
        .join("tentaflow-desktop/macos/swift/MLXBridge");
    let package_swift = package_dir.join("Package.swift");

    if !package_swift.exists() {
        println!(
            "cargo:warning=tentaflow: brak {}, omijam Swift bridge build",
            package_swift.display()
        );
        return;
    }

    println!(
        "cargo:rerun-if-changed={}/Package.swift",
        package_dir.display()
    );
    println!("cargo:rerun-if-changed={}/Sources", package_dir.display());

    let cargo_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let xcode_arch = match cargo_arch.as_str() {
        "aarch64" => "arm64",
        other => other,
    };

    // Metal Toolchain guard. Na macOS 26 / Xcode 26 kompilator Metala jest
    // osobnym, doinstalowywanym komponentem. Bez niego xcodebuild "buduje"
    // mlx-swift, ale metallib (skompilowane kernele GPU) jest zepsuty/niepelny
    // -> kazdy model MLX zwraca belkot (zle logity), bez zadnego bledu builda.
    // Failujemy glosno z dokladna komenda naprawy zamiast wysylac zepsute GPU.
    let metal_ok = Command::new("xcrun")
        .args(["--sdk", "macosx", "metal", "--version"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !metal_ok {
        panic!(
            "Brak Metal Toolchain - mlx-swift nie skompiluje kerneli GPU i kazdy \
             model MLX bedzie zwracal belkot. Zainstaluj komponent i przebuduj:\n\
             \n    xcodebuild -downloadComponent MetalToolchain\n\
             \nPotem wyczysc cache metalliba:\n\
             \n    rm -rf {}/build-xcode\n",
            package_dir.display()
        );
    }

    let xcode_build_dir = package_dir.join("build-xcode");
    if !resolve_and_patch_mlx_swift(&package_dir, "MLXBridge", &xcode_build_dir) {
        return;
    }
    let xcode_status = Command::new("xcodebuild")
        .args([
            "-scheme",
            "MLXBridge",
            "-destination",
            &format!("platform=macOS,arch={}", xcode_arch),
            "-configuration",
            "Release",
            // mlx-swift-lm 3.x uzywa makr Swift (#hubDownloader,
            // #huggingFaceTokenizerLoader). xcodebuild domyslnie blokuje
            // niezatwierdzone makra ("Macro must be enabled before use") i
            // wtedy dylib NIE powstaje -> backend mlx niedostepny. Flaga
            // pomija ten gate dla buildow z linii polecen.
            "-skipMacroValidation",
            "-skipPackagePluginValidation",
            "-derivedDataPath",
        ])
        .arg(&xcode_build_dir)
        .arg(SWIFT_BRIDGE_DEPLOYMENT_TARGET)
        .arg("build")
        .current_dir(&package_dir)
        .output();
    match &xcode_status {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            // Cargo swallows a build script's stdio unless the script itself
            // fails, so inheriting xcodebuild's output loses the one thing
            // anyone needs here. Echo its tail as warnings instead.
            println!(
                "cargo:warning=tentaflow: xcodebuild nieudane ({}) - Swift MLX bridge nie zbudowany",
                out.status
            );
            report_command_tail("xcodebuild", &out.stdout, &out.stderr);
            return;
        }
        Err(e) => {
            println!("cargo:warning=tentaflow: nie udalo sie uruchomic xcodebuild: {e}");
            return;
        }
    }

    let products = xcode_build_dir.join("Build/Products/Release");
    let framework_binary =
        products.join("PackageFrameworks/MLXBridge.framework/Versions/A/MLXBridge");
    let metallib_bundle = products.join("mlx-swift_Cmlx.bundle");

    if !framework_binary.exists() {
        println!(
            "cargo:warning=tentaflow: xcodebuild OK ale brak {}",
            framework_binary.display()
        );
        return;
    }
    if !metallib_bundle.exists() {
        println!(
            "cargo:warning=tentaflow: brak {} - bez metallib MLX nie zadziala",
            metallib_bundle.display()
        );
        return;
    }

    let target_dir = cargo_target_dir();
    let dylib_dest = target_dir.join("libMLXBridge.dylib");
    if let Err(e) = std::fs::copy(&framework_binary, &dylib_dest) {
        println!("cargo:warning=tentaflow: copy dylib nieudane: {}", e);
        return;
    }

    let _ = Command::new("install_name_tool")
        .args(["-id", "@rpath/libMLXBridge.dylib"])
        .arg(&dylib_dest)
        .status();

    let bundle_dest = target_dir.join("mlx-swift_Cmlx.bundle");
    let _ = std::fs::remove_dir_all(&bundle_dest);
    if let Err(e) = copy_dir_recursive(&metallib_bundle, &bundle_dest) {
        println!(
            "cargo:warning=tentaflow: copy mlx-swift_Cmlx.bundle nieudane: {}",
            e
        );
        return;
    }

    println!(
        "cargo:warning=tentaflow: MLXBridge gotowy ({} + bundle)",
        dylib_dest.display()
    );

    println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", target_dir.display());
}

// ----- Kokoro Swift bridge (macOS only) --------------------------------------
//
// Builds libKokoroBridge.dylib (Kokoro 82M MLX TTS). Same flow as MLXBridge:
// xcodebuild → copy dylib + frameworks + resource bundles → install_name_tool.
// Both packages pin the same PrismML mlx-swift revision, and both dylibs read
// the ONE `mlx-swift_Cmlx.bundle` beside the binary. MLXBridge's copy is the
// authoritative one (it must carry the fork's 1-bit/g128 kernels Bonsai needs);
// replacing it with Kokoro's build would make the shipped metallib depend on
// whichever bridge was built last.
fn build_kokoro_bridge() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let package_dir = manifest_dir
        .parent()
        .expect("tentaflow-core/.. musi istniec")
        .join("tentaflow-desktop/macos/swift/KokoroBridge");
    let package_swift = package_dir.join("Package.swift");
    if !package_swift.exists() {
        println!(
            "cargo:warning=tentaflow: brak {}, omijam KokoroBridge",
            package_swift.display()
        );
        return;
    }
    println!(
        "cargo:rerun-if-changed={}/Package.swift",
        package_dir.display()
    );
    println!("cargo:rerun-if-changed={}/Sources", package_dir.display());

    // Zwendorowany MisakiSwift (zaleznosc lokalna KokoroBridge) - jego Resources
    // (wagi BART us/gb_bart.safetensors + leksykony) trafiaja do bundla
    // MisakiSwift_MisakiSwift. Bez tej obserwacji zmiana wag nie wymusza rebuildu
    // i bundle zostaje nieaktualny (brak wag => Kokoro TTS crashuje na ang. OOV).
    let misaki_dir = package_dir
        .parent()
        .expect("KokoroBridge/.. musi istniec")
        .join("vendor/MisakiSwift");
    println!("cargo:rerun-if-changed={}/Resources", misaki_dir.display());
    println!("cargo:rerun-if-changed={}/Sources", misaki_dir.display());

    let cargo_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let xcode_arch = match cargo_arch.as_str() {
        "aarch64" => "arm64",
        other => other,
    };
    let xcode_build_dir = package_dir.join("build-xcode");
    if !resolve_and_patch_mlx_swift(&package_dir, "KokoroBridge", &xcode_build_dir) {
        return;
    }
    let xcode_status = Command::new("xcodebuild")
        .args([
            "-scheme",
            "KokoroBridge",
            "-destination",
            &format!("platform=macOS,arch={}", xcode_arch),
            "-configuration",
            "Release",
            "-skipMacroValidation",
            "-skipPackagePluginValidation",
            "-derivedDataPath",
        ])
        .arg(&xcode_build_dir)
        .arg(SWIFT_BRIDGE_DEPLOYMENT_TARGET)
        .arg("build")
        .current_dir(&package_dir)
        .output();
    match &xcode_status {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            println!(
                "cargo:warning=tentaflow: xcodebuild KokoroBridge nieudane ({})",
                out.status
            );
            report_command_tail("xcodebuild KokoroBridge", &out.stdout, &out.stderr);
            return;
        }
        Err(e) => {
            println!("cargo:warning=tentaflow: nie udalo sie uruchomic xcodebuild (Kokoro): {e}");
            return;
        }
    }
    let products = xcode_build_dir.join("Build/Products/Release");
    let framework_binary =
        products.join("PackageFrameworks/KokoroBridge.framework/Versions/A/KokoroBridge");
    if !framework_binary.exists() {
        println!(
            "cargo:warning=tentaflow: brak {}",
            framework_binary.display()
        );
        return;
    }
    let target_dir = cargo_target_dir();
    let dylib_dest = target_dir.join("libKokoroBridge.dylib");
    if let Err(e) = std::fs::copy(&framework_binary, &dylib_dest) {
        println!("cargo:warning=tentaflow: copy KokoroBridge dylib: {}", e);
        return;
    }
    let _ = Command::new("install_name_tool")
        .args(["-id", "@rpath/libKokoroBridge.dylib"])
        .arg(&dylib_dest)
        .status();

    // KokoroBridge - w przeciwienstwie do MLXBridge (statyczny, samowystarczalny)
    // - jest DYNAMICZNIE linkowany: dylib ma @rpath zaleznosci na MLX.framework,
    // Cmlx, MLXNN, MisakiSwift, MLXUtilsLibrary, Numerics (bo MisakiSwift/
    // MLXUtilsLibrary deklaruja `type: .dynamic`). Bez dostarczenia tych
    // frameworkow + resource bundli (KokoroBridge_KokoroSwiftLocal, MisakiSwift,
    // ZIPFoundation; Cmlx metallib comes from MLXBridge) obok dylib, dlopen pada
    // ("Library not loaded: @rpath/MLX.framework") i deploy konczy sie
    // generycznym "load kokoro". rpath @loader_path + target_dir ustawia
    // build_mlx_bridge. Walidacja: dlopen+loadModel+synthesize OK po skopiowaniu.
    if let Ok(entries) = std::fs::read_dir(products.join("PackageFrameworks")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str() == Some("KokoroBridge.framework") {
                continue; // skopiowany juz jako libKokoroBridge.dylib
            }
            if entry.path().extension().and_then(|s| s.to_str()) != Some("framework") {
                continue;
            }
            let dest = target_dir.join(&name);
            let _ = std::fs::remove_dir_all(&dest);
            if let Err(e) = copy_dir_recursive(&entry.path(), &dest) {
                println!(
                    "cargo:warning=tentaflow: copy {} nieudane: {}",
                    name.to_string_lossy(),
                    e
                );
            }
        }
    }
    // Resource bundle (Bundle.module): KokoroSwiftLocal (espeak/lexicon),
    // MisakiSwift (G2P), ZIPFoundation. `mlx-swift_Cmlx.bundle` is skipped:
    // build_mlx_bridge already installed the authoritative metallib.
    if let Ok(entries) = std::fs::read_dir(&products) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if entry.path().extension().and_then(|s| s.to_str()) != Some("bundle") {
                continue;
            }
            if name.to_str() == Some("mlx-swift_Cmlx.bundle") {
                continue;
            }
            let dest = target_dir.join(&name);
            let _ = std::fs::remove_dir_all(&dest);
            if let Err(e) = copy_dir_recursive(&entry.path(), &dest) {
                println!(
                    "cargo:warning=tentaflow: copy {} nieudane: {}",
                    name.to_string_lossy(),
                    e
                );
            }
        }
    }

    println!(
        "cargo:warning=tentaflow: KokoroBridge gotowy ({} + frameworks + bundles)",
        dylib_dest.display()
    );
}

// ----- Meeting bot (all platforms) -------------------------------------------
//
// Buduje binarke `tentaflow-meeting` z `tentaflow-containers/agents/native/teams-bot/`
// i kopiuje obok glownej binarki tentaflow. Dzieki temu deploy.native runtime=binary
// znajduje gotowa binarke przy starcie sesji bota - bez osobnego cargo build.
//
// Cache target-meeting-bot jest wspoldzielony miedzy profilami glownej binarki
// i ma osobna blokade Cargo.
fn build_meeting_bot() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bot_dir = manifest_dir
        .parent()
        .expect("tentaflow/.. musi istniec")
        .join("tentaflow-containers/agents/native/teams-bot");
    let bot_manifest = bot_dir.join("Cargo.toml");

    if !bot_manifest.exists() {
        println!(
            "cargo:warning=tentaflow: brak {}, pomijam build meeting-bot",
            bot_manifest.display()
        );
        return;
    }

    println!("cargo:rerun-if-changed={}/Cargo.toml", bot_dir.display());
    println!("cargo:rerun-if-changed={}/src", bot_dir.display());
    let face_assets = manifest_dir.parent().unwrap().join("tentaflow-core/www/js");
    for path in [
        "components/tf-face.js",
        "lib/face-speech.js",
        "data/face-data.js",
        "data/face-edges.js",
        "data/doris.js",
    ] {
        println!("cargo:rerun-if-changed={}", face_assets.join(path).display());
    }

    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    let target_dir = cargo_target_dir();
    let bin_name = if cfg!(target_os = "windows") {
        "tentaflow-meeting.exe"
    } else {
        "tentaflow-meeting"
    };
    let dest_bin = target_dir.join(bin_name);

    // Wymus rerun gdy dest_bin znika (np. po `cargo clean` parent crate'u
    // ale child target/ zostal). Bez tego cargo skipowal build.rs na podstawie
    // rerun-if-changed na bot_dir/src - zmiany src nie bylo, wiec build.rs
    // nie odpalal sie i tentaflow-meeting NIE byl kopiowany do
    // tentaflow/target/release/. Skutek: "Failed to start bot: brak binarki
    // tentaflow-meeting obok tentaflow ani w PATH".
    println!("cargo:rerun-if-changed={}", dest_bin.display());
    let mut cmd = Command::new(env!("CARGO"));
    cmd.arg("build")
        .arg("--bin")
        .arg("tentaflow-meeting")
        // Bez `--locked` cargo rozwiazuje zaleznosci od nowa na czystej maszynie
        // (CI), wiec sidecar bral swiezo opublikowana wersje tranzytywnej paczki
        // - jedna taka (tinyvec 1.13.0) nie kompilowala sie w ogole i wywalala
        // caly release. Lock jest w repo i to on decyduje.
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&bot_manifest);
    if profile == "release" {
        cmd.arg("--release");
    }
    // Wycisz CARGO env zarazone przez parent build (RUSTFLAGS, TARGET, itd. moga
    // wymusic re-budowanie wszystkich deps z dziwnymi flagami).
    cmd.env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    // KLUCZOWE: parent ma .cargo/config.toml z `target-dir = "target_shared"`
    // ktore stosuje sie do KAZDEGO wywolania cargo w obrebie repo (sub-cargo
    // tez znajduje ten config przez parent traversal). Bez explicit override
    // nested cargo build probowal zapisac do target_shared/, ale parent
    // cargo trzymal exclusive file lock - deadlock (cargo wisi w 0% CPU).
    // env_remove("CARGO_TARGET_DIR") nie pomaga, bo .cargo/config.toml NIE
    // jest env var. Osobny target-meeting-bot omija wspolna blokade.
    let bot_target = manifest_dir.parent().unwrap().join("target-meeting-bot");
    cmd.env("CARGO_TARGET_DIR", &bot_target);

    // Wyjscie dziecka trzeba przechwycic: przy `status()` idzie ono na stderr
    // build skryptu, ktory cargo pokazuje dopiero gdy sam build skrypt padnie -
    // a ten tylko ostrzega. Bez tego jedynym sladem po nieudanym sidecarze byl
    // brak pliku na etapie pakowania, bez podania przyczyny.
    let output = cmd.output();
    match &output {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            report_command_tail("tentaflow-meeting", &o.stdout, &o.stderr);
            panic!(
                "tentaflow: cargo build tentaflow-meeting nieudane - patrz warningi wyzej. \
                 Binarka jest wymagana (bot spotkan i pakowanie release)."
            );
        }
        Err(e) => {
            panic!("tentaflow: nie udalo sie uruchomic cargo dla tentaflow-meeting: {e}");
        }
    }

    let inner_target = bot_target.join(&profile);
    let src_bin = inner_target.join(bin_name);
    if !src_bin.exists() {
        panic!(
            "tentaflow: tentaflow-meeting zbudowany ale brak {} - sprawdz cargo build output",
            src_bin.display()
        );
    }
    let source_bytes = std::fs::read(&src_bin).unwrap_or_else(|error| {
        panic!("tentaflow: nie można odczytać {}: {error}", src_bin.display())
    });
    let unchanged = std::fs::read(&dest_bin)
        .map(|bytes| bytes == source_bytes)
        .unwrap_or(false);
    if !unchanged {
        if let Err(e) = std::fs::copy(&src_bin, &dest_bin) {
            panic!(
                "tentaflow: copy {} -> {} nieudane: {}",
                src_bin.display(),
                dest_bin.display(),
                e
            );
        }
    }

    println!(
        "cargo:warning=tentaflow: tentaflow-meeting gotowy ({})",
        dest_bin.display()
    );
}

// Mostek CLI agentow (claude-code/codex/grok-build/muse-code) laduje obok
// `tentaflow` w target/<profile>/. services/deploy/managed_cli.rs kopiuje go
// stamtad do cache'u wezla przy instalacji silnika, wiec archiwum release jest
// samowystarczalne: wezel nie potrzebuje ani Rust toolchaina, ani dostepu do
// rejestru crate'ow. Wczesniej mostek byl kompilowany z zrodel, ktore kod
// wbudowuje w binarke, co czynilo instalacje silnika zalezna od srodowiska
// budowania na maszynie docelowej.
//
// Cache target-coding-agent-bridge jest wspoldzielony miedzy profilami glownej
// binarki i ma osobna blokade Cargo - ten sam powod co przy target-meeting-bot.
fn build_coding_agent_bridge() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bridge_dir = manifest_dir
        .parent()
        .expect("tentaflow/.. musi istniec")
        .join("tentaflow-containers/agents/native/coding-agent-bridge");
    let bridge_manifest = bridge_dir.join("Cargo.toml");

    if !bridge_manifest.exists() {
        println!(
            "cargo:warning=tentaflow: brak {}, pomijam build coding-agent-bridge",
            bridge_manifest.display()
        );
        return;
    }

    println!("cargo:rerun-if-changed={}/Cargo.toml", bridge_dir.display());
    println!("cargo:rerun-if-changed={}/src", bridge_dir.display());
    // Mostek kompiluje wspolny sandbox przez #[path] z `agents/native/`, wiec
    // zmiana ktoregokolwiek z tych plikow zmienia binarke. Bez tych wpisow
    // build.rs nie odpalilby sie (zadne z jego zrodel sie nie zmienilo) i obok
    // `tentaflow` zostalaby poprzednia kopia.
    let shared_dir = bridge_dir
        .parent()
        .expect("coding-agent-bridge/.. musi istniec");
    for name in [
        "process_sandbox.rs",
        "macos_supervisor.rs",
        "linux_sandbox_net.rs",
    ] {
        println!("cargo:rerun-if-changed={}", shared_dir.join(name).display());
    }

    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    let bin_name = if cfg!(target_os = "windows") {
        "tentaflow-coding-agent-bridge.exe"
    } else {
        "tentaflow-coding-agent-bridge"
    };
    let dest_bin = cargo_target_dir().join(bin_name);

    // Wymus rerun gdy dest_bin zniknie (cargo clean parenta przy zachowanym
    // dziecku target/): bez tego build.rs nie odpalilby sie na podstawie
    // rerun-if-changed na bridge_dir/src i mostek nie trafilby obok `tentaflow`.
    println!("cargo:rerun-if-changed={}", dest_bin.display());

    let mut cmd = Command::new(env!("CARGO"));
    cmd.arg("build")
        .arg("--bin")
        .arg("tentaflow-coding-agent-bridge")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&bridge_manifest);
    if profile == "release" {
        cmd.arg("--release");
    }
    cmd.env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    let bridge_target = manifest_dir
        .parent()
        .unwrap()
        .join("target-coding-agent-bridge");
    cmd.env("CARGO_TARGET_DIR", &bridge_target);

    let output = cmd.output();
    match &output {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            report_command_tail("tentaflow-coding-agent-bridge", &o.stdout, &o.stderr);
            panic!(
                "tentaflow: cargo build tentaflow-coding-agent-bridge nieudane - patrz warningi \
                 wyzej. Binarka jest wymagana (instalacja silnikow CLI agentow i pakowanie release)."
            );
        }
        Err(e) => {
            panic!(
                "tentaflow: nie udalo sie uruchomic cargo dla tentaflow-coding-agent-bridge: {e}"
            );
        }
    }

    let src_bin = bridge_target.join(&profile).join(bin_name);
    if !src_bin.exists() {
        panic!(
            "tentaflow: tentaflow-coding-agent-bridge zbudowany ale brak {} - sprawdz cargo build output",
            src_bin.display()
        );
    }
    let source_bytes = std::fs::read(&src_bin).unwrap_or_else(|error| {
        panic!(
            "tentaflow: nie można odczytać {}: {error}",
            src_bin.display()
        )
    });
    let unchanged = std::fs::read(&dest_bin)
        .map(|bytes| bytes == source_bytes)
        .unwrap_or(false);
    if !unchanged {
        if let Err(e) = std::fs::copy(&src_bin, &dest_bin) {
            panic!(
                "tentaflow: copy {} -> {} nieudane: {}",
                src_bin.display(),
                dest_bin.display(),
                e
            );
        }
    }

    println!(
        "cargo:warning=tentaflow: tentaflow-coding-agent-bridge gotowy ({})",
        dest_bin.display()
    );
}

// The profile directory (`target/<profile>/`, where the main binary lands) is the
// parent of the `build` directory above OUT_DIR. Counting ancestors breaks with
// the toolchain: Cargo moved OUT_DIR from `build/<crate>-<hash>/out` to
// `build/<crate>/<hash>/out`, and a fixed depth then resolves to `build/` itself,
// leaving a stale library next to the binary.
fn cargo_target_dir() -> PathBuf {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    out_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(|build| build.parent())
        .expect("OUT_DIR has no `build` ancestor")
        .to_path_buf()
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let dest = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &dest)?;
        } else if path.is_symlink() {
            let target = std::fs::read_link(&path)?;
            let _ = std::fs::remove_file(&dest);
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dest)?;
            #[cfg(windows)]
            {
                let _ = target;
                std::fs::copy(&path, &dest)?;
            }
        } else {
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

/// Echoes the last lines a failed command produced as cargo warnings. Without
/// this a build script that merely warns hides the tool's own error message:
/// cargo captures build-script stdio and prints it only when the script fails.
fn report_command_tail(label: &str, stdout: &[u8], stderr: &[u8]) {
    for (stream, bytes) in [("stderr", stderr), ("stdout", stdout)] {
        let text = String::from_utf8_lossy(bytes);
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        for line in lines.iter().rev().take(20).rev() {
            println!("cargo:warning={label} {stream}: {line}");
        }
    }
}
