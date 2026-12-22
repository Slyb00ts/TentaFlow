// =============================================================================
// Plik: tests.rs
// Opis: Testy jednostkowe modulu service manifest - parsowanie TOML,
//       walidacja semantyczna 4 regul, ManifestRegistry oraz integracja
//       z embedowanym manifestem (15 silnikow).
// =============================================================================

#![cfg(test)]

use super::types::*;
use super::validate::{validate_engine, ValidationError};

// =============================================================================
// GRUPA E: Faktyczne dane z embedowanego REGISTRY (15 silnikow)
// =============================================================================

/// E2: Wszystkie zaladowane manifesty przechodza walidacje semantyczna
/// (bez sprawdzania sciezek na dysku - runtime nie ma dostepu do FS).
#[test]
fn all_loaded_manifests_pass_validation() {
    let reg = super::registry::registry();
    let mut failures: Vec<(String, Vec<ValidationError>)> = Vec::new();
    for manifest in reg.engines() {
        if let Err(errs) = validate_engine(manifest, None) {
            failures.push((manifest.engine.id.clone(), errs));
        }
    }
    assert!(failures.is_empty(), "Manifesty z bledami: {failures:?}");
}

/// E3: Wszystkie engine.id sa unikalne (uniqueness sprawdzana przez build.rs,
/// ale potwierdzamy dla pewnosci).
#[test]
fn loaded_manifest_engine_ids_unique() {
    let reg = super::registry::registry();
    let ids: Vec<&str> = reg.engines().iter().map(|m| m.engine.id.as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), ids.len(), "Duplikaty engine.id wsrod {ids:?}");
}

/// A managed CLI runs a vendor binary inside a process sandbox, and only macOS
/// and Linux have a backend for one. Declaring any other platform offers the
/// engine in the catalog of a node that can only refuse it.
///
/// This is also the catalog test of the slim edition: these four entries are the
/// one thing `build.rs` keeps on top of the slim rule (they are `category =
/// "agents"` with `runtime = "managed-cli"`, and a CLI agent is not a local
/// inference engine). A slim build that dropped them would leave the `agents`
/// category empty and management of agent accounts with nothing to show, so the
/// count below must hold in BOTH editions instead of only the full one.
#[test]
fn managed_cli_engines_declare_only_platforms_with_a_sandbox() {
    let reg = super::registry::registry();
    let mut agents = Vec::new();
    for manifest in reg.engines() {
        let Some(native) = manifest.deploy.native.as_ref() else {
            continue;
        };
        if native.runtime != NativeRuntime::ManagedCli {
            continue;
        }
        for platform in &native.platforms {
            assert!(
                matches!(platform, TargetOs::Linux | TargetOs::Macos),
                "{} declares {platform:?}, which has no process sandbox",
                manifest.engine.id
            );
        }
        // The exception is narrow: it is the CATEGORY that survives slim, not
        // "any managed CLI". An engine moved out of `agents` loses its place in
        // the slim catalog silently, so name the category here.
        assert_eq!(
            manifest.engine.category,
            Category::Agents,
            "{} is a managed CLI outside the agents category, which the slim \
             catalog filter does not keep",
            manifest.engine.id
        );
        agents.push(manifest.engine.id.as_str());
    }
    agents.sort_unstable();
    assert_eq!(
        agents,
        ["claude-code", "codex", "grok-build", "muse-code"],
        "the managed CLI engines are not in the registry"
    );
}

/// The router offers a picture only to a model that declares `image`. A vision
/// preset without the declaration deploys and answers text, and then every
/// request with a picture ends as "Model not found".
#[test]
fn vllm_vision_presets_declare_image_input() {
    let reg = super::registry::registry();
    let takes_images = |engine: &str, preset: &str| {
        let manifest = reg.by_id(engine).expect(engine);
        let preset = manifest
            .model_presets
            .iter()
            .find(|p| p.id == preset)
            .unwrap_or_else(|| panic!("{engine} has no preset {preset}"));
        manifest
            .engine
            .effective_input_modalities(Some(preset))
            .iter()
            .any(|m| m == "image")
    };
    for preset in [
        "qwen3-5-0-8b",
        "gemma-4-31b-it-nvfp4",
        "gemma-4-12b-it-nvfp4",
        "nemotron-3-nano-omni-30b-a3b-reasoning",
        "nemotron-nano-12b-v2-vl",
    ] {
        assert!(takes_images("vllm", preset), "{preset}");
    }
    assert!(!takes_images("vllm", "nemotron-3-super-120b-a12b"));
}
