// =============================================================================
// File: services/deploy/tentaforge_live_tests.rs
// Description: The TentaForge presets on a real machine, over the road the
//              catalog takes: the deploy, the request handle the server seeds
//              for the service, a request through that handle, and the stop.
//              Every test is ignored by default: it needs a GPU the engine
//              serves and the network (the launcher builds the engine from its
//              public repository and the engine fetches a model the node's
//              models root does not hold yet).
//              A tile's models root is a fresh directory, so its deploy
//              fetches what it serves; TENTAFORGE_LIVE_MODELS names a
//              directory that outlives the tests instead (a machine's models
//              root: fetched once, served from there after).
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

/// A temporary `TENTAFLOW_HOME` for one tile, and the node's models root:
/// the one the test names, else the machine's (`TENTAFORGE_LIVE_MODELS`), else
/// the home's own, which is empty. The variable and the root are the
/// process's, so the tests that set them take turns, and both are put back
/// when the tile goes.
struct LiveHome {
    dir: tempfile::TempDir,
    before: Option<std::ffi::OsString>,
    models_before: Option<std::path::PathBuf>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl LiveHome {
    fn new(models: Option<&std::path::Path>) -> Self {
        use crate::paths::StorageCategory::Models;
        let turn = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let before = std::env::var_os("TENTAFLOW_HOME");
        std::env::set_var("TENTAFLOW_HOME", dir.path());
        let models_before = crate::paths::category_override(Models);
        let models = models
            .map(std::path::Path::to_path_buf)
            .or_else(|| std::env::var_os("TENTAFORGE_LIVE_MODELS").map(Into::into));
        crate::paths::set_category_override(
            Models,
            models.map(|root| root.to_string_lossy().into_owned()),
        );
        Self {
            dir,
            before,
            models_before,
            _turn: turn,
        }
    }
}

impl Drop for LiveHome {
    fn drop(&mut self) {
        crate::paths::set_category_override(
            crate::paths::StorageCategory::Models,
            self.models_before
                .take()
                .map(|root| root.to_string_lossy().into_owned()),
        );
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
        Self::deploy_by(
            DeployMethod::NativeBinary,
            engine_id,
            preset_id,
            None,
            serde_json::json!({}),
        )
        .await
    }

    /// `models` names the node's models root where the test keeps one itself;
    /// `settings` are deploy settings the test itself decides, over the
    /// machine's.
    async fn deploy_by(
        method: DeployMethod,
        engine_id: &str,
        preset_id: &str,
        models: Option<&std::path::Path>,
        settings: serde_json::Value,
    ) -> Self {
        use crate::services::handles_cache::{BackendHandle, LiveHandlesCache};

        let home = LiveHome::new(models);
        // The containers tree as an installed node holds it for this engine:
        // the TentaForge launcher, the context of the engine's image, and
        // nothing else of a checkout (an image's build context is the whole
        // tree it is given).
        let checkout =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tentaflow-containers");
        let containers = home.dir.path().join("containers/tentaflow-containers");
        let mut parts = vec![
            "llm/native/tentaforge".to_string(),
            "llm/docker/tentaforge".to_string(),
        ];
        let image = crate::services::manifest::registry()
            .by_id(engine_id)
            .and_then(|manifest| manifest.deploy.docker.as_ref())
            .and_then(|docker| docker.context_path.clone());
        if let Some(context) = image.filter(|context| !parts.contains(context)) {
            parts.push(context);
        }
        for part in parts {
            let to = containers.join(&part);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            let copied = std::process::Command::new("cp")
                .arg("-rp")
                .arg(checkout.join(&part))
                .arg(to.parent().unwrap())
                .status()
                .unwrap();
            assert!(copied.success(), "{part}");
        }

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
        if let serde_json::Value::Object(settings) = settings {
            config.as_object_mut().unwrap().extend(settings);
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
        assert!(
            creds.is_some() || !engine_id.starts_with("tentaforge"),
            "a local engine with a bearer has credentials"
        );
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
        let none = serde_json::json!({});
        Self::speak_by(DeployMethod::NativeBinary, preset_id, language, text, None, none).await
    }

    async fn speak_by(
        method: DeployMethod,
        preset_id: &str,
        language: &str,
        text: &str,
        models: Option<&std::path::Path>,
        settings: serde_json::Value,
    ) -> Vec<u8> {
        let tile = Self::deploy_by(method, "tentaforge-tts", preset_id, models, settings).await;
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

/// What a tile's Whisper heard in a WAV file.
async fn heard_by(tile: &LiveTile, audio: Vec<u8>, language: &str) -> String {
    let request = crate::api::openai::types::TranscriptionRequest {
        file: audio.into(),
        filename: "speech.wav".to_string(),
        model: tile.model.clone(),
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
    tile.client
        .audio_transcription(request)
        .await
        .expect("Whisper answers")
        .text
        .to_lowercase()
}

/// **One Whisper file for two engines.** whisper.cpp's container serves the
/// GGML file TentaFlow fetched into the node's hub cache, and the TentaForge
/// tile deployed after it takes that file instead of fetching one: the
/// engine's name of it and the cache's are one inode.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker with an NVIDIA card, a GPU the engine serves and the network"]
async fn whisper_cpp_in_a_container_and_the_tentaforge_tile_serve_one_file() {
    use std::os::unix::fs::MetadataExt;
    let models = tempfile::tempdir().unwrap();
    let root = Some(models.path());
    let none = || serde_json::json!({});
    let polish = "Dzisiaj rano spadł pierwszy śnieg i całe miasto zrobiło się białe.";
    let native = DeployMethod::NativeBinary;
    let speech =
        LiveTile::speak_by(native, "tentaforge-piper-pl-darkman", "pl", polish, root, none()).await;

    let container =
        LiveTile::deploy_by(DeployMethod::Docker, "whisper", "whisper-large-v3-turbo", root, none())
            .await;
    let in_the_container = heard_by(&container, speech.clone(), "pl").await;
    container.stop().await;
    println!("LIVE_ONE_WHISPER container: {in_the_container}");

    let snapshots = models
        .path()
        .join("models--ggerganov--whisper.cpp/snapshots");
    let commit = std::fs::read_dir(&snapshots)
        .expect("TentaFlow fetched the file into the hub's layout")
        .next()
        .unwrap()
        .unwrap()
        .path();
    let cached = std::fs::metadata(commit.join("ggml-large-v3-turbo.bin")).unwrap();
    assert_eq!(cached.uid(), std::fs::metadata(models.path()).unwrap().uid());

    let tile = LiveTile::deploy_by(
        native,
        "tentaforge-stt",
        "tentaforge-whisper-large-v3-turbo",
        root,
        none(),
    )
    .await;
    let on_the_tile = heard_by(&tile, speech, "pl").await;
    tile.stop().await;
    println!("LIVE_ONE_WHISPER tile: {on_the_tile}");

    let engines = std::fs::metadata(
        models
            .path()
            .join("tentaforge/models/whisper-large-v3-turbo/ggml-large-v3-turbo.bin"),
    )
    .expect("the engine holds the file under its own name");
    assert_eq!(engines.ino(), cached.ino(), "one file, two names");
    for text in [in_the_container, on_the_tile] {
        assert!(
            text.contains("pierwszy śnieg") && text.contains("całe miasto"),
            "{text}"
        );
    }
}

/// **llama.cpp's container serves the GGUF of the node's hub cache.** The
/// Core fetches the quantization the preset names and the container is handed
/// its mounted path; it answers a chat, and the file is the models root's
/// owner's.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker with an NVIDIA card and the network"]
async fn llama_cpp_in_a_container_serves_the_gguf_of_the_hub_cache() {
    use std::os::unix::fs::MetadataExt;
    let models = tempfile::tempdir().unwrap();
    let tile = LiveTile::deploy_by(
        DeployMethod::Docker,
        "llama-cpp",
        "qwen3-5-0-8b-q4",
        Some(models.path()),
        serde_json::json!({}),
    )
    .await;
    let request: crate::api::openai::types::ChatCompletionRequest =
        serde_json::from_value(serde_json::json!({
            "model": tile.model,
            "messages": [{ "role": "user", "content": "Answer with one word: the capital of France." }],
            "max_tokens": 64,
            "temperature": 0.0,
        }))
        .unwrap();
    let answer = tile.client.chat_completion(request).await;
    tile.stop().await;

    let answer = answer.expect("llama.cpp answers");
    let text = serde_json::to_string(&answer.choices).unwrap();
    println!("LIVE_LLAMA_CPP {text}");
    assert!(text.contains("Paris"), "{text}");

    let snapshots = models
        .path()
        .join("models--unsloth--Qwen3.5-0.8B-GGUF/snapshots");
    let commit = std::fs::read_dir(&snapshots)
        .expect("the Core fetched the GGUF into the hub's layout")
        .next()
        .unwrap()
        .unwrap()
        .path();
    let ggufs: Vec<std::path::PathBuf> = std::fs::read_dir(&commit)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "gguf"))
        .collect();
    println!("LIVE_LLAMA_CPP_FILE {}", ggufs[0].display());
    assert_eq!(ggufs.len(), 1, "one quantization");
    assert_eq!(
        std::fs::metadata(&ggufs[0]).unwrap().uid(),
        std::fs::metadata(models.path()).unwrap().uid()
    );
}

/// The one snapshot of a repository under a models root, and that the file
/// named in it is the root's owner's.
#[cfg(target_os = "linux")]
fn the_owners_file_in_the_hub_cache(
    models: &std::path::Path,
    repository: &str,
    file: &str,
) -> std::path::PathBuf {
    use std::os::unix::fs::MetadataExt;
    let snapshots = models.join(repository).join("snapshots");
    let commit = std::fs::read_dir(&snapshots)
        .unwrap_or_else(|missing| panic!("{}: {missing}", snapshots.display()))
        .next()
        .unwrap()
        .unwrap()
        .path();
    let held = commit.join(file);
    assert_eq!(
        std::fs::metadata(&held).unwrap().uid(),
        std::fs::metadata(models).unwrap().uid(),
        "{}",
        held.display()
    );
    held
}

/// **XTTS speaks from the node's hub cache.** Its server fetches the model's
/// files through the hub's own library into the models root before it answers
/// on its port, where a recreated container and the native road find them.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the network"]
async fn xtts_in_a_container_speaks_from_the_hub_cache() {
    let models = tempfile::tempdir().unwrap();
    let tile = LiveTile::deploy_by(
        DeployMethod::Docker,
        "xtts",
        "xtts-v2",
        Some(models.path()),
        serde_json::json!({}),
    )
    .await;
    // The files are there once the tile is ready, before any request.
    let held =
        the_owners_file_in_the_hub_cache(models.path(), "models--coqui--XTTS-v2", "model.pth");
    let request: crate::api::openai::types::TTSRequest =
        serde_json::from_value(serde_json::json!({
            "model": tile.model,
            "input": "The quick brown fox jumps over the lazy dog.",
            "voice": "alloy",
            "response_format": "wav",
            "language": "en",
        }))
        .unwrap();
    let audio = tile.client.audio_speech(&request).await;
    tile.stop().await;

    let audio = audio.expect("XTTS answers");
    println!("LIVE_XTTS {} bytes of audio", audio.len());
    println!("LIVE_XTTS_FILE {}", held.display());
    assert!(audio.starts_with(b"RIFF") && audio.len() > 40_000);
}

/// **ComfyUI lists the checkpoint of the node's hub cache.** The Core fetches
/// the preset's file and the container names it in ComfyUI's own directory.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker with an NVIDIA card and the network"]
async fn comfyui_in_a_container_lists_the_checkpoint_of_the_hub_cache() {
    let models = tempfile::tempdir().unwrap();
    let tile = LiveTile::deploy_by(
        DeployMethod::Docker,
        "comfyui",
        "sd-1-5",
        Some(models.path()),
        serde_json::json!({}),
    )
    .await;
    let asked = reqwest::Client::new()
        .get(format!("{}/object_info/CheckpointLoaderSimple", tile.client.url()))
        .send()
        .await;
    let listed = match asked {
        Ok(response) => response.text().await,
        Err(refused) => Err(refused),
    };
    tile.stop().await;

    let file = "v1-5-pruned-emaonly-fp16.safetensors";
    let listed = listed.expect("ComfyUI answers");
    assert!(listed.contains(file), "{listed}");
    let held = the_owners_file_in_the_hub_cache(
        models.path(),
        "models--Comfy-Org--stable-diffusion-v1-5-archive",
        file,
    );
    println!("LIVE_COMFYUI_FILE {}", held.display());
    assert!(!models.path().join("image-gen").exists());
}

/// **An Ollama tile has its model when it is ready, and keeps it.** Ollama's
/// models come from Ollama's registry, so they lie in Ollama's store under
/// the node's models root, the models root's owner's, and a second container
/// on the same root pulls nothing.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the network"]
async fn an_ollama_tile_pulls_its_model_into_the_models_root_once() {
    use std::os::unix::fs::MetadataExt;
    let models = tempfile::tempdir().unwrap();
    let store = models.path().join("ollama");
    let mut answers = Vec::new();
    let mut pulled = Vec::new();
    for _ in 0..2 {
        let tile = LiveTile::deploy_by(
            DeployMethod::Docker,
            "ollama",
            "qwen3-5-0-8b",
            Some(models.path()),
            serde_json::json!({}),
        )
        .await;
        // Ollama's own API, asked at the tile's address for the model by
        // the name Ollama's registry gives it (the preset's `repo`).
        let asked = reqwest::Client::new()
            .post(format!("{}/api/chat", tile.client.url()))
            .json(&serde_json::json!({
                "model": "qwen3.5:0.8b",
                "messages": [{
                    "role": "user",
                    "content": "Answer with one word: the capital of France."
                }],
                "stream": false,
                "options": { "temperature": 0.0 },
            }))
            .send()
            .await;
        let answer = match asked {
            Ok(response) => response.text().await,
            Err(refused) => Err(refused),
        };
        tile.stop().await;
        answers.push(answer.expect("Ollama answers"));
        // A pull writes the model's manifest again, whatever it finds of the
        // blobs, so the store's files and their times tell a second pull.
        let mut written = Vec::new();
        let mut open = vec![store.clone()];
        while let Some(directory) = open.pop() {
            let entries = std::fs::read_dir(&directory);
            for entry in entries.expect("Ollama's store is under the models root").flatten() {
                let about = entry.metadata().unwrap();
                if about.is_dir() {
                    open.push(entry.path());
                } else {
                    written.push((entry.path(), about.modified().unwrap()));
                }
            }
        }
        pulled.push(written);
    }
    println!("LIVE_OLLAMA {}", answers[0]);
    assert!(answers.iter().all(|text| text.contains("Paris")), "{answers:?}");
    assert!(pulled[0].iter().any(|(path, _)| path.starts_with(store.join("manifests"))));
    pulled.iter_mut().for_each(|written| written.sort());
    assert_eq!(pulled[0], pulled[1], "the second container pulled nothing");
    let owner = std::fs::metadata(models.path()).unwrap().uid();
    for entry in std::fs::read_dir(store.join("blobs")).unwrap().flatten() {
        assert_eq!(entry.metadata().unwrap().uid(), owner, "{:?}", entry.path());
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

/// The engine's image on a machine with a card the engine serves: the
/// container is given the card (an AMD card as its driver's device nodes, an
/// NVIDIA card through `--gpus`), fetches the model its models root lacks and
/// answers through the bearer mounted into it.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker, a GPU the engine serves and the network"]
async fn the_tentaforge_image_reranks_on_the_card() {
    let tile = LiveTile::deploy_by(
        DeployMethod::Docker,
        "tentaforge-rerank",
        "tentaforge-qwen3-reranker-0-6b-q8",
        None,
        serde_json::json!({}),
    )
    .await;
    let ranked = tile.client.rerank_request(capital_question(&tile.model)).await;
    tile.stop().await;
    assert_paris_is_ranked_first("LIVE_DOCKER_RERANK", ranked);
}

/// **A tile fetches what it serves, into the node's one models root, and both
/// roads serve that copy.** Over an empty models root the engine's container
/// fetches the Polish voice and speaks; the files lie under
/// `<models root>/tentaforge` and belong to the root's owner, not to the
/// container's root, and they are left in the node's Hugging Face cache for
/// the other engines; the native tile then speaks from the same files and
/// fetches nothing. The root starts with a `tentaforge` directory that root
/// owns and nobody else enters, as a container that ran as root left it. The
/// voice runs on the CPU, so no card is needed.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the network"]
async fn a_container_fetches_a_voice_and_the_native_tile_speaks_from_the_same_files() {
    use std::os::unix::fs::MetadataExt;

    const PRESET: &str = "tentaforge-piper-pl-darkman";
    let polish = "Dzisiaj rano spadł pierwszy śnieg i całe miasto zrobiło się białe.";
    let models = tempfile::tempdir().unwrap();
    let root = Some(models.path());
    let left_by_root = std::process::Command::new("docker")
        .args(["run", "--rm", "-v"])
        .arg(format!("{}:/data/models", models.path().display()))
        .args(["ubuntu:24.04", "install", "-d", "-m", "0700"])
        .arg("/data/models/tentaforge/models")
        .status()
        .unwrap();
    assert!(left_by_root.success());
    assert_ne!(
        std::fs::metadata(models.path().join("tentaforge")).unwrap().uid(),
        std::fs::metadata(models.path()).unwrap().uid(),
        "the test's own user is not root"
    );

    // The voice runs on the CPU: its container is given no card.
    let no_card = serde_json::json!({ "gpu_select_mode": "none" });
    let from_the_container =
        LiveTile::speak_by(DeployMethod::Docker, PRESET, "pl", polish, root, no_card).await;
    assert_eq!(&from_the_container[..4], b"RIFF");
    let fetched = models
        .path()
        .join("tentaforge/models/piper-pl_pl-darkman-medium/.tenta-verified");
    let after_the_container = std::fs::metadata(&fetched)
        .expect("the container fetched the voice into the node's models root");
    assert_eq!(
        after_the_container.uid(),
        std::fs::metadata(models.path()).unwrap().uid(),
        "the container's engine writes as the owner of the models root"
    );
    // The same bytes are in the node's Hugging Face cache, where the other
    // engines look: one file under two names, not a second copy.
    let voice = "pl/pl_PL/darkman/medium/pl_PL-darkman-medium.onnx";
    let snapshots = models.path().join("models--rhasspy--piper-voices/snapshots");
    let commit = std::fs::read_dir(&snapshots)
        .expect("the engine left the voice in the node's hub cache")
        .next()
        .expect("one commit")
        .unwrap()
        .path();
    assert_eq!(
        std::fs::metadata(commit.join(voice)).unwrap().ino(),
        std::fs::metadata(
            models.path().join("tentaforge/models/piper-pl_pl-darkman-medium").join(voice)
        )
        .unwrap()
        .ino(),
        "the hub cache holds the engine's file itself"
    );

    let from_the_node =
        LiveTile::speak_by(DeployMethod::NativeBinary, PRESET, "pl", polish, root, serde_json::json!({}))
            .await;
    assert_eq!(&from_the_node[..4], b"RIFF");
    let after_the_node = std::fs::metadata(&fetched).unwrap();
    assert_eq!(
        (after_the_node.ino(), after_the_node.mtime(), after_the_node.mtime_nsec()),
        (
            after_the_container.ino(),
            after_the_container.mtime(),
            after_the_container.mtime_nsec()
        ),
        "the native tile fetched the voice again"
    );
    println!(
        "LIVE_SHARED_VOICE container={}B node={}B",
        from_the_container.len(),
        from_the_node.len()
    );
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
            "echo \"SERVED $*\"\n[ \"$1\" = --version ] || echo \"CACHE ${XDG_CACHE_HOME:-none}\"\n\
             [ \"$1\" = --version ] || echo \"HUB ${HF_HUB_CACHE:-none} ${HUGGINGFACE_HUB_CACHE:-none} ${HF_HOME:-none}\"",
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

    /// Runs the launcher as TentaFlow starts it, with `env` added; what it
    /// printed and the tools it called.
    fn start(&self, env: &[(&str, &std::path::Path)]) -> (String, String) {
        self.start_without(&[], env)
    }

    /// The same start with the named variables of TentaFlow's left out.
    fn start_without(
        &self,
        left_out: &[&str],
        env: &[(&str, &std::path::Path)],
    ) -> (String, String) {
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
            .env_remove("HF_HOME")
            .env_remove("HF_HUB_CACHE")
            .env_remove("HUGGINGFACE_HUB_CACHE")
            .env_remove("XDG_CACHE_HOME")
            .env("PATH", path)
            .env("HOME", self.home.path().join("user"))
            .env(super::ENGINE_HOME_ENV, self.home.path().join("engine"))
            .env("HF_HOME", self.home.path().join("models"))
            .env("PORT", "1")
            .env("MODEL", "a-model");
        for (name, value) in env {
            command.env(name, value);
        }
        for name in left_out {
            command.env_remove(name);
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

/// **The engine's models lie under the node's shared models root**, the one
/// TentaFlow names for every engine (`HF_HOME`: the host's path natively, the
/// mounted path in a container), and the hub's cache variables reach the
/// engine as TentaFlow set them.
#[cfg(target_os = "linux")]
#[test]
fn the_launcher_keeps_the_engines_models_under_the_shared_root() {
    let engine = BuiltEngine::new();
    // A node's first engine may come before anything made the root.
    let shared = engine.home.path().join("models");

    let (served, _) = engine.start(&[
        ("HF_HOME", shared.as_path()),
        ("HF_HUB_CACHE", shared.as_path()),
        ("HUGGINGFACE_HUB_CACHE", shared.as_path()),
    ]);
    assert!(served.contains(&format!("CACHE {}\n", shared.display())), "{served}");
    assert!(served.contains(&format!("HUB {0} {0} {0}\n", shared.display())), "{served}");
    assert!(shared.is_dir(), "the launcher makes a models root that is not there yet");
}

/// **The launcher picks no directory by itself.** Its engine's build and its
/// models lie in the two directories TentaFlow names, both directories of the
/// node's settings; started without either it refuses and serves nothing,
/// and it never writes in the user's home.
#[cfg(target_os = "linux")]
#[test]
fn the_launcher_writes_in_the_named_directories_alone() {
    let engine = BuiltEngine::new();
    let user = engine.home.path().join("user");
    std::fs::create_dir_all(&user).unwrap();

    let (served, _) = engine.start_without(&[super::ENGINE_HOME_ENV], &[]);
    assert!(served.contains("TENTAFLOW_ENGINE_HOME is not set"), "{served}");
    assert!(!served.contains("SERVED "), "{served}");

    let (served, _) = engine.start_without(&["HF_HOME"], &[]);
    assert!(served.contains("HF_HOME is not set"), "{served}");
    assert!(!served.contains("SERVED "), "{served}");

    let (served, _) = engine.start(&[(super::DEPLOY_ENV, std::path::Path::new("1"))]);
    assert!(served.contains(&format!("CACHE {}\n", engine.home.path().join("models").display())));
    assert_eq!(std::fs::read_dir(&user).unwrap().count(), 0, "the user's home is written");

    // The other launcher that builds its engine keeps the same two names.
    let ds4 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tentaflow-containers/llm/native/ds4/server");
    for left_out in [super::ENGINE_HOME_ENV, "HF_HOME"] {
        let output = std::process::Command::new(&ds4)
            .env("HOME", &user)
            .env(super::ENGINE_HOME_ENV, engine.home.path().join("ds4"))
            .env("HF_HOME", engine.home.path().join("models"))
            .env_remove("XDG_CACHE_HOME")
            .env_remove(left_out)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(said.contains(&format!("{left_out} is not set")), "{said}");
        assert!(!output.status.success());
    }
    assert_eq!(std::fs::read_dir(&user).unwrap().count(), 0, "the user's home is written");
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
