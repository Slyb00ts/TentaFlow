// =============================================================================
// File: services/deploy/tentaforge_live_tests.rs
// Description: The TentaForge presets on a real machine, over the road the
//              catalog takes: the deploy, the request handle the server seeds
//              for the service, a request through that handle, and the stop.
//              Every test is ignored by default: it needs a GPU the engine
//              serves and the network (the launcher builds the engine from its
//              public repository and the engine fetches a model the machine
//              does not hold yet).
//              TENTAFORGE_LIVE_CONFIG may hold a JSON object of deploy
//              settings for the machine the tests run on, as the wizard
//              would send them: `{"parameters":{"devices":"2"}}` for a native
//              tile (the engine's `--devices 2`),
//              `{"gpu_select_mode":"specific","gpu_ids":[2]}` for a container.
// =============================================================================

use std::collections::HashSet;
use std::sync::Arc;

use crate::services::ports::PortAllocator;
use crate::services_repo::services::DeployMethod;

/// A TentaForge preset deployed the way the catalog deploys it, with the
/// request handle the server seeds for it.
struct LiveTile {
    ports: Arc<PortAllocator>,
    model: String,
    client: Arc<crate::services::backend::BackendClient>,
    // Dropped in this order: the engine is taken down while its home exists.
    running: Running,
    _home: LiveHome,
}

/// A temporary `TENTAFLOW_HOME` for one tile. The variable is the process's,
/// so the tests that set it take turns, and it is put back when the tile goes.
struct LiveHome {
    dir: tempfile::TempDir,
    before: Option<std::ffi::OsString>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl LiveHome {
    fn new() -> Self {
        let turn = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let before = std::env::var_os("TENTAFLOW_HOME");
        std::env::set_var("TENTAFLOW_HOME", dir.path());
        Self {
            dir,
            before,
            _turn: turn,
        }
    }
}

impl Drop for LiveHome {
    fn drop(&mut self) {
        match self.before.take() {
            Some(before) => std::env::set_var("TENTAFLOW_HOME", before),
            None => std::env::remove_var("TENTAFLOW_HOME"),
        }
    }
}

/// A deployed service. A test that fails before its stop must not leave the
/// engine on the card, so a service that was not stopped is taken down here.
struct Running {
    db: crate::db::DbPool,
    service_id: i64,
    stopped: bool,
}

impl Running {
    fn row(&self) -> crate::services_repo::services::ServiceRow {
        let conn = self.db.read().unwrap();
        crate::services_repo::services::get(&conn, self.service_id)
            .unwrap()
            .unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.stopped {
            return;
        }
        let row = self.row();
        if let Some(pid) = row.runtime_pid {
            let _ = std::process::Command::new("kill")
                .arg(pid.to_string())
                .status();
        }
        if let Some(port) = row.runtime_port {
            let _ = std::process::Command::new("docker")
                .args(["rm", "--force"])
                .arg(format!("tentaflow-{}-{port}", row.engine_id))
                .output();
            crate::services::local_bearer::forget(&row.engine_id, port);
        }
    }
}

impl LiveTile {
    async fn deploy(engine_id: &str, preset_id: &str) -> Self {
        Self::deploy_by(DeployMethod::NativeBinary, engine_id, preset_id, |_| {}).await
    }

    /// `before` runs once the temporary home exists, before the deploy.
    async fn deploy_by(
        method: DeployMethod,
        engine_id: &str,
        preset_id: &str,
        before: impl FnOnce(&std::path::Path),
    ) -> Self {
        use crate::services::handles_cache::{BackendHandle, LiveHandlesCache};

        let home = LiveHome::new();
        // The containers tree as an installed node holds it for this engine:
        // its launcher and its image's context, and nothing else of a checkout
        // (an image's build context is the whole tree it is given).
        let containers = home.dir.path().join("containers/tentaflow-containers/llm");
        for part in ["native", "docker"] {
            let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../tentaflow-containers/llm")
                .join(part)
                .join("tentaforge");
            std::fs::create_dir_all(containers.join(part)).unwrap();
            let copied = std::process::Command::new("cp")
                .arg("-rp")
                .arg(&from)
                .arg(containers.join(part))
                .status()
                .unwrap();
            assert!(copied.success(), "{}", from.display());
        }
        before(home.dir.path());

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let cipher = crate::crypto::SettingsCipher::new(&[0u8; 32]);
        let ports = Arc::new(PortAllocator::new((49_930, 49_960), HashSet::new()).unwrap());

        let manifest = crate::services::manifest::registry()
            .by_id(engine_id)
            .expect("the manifest is baked in")
            .clone();
        let mut config = serde_json::json!({ "model_preset_id": preset_id });
        if let Some(machine) = std::env::var_os("TENTAFORGE_LIVE_CONFIG") {
            let machine: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&machine.to_string_lossy())
                    .expect("TENTAFORGE_LIVE_CONFIG is a JSON object");
            config.as_object_mut().unwrap().extend(machine);
        }
        let job = super::create_deploy_job(method, &manifest, &config, &db, "node-live", None, None)
            .expect("deploy job");
        // What the launcher and the engine say goes to the test's output.
        let (log, mut lines) = tokio::sync::broadcast::channel(4096);
        tokio::spawn(async move {
            while let Ok(message) = lines.recv().await {
                if let super::BusMessage::Line(line) = message {
                    println!("DEPLOY {}", line.line);
                }
            }
        });
        let outcome = super::deploy(
            job,
            method,
            &manifest,
            &config,
            &ports,
            &db,
            &cipher,
            Some(log),
        )
        .await
        .expect("the tile deploys");
        let service_id = outcome.endpoint.handle.id;
        let running = Running {
            db: db.clone(),
            service_id,
            stopped: false,
        };

        let info = crate::services::snapshot_builder::build_one(&db, service_id, "node-live")
            .unwrap()
            .expect("the deployed service has a snapshot");
        let creds = crate::services::supervisor::local_service_creds(&db, &cipher, &info);
        assert!(creds.is_some(), "a local engine with a bearer has credentials");
        let handles = LiveHandlesCache::new();
        handles.upsert_service_info(&info, creds).unwrap();
        let Some(BackendHandle::Http(client)) = handles.get("node-live", service_id) else {
            panic!("the tile is served over HTTP");
        };
        Self {
            model: info
                .models
                .first()
                .expect("one served model")
                .model_name
                .clone(),
            ports,
            client,
            running,
            _home: home,
        }
    }

    async fn stop(mut self) {
        let row = self.running.row();
        super::stop(&row, self.ports.clone())
            .await
            .expect("the tile stops");
        self.running.stopped = true;
        assert!(
            crate::services::local_bearer::of_service(&row.engine_id, row.runtime_port).is_none(),
            "a stopped service leaves no bearer behind"
        );
    }

    async fn speak(preset_id: &str, language: &str, text: &str) -> Vec<u8> {
        let tile = Self::deploy("tentaforge-tts", preset_id).await;
        let request: crate::api::openai::types::TTSRequest =
            serde_json::from_value(serde_json::json!({
                "model": tile.model,
                "input": text,
                // A caller's voice names voices of other engines; it is not sent.
                "voice": "alloy",
                "response_format": "wav",
                "language": language,
            }))
            .unwrap();
        let audio = tile.client.audio_speech(&request).await;
        tile.stop().await;
        audio.expect("the voice answers")
    }
}

/// The Qwen tile on a machine with an RDNA4 card: the deploy, a chat through
/// the seeded handle, and the stop. The request carries fields the engine
/// refuses by name, so an answer proves they were dropped.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an AMD RDNA4 card and the network"]
async fn the_tentaforge_tile_deploys_and_answers_a_chat() {
    let tile = LiveTile::deploy("tentaforge", "tentaforge-qwen3-8-27b-mxfp4").await;
    let request: crate::api::openai::types::ChatCompletionRequest =
        serde_json::from_value(serde_json::json!({
            "model": tile.model,
            "messages": [{ "role": "user", "content": "Answer with one word: the capital of France." }],
            "max_tokens": 16,
            "temperature": 0.0,
            "frequency_penalty": 0.5,
            "user": "live-check",
        }))
        .unwrap();
    let answer = tile.client.chat_completion(request).await;
    tile.stop().await;

    let answer = answer.expect("the engine answers through the seeded handle");
    let text = serde_json::to_string(&answer.choices).unwrap();
    println!("LIVE_ANSWER {text}");
    assert!(text.contains("Paris"), "{text}");
}

/// Speech both ways on the engine: the Polish Piper voice and two Supertonic
/// styles read a sentence, and Whisper writes each back. The two styles are
/// one model, so audio that differs proves the preset's voice reached the
/// engine; the audio goes to Whisper as TentaFlow re-encodes it to WAV.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a GPU the engine serves and the network"]
async fn the_tentaforge_voices_speak_and_whisper_writes_them_back() {
    let english = "The quick brown fox jumps over the lazy dog.";
    let polish = "Dzisiaj rano spadł pierwszy śnieg i całe miasto zrobiło się białe.";
    let male = LiveTile::speak("tentaforge-supertonic-3-m1", "en", english).await;
    let female = LiveTile::speak("tentaforge-supertonic-3-f1", "en", english).await;
    assert_ne!(male, female, "two styles of one model speak differently");
    let piper = LiveTile::speak("tentaforge-piper-pl-darkman", "pl", polish).await;

    let whisper = LiveTile::deploy("tentaforge-stt", "tentaforge-whisper-large-v3-turbo").await;
    let mut heard = Vec::new();
    for (voice, language, audio) in [
        ("M1", "en", male),
        ("F1", "en", female),
        ("piper", "pl", piper),
    ] {
        assert_eq!(&audio[..4], b"RIFF", "{voice} answers a WAV file");
        let request = crate::api::openai::types::TranscriptionRequest {
            file: audio.into(),
            filename: "speech.wav".to_string(),
            model: whisper.model.clone(),
            language: Some(language.to_string()),
            prompt: None,
            response_format: Some("json".to_string()),
            temperature: None,
            timestamp_granularities: None,
            no_speech_threshold: None,
            avg_logprob_threshold: None,
            compression_ratio_threshold: None,
            options: Default::default(),
        };
        heard.push((voice, whisper.client.audio_transcription(request).await));
    }
    whisper.stop().await;

    for (voice, text) in heard {
        let text = text.expect("Whisper answers").text.to_lowercase();
        println!("LIVE_HEARD {voice}: {text}");
        let said = if voice == "piper" {
            text.contains("pierwszy śnieg") && text.contains("całe miasto")
        } else {
            text.contains("quick brown fox") && text.contains("lazy dog")
        };
        assert!(said, "{voice}: {text}");
    }
}

/// Embeddings and reranking on the engine, through the handles the server
/// seeds: a sentence lies nearer its paraphrase than an unrelated one, and
/// the document that answers a question is ranked first.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a GPU the engine serves and the network"]
async fn the_tentaforge_encoders_embed_and_rerank() {
    let embed = LiveTile::deploy("tentaforge-embed", "tentaforge-nemotron-embed-1b-q8").await;
    let request: crate::api::openai::types::EmbeddingRequest =
        serde_json::from_value(serde_json::json!({
            "model": embed.model,
            "input": [
                "A cat sleeps on the warm windowsill.",
                "A kitten is napping in the sun by the window.",
                "The central bank raised interest rates by half a point.",
            ],
            "user": "live-check",
        }))
        .unwrap();
    let vectors = embed.client.embeddings_request(request).await;
    embed.stop().await;
    let vectors = vectors.expect("the engine embeds").data;
    assert_eq!(vectors.len(), 3);
    let cosine = |a: &[f32], b: &[f32]| {
        let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
        dot / (norm(a) * norm(b))
    };
    let near = cosine(&vectors[0].embedding, &vectors[1].embedding);
    let far = cosine(&vectors[0].embedding, &vectors[2].embedding);
    println!(
        "LIVE_EMBED dim={} near={near:.3} far={far:.3}",
        vectors[0].embedding.len()
    );
    assert!(near > far + 0.1, "near {near}, far {far}");

    let rerank = LiveTile::deploy("tentaforge-rerank", "tentaforge-qwen3-reranker-0-6b-q8").await;
    let ranked = rerank.client.rerank_request(capital_question(&rerank.model)).await;
    rerank.stop().await;
    assert_paris_is_ranked_first("LIVE_RERANK", ranked);
}

/// The engine's image on a machine with an RDNA4 card: the container is given
/// the card as its driver's device nodes and answers through the bearer
/// mounted into it. A model this machine already holds is copied into the
/// container's models directory, so nothing is fetched but the engine's
/// source.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker, an AMD RDNA4 card and the network"]
async fn the_tentaforge_image_reranks_on_the_card() {
    const MODEL: &str = "qwen3-reranker-0.6b-q8";
    let held = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".cache"))
        })
        .map(|cache| cache.join("tentaforge/models").join(MODEL));
    let mut volume = None;
    let tile = LiveTile::deploy_by(
        DeployMethod::Docker,
        "tentaforge-rerank",
        "tentaforge-qwen3-reranker-0-6b-q8",
        |home| {
            let models = home.join("models");
            let into = models.join("tentaforge/models");
            std::fs::create_dir_all(&into).unwrap();
            if let Some(held) = held.filter(|held| held.is_dir()) {
                let copied = std::process::Command::new("cp")
                    .arg("-r")
                    .arg(&held)
                    .arg(into.join(MODEL))
                    .status()
                    .unwrap();
                assert!(copied.success());
            }
            volume = Some(models);
        },
    )
    .await;
    let ranked = tile.client.rerank_request(capital_question(&tile.model)).await;
    tile.stop().await;
    // The container writes beside the model as its own user; only a container
    // removes that.
    let volume = volume.expect("the volume was prepared");
    let _ = std::process::Command::new("docker")
        .args(["run", "--rm", "-v"])
        .arg(format!("{}:/data/models", volume.display()))
        .args(["ubuntu:24.04", "rm", "-rf", "/data/models/tentaforge"])
        .status();
    assert_paris_is_ranked_first("LIVE_DOCKER_RERANK", ranked);
}

/// A stand-in for a built engine: a home whose `tenta` prints its words and
/// whose `git` and `cargo` (first on the PATH) record that they were called.
#[cfg(target_os = "linux")]
struct BuiltEngine {
    home: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl BuiltEngine {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let script = |path: std::path::PathBuf, body: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let called = home.path().join("called");
        std::fs::create_dir_all(home.path().join("engine/src/.git")).unwrap();
        std::fs::write(home.path().join("engine/built-commit"), "built\n").unwrap();
        script(
            home.path().join("engine/src/runtime/target/release/tenta"),
            "echo \"SERVED $*\"",
        );
        // `git` fails unless the test says the source can be fetched, and then
        // names a commit that is not the built one; `cargo` records where it
        // was run and with which words.
        script(
            home.path().join("bin/git"),
            &format!(
                "echo git >> '{0}'\n[ -n \"$SOURCE_MOVED\" ] || exit 1\n\
                 case \"$*\" in *rev-parse*) echo moved ;; esac",
                called.display()
            ),
        );
        script(
            home.path().join("bin/cargo"),
            &format!("echo \"cargo in $(pwd): $*\" >> '{}'", called.display()),
        );
        Self { home }
    }

    /// Runs the launcher with `env` added; what it printed and the tools it called.
    fn start(&self, env: &[(&str, &std::path::Path)]) -> (String, String) {
        let launcher = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tentaflow-containers/llm/native/tentaforge/server");
        let path = format!(
            "{}:{}",
            self.home.path().join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut command = std::process::Command::new(launcher);
        command
            .env_remove(super::DEPLOY_ENV)
            .env_remove("TENTAFORGE_DEPLOY_DONE")
            .env_remove("TENTAFLOW_CREDENTIAL_FILE")
            .env("PATH", path)
            .env("TENTAFORGE_HOME", self.home.path().join("engine"))
            .env("PORT", "1")
            .env("MODEL", "a-model");
        for (name, value) in env {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        let called = self.home.path().join("called");
        let tools = std::fs::read_to_string(&called).unwrap_or_default();
        let _ = std::fs::remove_file(called);
        (String::from_utf8_lossy(&output.stdout).into_owned(), tools)
    }
}

/// **Only a deploy fetches and builds.** A service started again (a restart, a
/// boot, a health respawn) runs the engine its deploy built and calls neither
/// git nor the compiler; a deploy asks for the newest source; and a container,
/// which keeps a deploy's environment for its whole life, asks once.
#[cfg(target_os = "linux")]
#[test]
fn the_launcher_fetches_and_builds_at_a_deploy_alone() {
    let engine = BuiltEngine::new();
    let one = std::path::Path::new("1");

    let (served, tools) = engine.start(&[]);
    assert!(served.contains("SERVED --model a-model=a-model serve"), "{served}");
    assert_eq!(tools, "", "a restart fetched or built");

    let (served, tools) = engine.start(&[(super::DEPLOY_ENV, one)]);
    assert!(served.contains("SERVED "), "{served}");
    assert_eq!(tools, "git\n", "a deploy asks for the newest source");

    let done = engine.home.path().join("deploy-done");
    let container = [
        (super::DEPLOY_ENV, one),
        ("TENTAFORGE_DEPLOY_DONE", done.as_path()),
    ];
    let (_, tools) = engine.start(&container);
    assert_eq!(tools, "git\n", "a container's first start is its deploy");
    let (served, tools) = engine.start(&container);
    assert!(served.contains("SERVED "), "{served}");
    assert_eq!(tools, "", "a container's restart fetched or built");

    // A deploy that finds the source moved builds in the engine's own tree and
    // into it, whatever directory (and whatever cargo configuration above it)
    // the launcher was started from.
    let tree = engine.home.path().join("engine/src/runtime");
    let (served, tools) = engine.start(&[(super::DEPLOY_ENV, one), ("SOURCE_MOVED", one)]);
    assert!(served.contains("SERVED "), "{served}");
    let built = format!(
        "cargo in {0}: build --release --locked -p tenta --target-dir {0}/target\n",
        tree.display()
    );
    assert!(tools.ends_with(&built), "{tools}");
    assert_eq!(
        std::fs::read_to_string(engine.home.path().join("engine/built-commit")).unwrap(),
        "moved\n"
    );
}

fn capital_question(model: &str) -> crate::api::openai::types::RerankRequest {
    serde_json::from_value(serde_json::json!({
        "model": model,
        "query": "What is the capital of France?",
        "documents": [
            "The Great Barrier Reef lies off the coast of Queensland.",
            "Paris is the capital and largest city of France.",
            "Rust is a systems programming language.",
        ],
    }))
    .unwrap()
}

fn assert_paris_is_ranked_first(
    label: &str,
    ranked: crate::error::Result<crate::api::openai::types::RerankResponse>,
) {
    let ranked = ranked.expect("the engine reranks").results;
    println!("{label} {ranked:?}");
    let best = ranked
        .iter()
        .max_by(|a, b| a.relevance_score.total_cmp(&b.relevance_score))
        .expect("three results");
    assert_eq!(best.index, 1);
}
