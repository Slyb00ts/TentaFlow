// ============ File: types.rs - service manifest TOML deserialisation types ============

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Full manifest for a single engine, including its deploy modes and model presets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceManifest {
    pub engine: Engine,
    pub deploy: DeploySection,
    #[serde(default, rename = "model_preset")]
    pub model_presets: Vec<ModelPreset>,
    /// Typed parameter schema dla wizard formularza i auto-tunera.
    /// Pusta lista = silnik bez konfigurowalnych parametrów (wizard
    /// step "Advanced" jest skipowany). Domyślnie pusta.
    #[serde(default, rename = "parameter")]
    pub parameters: Vec<EngineParameter>,
    /// Sha256 of the docker build context tree at compile time. Empty when
    /// the manifest has no buildable docker context. Populated by build.rs.
    #[serde(default)]
    pub docker_source_hash: String,
    /// Sha256 of the native build tree (binary/python-bundle) at compile
    /// time. Empty for embedded/external runtimes. Populated by build.rs.
    #[serde(default)]
    pub native_source_hash: String,
    /// Runtime files an engine needs but the binary must not carry (large
    /// model weights; `build.rs` excludes `*.onnx`/`*.gguf`/`*.pth`/
    /// `*.safetensors` from the embedded bundle). Deploy materialises each
    /// entry into `paths::engine_assets_dir(engine_id)` BEFORE any variant
    /// starts: docker bind-mounts it read-only at `mount_path`, native points
    /// at the host copy. The image never contains the file.
    #[serde(default, rename = "required_asset")]
    pub required_assets: Vec<RequiredAsset>,
}

/// One `[[required_asset]]` entry: a runtime file fetched once into the
/// central engine-assets directory and shared by every deploy variant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequiredAsset {
    /// File name under `paths::engine_assets_dir(engine_id)`.
    pub path: String,
    /// Absolute path the container sees (read-only bind mount target).
    pub mount_path: String,
    /// Stable public download URL.
    pub url: String,
    /// Lowercase hex sha256 of the expected content. A file that does not
    /// match is deleted and the deploy fails.
    pub sha256: String,
    /// Path inside the source checkout (relative to the repo root) where a
    /// developer machine already has the file - copied instead of downloaded
    /// after the checksum matches.
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Environment variable that carries the resolved path to the engine
    /// process: `mount_path` for a container, the host path for native.
    #[serde(default)]
    pub env_var: Option<String>,
}

/// Top-level request fields an engine accepts, per API surface. A surface left
/// out is sent unfiltered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedRequestFields {
    /// `/v1/chat/completions`.
    #[serde(default)]
    pub chat: Option<Vec<String>>,
    /// `/v1/embeddings`.
    #[serde(default)]
    pub embeddings: Option<Vec<String>>,
    /// `/v1/audio/speech`.
    #[serde(default)]
    pub speech: Option<Vec<String>>,
}

/// `[engine]` section with catalog metadata.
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
    /// Provider/vendor grouping dla zakladki katalogu. `None` lub "tentaflow"
    /// = domyslna zakladka TentaFlow. "ibm" = dedykowana zakladka IBM. Pozwala
    /// trzymac definicje serwisow vendora jako zwykle manifesty TOML, a
    /// renderowac je pod wlasna zakladka.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub requires_model: Option<bool>,
    #[serde(default)]
    pub gpu_supported: Option<bool>,
    /// `true` for a sidecar that opens bidi streams BACK to Core on the
    /// connection Core dialled (meeting bot: STT/flow turns, meeting events).
    /// Core attaches its reverse listener only to such services; any other
    /// service's `open_bi` is never accepted. Today the listener is wired for
    /// exactly one caller - `MeetingManager` registering `meeting-bot-<id>` -
    /// and the sidecar policy in `mesh::inference_proxy` assumes it: an
    /// accepted request must name a meeting the calling service owns.
    #[serde(default)]
    pub reverse_requests: bool,
    /// Tri-state DGX Spark (GB10 Grace Blackwell) gate.
    /// `Some(true)`  - engine runs ONLY on Spark hosts (e.g. `vllm-spark`).
    /// `Some(false)` - engine is incompatible with Spark (PyPI wheels target
    ///                 sm_120, crash on sm_121).
    /// `None`        - no constraint.
    #[serde(default)]
    pub dgx_spark: Option<bool>,
    /// `Some(true)` when the engine supports multi-node tensor-parallel deploy
    /// across a cluster. The unified deploy wizard offers it as a cluster target.
    #[serde(default)]
    pub cluster_capable: Option<bool>,
    /// `Some(true)` for a runtime that exists ONLY to back its own model presets
    /// (e.g. `vllm-dspark` - a patched image pinned to one checkpoint). The
    /// catalog then hides its engine card and shows only the model tiles;
    /// deploying a preset still resolves this engine normally. Without it such a
    /// runtime shows up under "Engines" named after a model and reads as a
    /// duplicate of its own preset.
    #[serde(default)]
    pub preset_only: Option<bool>,
    /// `true` for a local engine that asks for a bearer on every route. A deploy
    /// then mints one per start and hands it over as an owner-only file named by
    /// `TENTAFLOW_CREDENTIAL_FILE`; readiness and health probes and every
    /// request to the service carry it (`services::local_bearer`).
    #[serde(default)]
    pub local_bearer: bool,
    /// The request fields the engine accepts, for an engine that refuses a
    /// request carrying a field it does not act on instead of ignoring it.
    /// The client drops every other top-level field before sending. `None`
    /// sends requests as they are.
    #[serde(default)]
    pub accepted_request_fields: Option<AcceptedRequestFields>,
    /// The engine reads WAV alone: an upload to transcribe is decoded and sent
    /// as 16 kHz mono 16-bit WAV, whatever format the caller uploaded.
    #[serde(default)]
    pub transcription_wav: bool,
    /// Multi-node launch mode for cluster deploy. `None`/"ray" = Ray GCS on the
    /// head + `vllm serve --distributed-executor-backend ray` exec'd on the head
    /// once every worker joined. "vllm-mp" = vLLM native multi-node
    /// (`--nnodes/--node-rank/--master-addr/--master-port`, headless workers,
    /// worker-first ordering; the head's serve binds the torch TCPStore master
    /// last) - required by runtimes without Ray, e.g. `vllm-dspark`.
    #[serde(default)]
    pub cluster_launch: Option<String>,
    pub default_port: u16,
    pub api: ApiKind,
    pub version: String,
    /// Optional explicit override of the catalog surface vocabulary
    /// (`["chat"]`, `["stt"]`, ...). When `None` the surfaces are
    /// derived from `category` via `Category::default_service_surfaces`.
    /// An explicit empty list is invalid - use `None` to mean "default".
    #[serde(default)]
    pub service_surfaces: Option<Vec<String>>,
    /// Optional input modality list (`["text", "image", "audio"]`).
    /// `None` falls through to category defaults; explicit empty list
    /// is rejected by validation.
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// Poziomy rozumowania, ktore ten model przyjmuje (`["low","medium","high"]`,
    /// czasem `xhigh` / `max`). `None` albo pusta lista = model NIE wspiera
    /// sterowania rozumowaniem - i to jest uczciwa wartosc domyslna, bo wiekszosc
    /// modeli go nie ma. Swiadomie BEZ domyslnej wartosci per kategoria: zestaw
    /// poziomow jest wlasnoscia konkretnego modelu, nie rodzaju uslugi.
    #[serde(default)]
    pub reasoning_levels: Option<Vec<String>>,

    /// Optional output modality list (`["text", "audio", "embedding",
    /// "image"]`). Same fallback rules as the input list.
    #[serde(default)]
    pub output_modalities: Option<Vec<String>>,
    /// Inference backend that actually serves this engine, when it is a shared
    /// runtime rather than a bespoke server. `"vllm"` marks every vLLM-served
    /// engine - generative LLMs AND the embed/rerank/VL pooling models - so a
    /// single flag (not a hand-maintained id list) drives both the
    /// `--gpu-memory-utilization` injection and the VRAM calculator/slider in the
    /// deploy wizard. `None` = bespoke server (whisper, sherpa, custom HTTP).
    #[serde(default)]
    pub backend: Option<String>,
    /// How the engine's runtime is started. `None`/`service` = the deploy owns
    /// a long-lived process the supervisor probes and restarts. `on-demand` =
    /// the deploy only PREPARES the artifact (docker image, native bundle) and
    /// registers the engine; the instance is started later, per request, by the
    /// Core subsystem that owns it (`teams-bot` → `MeetingManager::start_session`
    /// spawns one `meeting-bot-<session>` container per meeting). Starting such
    /// an engine at deploy time would hang on a readiness probe no instance can
    /// ever satisfy and leave an orphaned container behind.
    #[serde(default)]
    pub lifecycle: Option<EngineLifecycle>,
}

/// Value of `[engine].lifecycle`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EngineLifecycle {
    /// Long-lived process owned by the deploy + supervisor (every other engine).
    #[default]
    Service,
    /// Artifact prepared by the deploy, instance started per request elsewhere.
    OnDemand,
}

impl Engine {
    /// True when the deploy must not start a runtime for this engine.
    pub fn is_on_demand(&self) -> bool {
        self.lifecycle == Some(EngineLifecycle::OnDemand)
    }

    /// True when this engine is served by CUDA vLLM and therefore accepts the
    /// `--gpu-memory-utilization` budget. Excludes the Metal variant: vLLM on
    /// Apple has no CUDA memory budget to set.
    pub fn is_cuda_vllm(&self) -> bool {
        is_cuda_vllm_backend(self.backend.as_deref(), &self.id)
    }

    /// True for any vLLM-served engine regardless of accelerator - drives the
    /// GUI VRAM calculator/slider (Metal included; the calculator is informational
    /// there even though the CUDA memory flag does not apply).
    pub fn is_vllm(&self) -> bool {
        self.backend.as_deref() == Some("vllm")
    }
}

/// Pure rule behind [`Engine::is_cuda_vllm`], split out so it can be unit-tested
/// without constructing a full `Engine`.
pub(crate) fn is_cuda_vllm_backend(backend: Option<&str>, id: &str) -> bool {
    backend == Some("vllm") && !id.ends_with("-metal")
}

/// Pojedynczy parametr silnika - wizard renderuje formularz na podstawie
/// tej listy, auto-tuner zwraca typed wartości z tej samej schemy.
/// Każdy parametr musi mieć przynajmniej jeden binding (per deploy method).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineParameter {
    /// Stabilny klucz używany przez wizard payload i `apply_parameters_deploy`.
    pub key: String,
    pub label_pl: String,
    pub label_en: String,
    pub kind: ParameterKind,
    /// Wymagane dla `kind = float | int`. UI hint zakresu suwaka.
    #[serde(default)]
    pub range: Option<NumRange>,
    /// Wymagane dla `kind = enum`. Lista dopuszczalnych wartości.
    #[serde(default)]
    pub options: Option<Vec<String>>,
    /// Wartość domyślna gdy wizard nie wysłał nadpisania.
    pub default: serde_json::Value,
    /// Lista bindingów per deploy method. Backend wybiera ten z
    /// dopasowanym `when` na podstawie aktywnego deployu.
    pub bindings: Vec<ParameterBinding>,
}

/// Typ wartości parametru - determinuje kontrolkę w wizardzie i parsowanie
/// po stronie backendu.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParameterKind {
    Float,
    Int,
    Bool,
    /// Wybór z listy - wymaga `options`.
    Enum,
    String,
}

/// Zakres numeryczny dla `kind = float | int`. UI hint, nie hard constraint
/// (user może wpisać dowolną wartość w zakresie, walidacja sprawdza tylko
/// min/max).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct NumRange {
    pub min: f64,
    pub max: f64,
    /// Krok dla suwaka (UI hint). Niewymagany.
    #[serde(default)]
    pub step: Option<f64>,
}

/// Pojedynczy binding parametru - opisuje JAK wartość trafia do silnika
/// dla konkretnej deploy method.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterBinding {
    /// Filtr deploy method, zgodny z `services_repo::DeployMethod`.
    pub when: DeployTarget,
    /// Konkretny mechanizm konsumpcji (env var, pole struktury, opcja API).
    #[serde(flatten)]
    pub target: BindingTarget,
}

/// Deploy method dla bindingu - odpowiada wariantom
/// `services_repo::services::DeployMethod`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeployTarget {
    Docker,
    NativeEmbedded,
    NativePythonBundle,
    NativeBinary,
    External,
}

/// Mechanizm konsumpcji wartości parametru. Każdy wariant odpowiada
/// jednemu kanałowi runtime (env var, pole loadera, opcja API).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BindingTarget {
    /// Bundle.toml `${ENV}` substitution lub docker `-e ENV=value`.
    /// Konsumowane raz przy spawnie procesu.
    Env { name: String },
    /// Pole w `LlamaCppDeployParams` struct (Rust). Konsumowane przy
    /// load modelu.
    LlamacppField { field: String },
    /// Pole w `WhisperDeployParams` struct. Może też być nadpisywane
    /// per request gdy `request_override = true`.
    WhisperField {
        field: String,
        #[serde(default)]
        request_override: bool,
    },
    /// Pole w `MlxDeployParams` struct (deploy-time default), opcjonalnie
    /// nadpisywane per request.
    MlxField {
        field: String,
        #[serde(default)]
        request_override: bool,
    },
    /// Klucz w `options` mapie POST do Ollama API. Konsumowane przy
    /// każdym chat completion request.
    OllamaOptions { key: String },
    /// Pole w POST body do generic Python wrapper (qwen-asr, kyutai-tts,
    /// xtts itd.). Konsumowane przy każdym audio request.
    PythonRequestBody { field: String },
}

/// Engine category aligned with the `tentaflow-containers/` directory layout.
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
    /// LLM fine-tuning / training server (SFT, LoRA, QLoRA, DPO). The base
    /// model is a per-job parameter, not picked at deploy time, so this
    /// category never advertises a model registry.
    Training,
}

// Wire-string allow-lists live in `vocabulary.rs` so build.rs can `include!`
// the same source. Re-export here keeps existing call sites unchanged.
pub use super::vocabulary::{
    VALID_GPU_CLASSES, VALID_INPUT_MODALITIES, VALID_OUTPUT_MODALITIES, VALID_SERVICE_SURFACES,
};

impl Category {
    /// Odwrotnosc kebab-case tagu kategorii zapisywanego w `services.category`
    /// (mapowanie `category_tag` w deploy). Fallback dla katalogu, gdy manifest
    /// silnika nie jest znany na tym nodzie (np. wiersz serwisu z mesh).
    pub fn from_category_tag(tag: &str) -> Option<Self> {
        match tag {
            "llm" => Some(Self::Llm),
            "stt" => Some(Self::Stt),
            "tts" => Some(Self::Tts),
            "embeddings" => Some(Self::Embeddings),
            "reranker" => Some(Self::Reranker),
            "vision" => Some(Self::Vision),
            "image-gen" => Some(Self::ImageGen),
            "video-gen" => Some(Self::VideoGen),
            "music-gen" => Some(Self::MusicGen),
            "model-3d-gen" => Some(Self::Model3dGen),
            "agents" => Some(Self::Agents),
            "tools" => Some(Self::Tools),
            "training" => Some(Self::Training),
            _ => None,
        }
    }

    /// Surface(s) implied by this category when the manifest does not
    /// declare `service_surfaces` explicitly. Categories without a
    /// catalog presence (`VideoGen`, `MusicGen`, `Model3dGen`, `Tools`)
    /// return an empty slice; callers treat that as "no public catalog
    /// entry" rather than "match all".
    pub fn default_service_surfaces(self) -> &'static [&'static str] {
        match self {
            Self::Llm => &["chat"],
            Self::Stt => &["stt"],
            Self::Tts => &["tts"],
            Self::Embeddings => &["embeddings"],
            Self::Reranker => &["rerank"],
            Self::Vision => &["chat"],
            Self::ImageGen => &["image_gen"],
            Self::Agents => &["agents"],
            Self::VideoGen | Self::MusicGen | Self::Model3dGen | Self::Tools | Self::Training => {
                &[]
            }
        }
    }

    /// Default input modality vocabulary. Vision adds Image, STT adds
    /// Audio; everything else defaults to text-in.
    pub fn default_input_modalities(self) -> &'static [&'static str] {
        match self {
            Self::Llm | Self::Tts | Self::Embeddings | Self::Reranker | Self::ImageGen => &["text"],
            Self::Stt => &["audio"],
            Self::Vision => &["text", "image"],
            Self::Agents => &["text"],
            Self::VideoGen | Self::MusicGen | Self::Model3dGen | Self::Tools | Self::Training => {
                &[]
            }
        }
    }

    /// Default output modality vocabulary. STT/Reranker emit text;
    /// TTS emits audio; embeddings/image-gen emit their typed payload.
    pub fn default_output_modalities(self) -> &'static [&'static str] {
        match self {
            Self::Llm | Self::Stt | Self::Reranker | Self::Vision | Self::Agents => &["text"],
            Self::Tts => &["audio"],
            Self::Embeddings => &["embedding"],
            Self::ImageGen => &["image"],
            Self::VideoGen | Self::MusicGen | Self::Model3dGen | Self::Tools | Self::Training => {
                &[]
            }
        }
    }
}

impl Engine {
    /// Czy ten silnik nie ma rejestru modeli - infrastruktura (searxng,
    /// browser-renderer, narzedzia) oraz agenci (np. teams-bot) nie wpisuja
    /// wierszy modeli i nie sciagaja wag z HF. Single source: uzywane zarowno
    /// przy budowie `models_from_manifest` (binary deploy), jak i przy bramce
    /// `HF_TOKEN`, zeby kategorie bez modelu nie przeciekly sekretu.
    pub fn is_model_less(&self) -> bool {
        matches!(self.resource_kind, Some(ResourceKind::Infra))
            || matches!(self.category, Category::Agents)
    }

    /// Czy ten silnik pobiera wagi z WLASNEGO rejestru, nie z Hugging Face.
    /// `model_presets` moga zawierac stringi wygladajace jak repo HF (np.
    /// `runwayml/stable-diffusion-v1-5` dla ComfyUI), ale te silniki ciagna
    /// modele z innego zrodla: Ollama z rejestru Ollama (`ollama pull`),
    /// ComfyUI z wlasnego mechanizmu / civitai. Niepusta lista presetow NIE
    /// dowodzi pobierania z HF, wiec sam predykat modelu nie wystarcza do
    /// bramki `HF_TOKEN` - token nie moze wyciec do kontenera/procesu, ktory
    /// nigdy nie odpyta huggingface.co. Single source dla bramki sekretu.
    pub fn uses_own_model_registry(&self) -> bool {
        matches!(self.api, ApiKind::OllamaNative | ApiKind::Comfyui)
    }

    /// Resolve the surfaces this engine advertises after applying the
    /// preset > engine > category fallback chain. The argument is the
    /// optional preset that the deploy is targeting; pass `None` for
    /// engine-only views.
    pub fn effective_service_surfaces(&self, preset: Option<&ModelPreset>) -> Vec<String> {
        if let Some(p) = preset {
            if let Some(list) = p.service_surfaces.as_ref() {
                return list.clone();
            }
        }
        if let Some(list) = self.service_surfaces.as_ref() {
            return list.clone();
        }
        self.category
            .default_service_surfaces()
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    /// Poziomy rozumowania modelu: preset > silnik > BRAK. Ostatni stopien celowo
    /// nie ma domyslnej wartosci kategorii - nie zgadujemy, ze model cokolwiek
    /// wspiera, bo UI oferowaloby wtedy ustawienie, ktore backend odrzuci.
    pub fn effective_reasoning_levels(&self, preset: Option<&ModelPreset>) -> Vec<String> {
        if let Some(list) = preset.and_then(|p| p.reasoning_levels.as_ref()) {
            return list.clone();
        }
        self.reasoning_levels.clone().unwrap_or_default()
    }

    pub fn effective_input_modalities(&self, preset: Option<&ModelPreset>) -> Vec<String> {
        if let Some(p) = preset {
            if let Some(list) = p.input_modalities.as_ref() {
                return list.clone();
            }
        }
        if let Some(list) = self.input_modalities.as_ref() {
            return list.clone();
        }
        self.category
            .default_input_modalities()
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    pub fn effective_output_modalities(&self, preset: Option<&ModelPreset>) -> Vec<String> {
        if let Some(p) = preset {
            if let Some(list) = p.output_modalities.as_ref() {
                return list.clone();
            }
        }
        if let Some(list) = self.output_modalities.as_ref() {
            return list.clone();
        }
        self.category
            .default_output_modalities()
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }
}

/// API family exposed by the engine.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ApiKind {
    OpenaiCompatible,
    OllamaNative,
    SherpaTts,
    SherpaStt,
    Comfyui,
    /// Anthropic Messages API (`POST /v1/messages`, `x-api-key` + `anthropic-version`).
    Anthropic,
    /// Azure OpenAI (deployment-in-path + `?api-version=`, `api-key` header).
    AzureOpenai,
    /// ElevenLabs (TTS/STT, `xi-api-key` header).
    Elevenlabs,
    /// Soniox speech-to-text (`Authorization: Bearer`).
    Soniox,
    Custom,
}

/// High-level resource class used by the GUI to distinguish AI runtimes from
/// supporting infrastructure and utility stacks.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceKind {
    Ai,
    Infra,
}

/// `[deploy]` section aggregating optional docker/native/external variants.
/// A manifest must define at least one of them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeploySection {
    #[serde(default)]
    pub docker: Option<DockerDeploy>,
    #[serde(default)]
    pub native: Option<NativeDeploy>,
    #[serde(default)]
    pub external: Option<ExternalDeploy>,
}

/// `[deploy.docker]` section for Docker deployment.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
    /// How TentaFlow reaches the container at runtime. `sidecar-quic` wraps the
    /// engine's HTTP API in a QUIC sidecar so mesh peers route through QUIC;
    /// `direct-http` exposes the host-mapped HTTP port directly with no sidecar.
    /// Required for every `[deploy.docker]` section as of Phase 6. Modelled as
    /// `Option<>` here so a missing TOML field surfaces as a typed validation
    /// error rather than a serde "missing field" message.
    #[serde(default)]
    pub transport: Option<DockerTransport>,
    /// GPU passthrough for the container, equivalent to `docker run --gpus`.
    /// `"all"` exposes every GPU, a number exposes that many, `"none"`/`"0"`
    /// forces CPU-only. When the field is absent the deploy defaults to all GPUs
    /// iff the host has an NVIDIA GPU (so AI engines get the GPU without per-image
    /// flags, while CPU-only hosts and the searxng/browser-renderer containers
    /// just run without it).
    #[serde(default)]
    pub gpus: Option<String>,
    /// Docker build-args wspolne dla kazdej architektury GPU. Sparametryzowany
    /// Dockerfile czyta je przez `ARG` (np. `CUDA_IMAGE`, `TORCH_INDEX`,
    /// `PKG_VERSION`, `TORCH_CUDA_ARCH_LIST`). Scalane z `arch_variants[arch]`
    /// (arch wygrywa) przy buildzie.
    #[serde(default)]
    pub default_build_args: HashMap<String, String>,
    /// Macierz build-args per arch-tag GPU (`cuda-ampere`/`-ada`/`-hopper`/
    /// `-blackwell`/`-spark`/`rocm`...). `docker.rs` wybiera wpis pasujacy do
    /// `GpuSnapshot::cuda_arch_tag()` hosta i scala go z `default_build_args`.
    /// Tag obrazu dostaje sufiks arch, wiec obrazy roznych arch nie koliduja.
    #[serde(default)]
    pub arch_variants: HashMap<String, DockerArchVariant>,
    /// Silnik uruchamia llama-server z GGUF zamontowanym jako pojedynczy plik
    /// `/data/models/model.gguf` (entrypoint pada gdy pliku brak). Przy deployu
    /// Core pobiera GGUF presetu na host (cache modeli, idempotentnie) i montuje
    /// go do kontenera + ustawia `MODEL_PATH`. Bez tego llama-server nie ma czego
    /// zaladowac (odpowiednik ComfyUI `checkpoint_file`).
    #[serde(default)]
    pub gguf_model_mount: bool,
    /// The engine is whisper.cpp's server over one GGML file. At a deploy the
    /// Core fetches the preset's file into the node's models root (the hub
    /// cache, where the embedded engine and TentaForge take the same file)
    /// and names its path in the container in `MODEL_PATH`; the image
    /// downloads nothing.
    #[serde(default)]
    pub ggml_model_mount: bool,
    /// Device nodes of the host the container is given, as `docker run
    /// --device` (a directory gives every node in it). For an engine that
    /// drives a card through its kernel driver's own nodes, with no vendor
    /// container runtime. A node the host does not have is left out.
    #[serde(default)]
    pub devices: Vec<String>,
    /// Volumes of the engine's own, each `name:/path/in/the/container`. Docker
    /// keeps a named volume across containers and fills an empty one from the
    /// image, so what one container of the engine writes there (a build) is
    /// what the next one runs. The volume is `tentaflow-<name>`.
    #[serde(default)]
    pub volumes: Vec<String>,
}

/// Build-args specyficzne dla jednej architektury GPU (sekcja
/// `[deploy.docker.arch_variants.<arch-tag>]` w manifescie).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DockerArchVariant {
    #[serde(default)]
    pub build_args: HashMap<String, String>,
}

/// Transport variant declared by `[deploy.docker].transport`. The build-time
/// validator in `build.rs` rejects manifests that omit this field.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DockerTransport {
    /// TentaFlow runs a Rust QUIC sidecar in front of the engine's HTTP API.
    SidecarQuic,
    /// TentaFlow speaks HTTP directly to the host-mapped engine port.
    DirectHttp,
}

impl DockerTransport {
    /// Stable kebab-case tag used in TOML and JSON.
    pub fn as_kebab_str(self) -> &'static str {
        match self {
            DockerTransport::SidecarQuic => "sidecar-quic",
            DockerTransport::DirectHttp => "direct-http",
        }
    }
}

/// `[deploy.native]` section for native execution.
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

/// Native runtime variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NativeRuntime {
    /// Compiled into `tentaflow` behind a Cargo feature.
    Embedded,
    /// Native binary built by `<binary_path>/build.sh`.
    Binary,
    /// Python bundle managed by TentaFlow.
    PythonBundle,
    /// Vendor CLI managed as a long-lived service bridge (Codex / Claude Code).
    ManagedCli,
}

impl NativeRuntime {
    pub fn as_kebab_str(&self) -> &'static str {
        match self {
            NativeRuntime::Embedded => "embedded",
            NativeRuntime::Binary => "binary",
            NativeRuntime::PythonBundle => "python-bundle",
            NativeRuntime::ManagedCli => "managed-cli",
        }
    }
}

/// `[deploy.external]` section for discovering an already running external service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalDeploy {
    pub platforms: Vec<TargetOs>,
    /// Local binary that signals a user-managed daemon is installed (e.g.
    /// `ollama`). Cloud API providers have no local binary - left empty, which
    /// also tells the deploy path to skip binary auto-detection.
    #[serde(default)]
    pub detection_binary: String,
    pub detection_endpoint: String,
    #[serde(default = "default_health_path")]
    pub detection_health_path: String,
    /// Cloud API provider: requires an admin-supplied API key. When true the
    /// deploy path stores the key encrypted in the service `config_json`, skips
    /// binary detection, and the health probe sends the provider auth header.
    #[serde(default)]
    pub requires_api_key: bool,
}

fn default_health_path() -> String {
    "/".to_string()
}

/// Operating system supported by a deploy variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum TargetOs {
    Linux,
    Macos,
    Windows,
    Ios,
    Android,
}

/// `[[model_preset]]` section with a recommended model entry.
///
/// The three modality overrides take priority over the engine-level
/// fields when present. This lets a preset declare extra capabilities
/// the base engine does not advertise (e.g. an omni preset of an LLM
/// engine declaring `input_modalities = ["text", "audio"]`). Empty
/// lists are rejected the same way as on `Engine`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub display_name: String,
    pub repo: String,
    #[serde(default)]
    pub quantization: Option<String>,
    #[serde(default)]
    pub recommended: bool,
    /// When true the catalog renders this preset as its own deployable tile in
    /// its engine's category (a "featured model"), in addition to appearing in
    /// the engine's deploy wizard. Deploy reuses the parent engine's path, so no
    /// engine-id-keyed routing changes are needed.
    #[serde(default)]
    pub featured: bool,
    /// The card class this model runs on (`VALID_GPU_CLASSES`). The catalog
    /// offers the preset only on a node that reports such a card and the node
    /// refuses its deploy without one. `None` runs wherever its engine does.
    #[serde(default)]
    pub requires_gpu: Option<String>,
    /// The voice this preset speaks with, for an engine whose one model has
    /// several. A native launcher receives it as `TENTAFLOW_VOICE` and makes it
    /// the engine's default voice.
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub service_surfaces: Option<Vec<String>>,
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// Poziomy rozumowania, ktore ten model przyjmuje (`["low","medium","high"]`,
    /// czasem `xhigh` / `max`). `None` albo pusta lista = model NIE wspiera
    /// sterowania rozumowaniem - i to jest uczciwa wartosc domyslna, bo wiekszosc
    /// modeli go nie ma. Swiadomie BEZ domyslnej wartosci per kategoria: zestaw
    /// poziomow jest wlasnoscia konkretnego modelu, nie rodzaju uslugi.
    #[serde(default)]
    pub reasoning_levels: Option<Vec<String>>,

    #[serde(default)]
    pub output_modalities: Option<Vec<String>>,
    /// HF repo for the matched draft / speculator model used in vLLM
    /// speculative decoding (`--speculative-config`). When set, the deploy
    /// wizard pre-fills the Speculative Decoding panel and offers to enable
    /// it. Example: `RedHatAI/gemma-4-31B-it-speculator.dflash`.
    #[serde(default)]
    pub speculator_repo: Option<String>,
    /// Method passed to vLLM `--speculative-config method` field. Common
    /// values: `dflash`, `pflash`, `eagle`, `eagle3`, `medusa`, `mtp`,
    /// `draft_model`, `ngram`. Tentaflow does not validate the value - it
    /// flows through to vLLM unchanged.
    #[serde(default)]
    pub speculator_method: Option<String>,
    /// Default `num_speculative_tokens` for this preset. Falls back to 8
    /// when absent.
    #[serde(default)]
    pub speculator_num_tokens: Option<u32>,
    /// Domyslny sampling zalecany przez autora checkpointu. Modele potrafia
    /// wymagac nietypowych wartosci (DeepSeek V4 chce `temperature = 1.0`, nie
    /// ~0.7), a bez tego serwer startuje z wlasnym domyslem i model odpowiada
    /// gorzej, niz powinien. Serwowane jako `--override-generation-config`, wiec
    /// obowiazuje kazdego klienta, ktory nie poda swoich wartosci.
    #[serde(default)]
    pub sampling: Option<SamplingDefaults>,
    /// vLLM-specific provisioning for this preset - self-quantization to NVFP4
    /// before serving. Ignored by non-vLLM engines.
    #[serde(default)]
    pub vllm: Option<VllmPreset>,
    /// Nazwa pliku checkpointu (`.safetensors`) pobieranego z `repo` przy
    /// deployu silnikow image-gen (ComfyUI). Bez tego ComfyUI startuje z pustym
    /// `models/checkpoints` i kazda generacja konczy sie bledem `ckpt_name not
    /// in []`. Deploy pobiera `repo/resolve/main/<checkpoint_file>` na host i
    /// montuje go do kontenerowego katalogu checkpointow.
    #[serde(default)]
    pub checkpoint_file: Option<String>,
    /// Warianty kwantyzacji tego samego modelu (`[[model_preset.quant_variant]]`):
    /// kazdy mapuje kwantyzacje na osobne repo HF. `repo`/`quantization` presetu =
    /// wariant „standard". Wizard renderuje je jako wybor przy kalkulatorze VRAM i
    /// podmienia `payload.model` na repo wybranego wariantu (+ przelicza wagi).
    #[serde(default, rename = "quant_variant")]
    pub quant_variants: Vec<QuantVariant>,
}

/// Domyslny sampling presetu (`[model_preset.sampling]`). Kazde pole opcjonalne -
/// wysylamy do silnika tylko te, ktore manifest faktycznie deklaruje.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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

impl SamplingDefaults {
    /// JSON dla `--override-generation-config`. `None` gdy blok nie niesie
    /// zadnej wartosci - pusty obiekt tylko zasmiecalby komende.
    pub fn to_generation_config_json(&self) -> Option<String> {
        let mut m = serde_json::Map::new();
        if let Some(v) = self.temperature {
            m.insert("temperature".into(), serde_json::json!(v));
        }
        if let Some(v) = self.top_p {
            m.insert("top_p".into(), serde_json::json!(v));
        }
        if let Some(v) = self.top_k {
            m.insert("top_k".into(), serde_json::json!(v));
        }
        if let Some(v) = self.min_p {
            m.insert("min_p".into(), serde_json::json!(v));
        }
        if m.is_empty() {
            return None;
        }
        serde_json::to_string(&serde_json::Value::Object(m)).ok()
    }

    /// Sampling a checkpoint's `generation_config.json` recommends. The file
    /// names the fields the same way as `[model_preset.sampling]`; anything
    /// else in it (token ids, `do_sample`) is not sampling we pass on.
    /// `do_sample` is deliberately ignored, as vLLM does: transformers defaults
    /// it to false, so honouring it would turn every config that omits it into
    /// greedy decoding the author never asked for.
    pub fn from_generation_config(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Field by field: a value this block declares, else the one `fallback`
    /// declares.
    pub fn or(self, fallback: SamplingDefaults) -> SamplingDefaults {
        SamplingDefaults {
            temperature: self.temperature.or(fallback.temperature),
            top_p: self.top_p.or(fallback.top_p),
            top_k: self.top_k.or(fallback.top_k),
            min_p: self.min_p.or(fallback.min_p),
        }
    }

    /// Writes the block as the MLX request-time defaults (`default_temperature`,
    /// `default_top_p`, `default_top_k` - the keys
    /// `GenerateParams::from_mlx_deploy_defaults` reads), never over a key the
    /// deploy's own parameters already set: an operator's explicit value is
    /// more specific than the checkpoint author's recommendation. A top-k of
    /// zero or below means "off" in transformers and in MLX alike. `min_p` is
    /// not passed: the bridge has no slot for it.
    pub fn fill_mlx_defaults(
        &self,
        mlx: &mut std::collections::HashMap<String, serde_json::Value>,
    ) {
        if let Some(v) = self.temperature {
            mlx.entry("default_temperature".into())
                .or_insert_with(|| serde_json::json!(v));
        }
        if let Some(v) = self.top_p {
            mlx.entry("default_top_p".into())
                .or_insert_with(|| serde_json::json!(v));
        }
        if let Some(v) = self.top_k {
            mlx.entry("default_top_k".into())
                .or_insert_with(|| serde_json::json!(v.max(0)));
        }
    }
}

/// Jeden wariant kwantyzacji presetu - kwantyzacja + repo HF pod nia.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantVariant {
    pub quantization: String,
    pub repo: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

/// vLLM self-quantization knobs for a `[[model_preset]]`. When `quantize` is
/// set the container downloads the source weights and runs `llm-compressor`
/// (NVFP4 / NVFP4A16) before serving, deleting the source. `quantize_draft`
/// does the same for the `speculator_repo` draft model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VllmPreset {
    /// Quantize the main model to this scheme (`"NVFP4"` = W4A4 with calibration,
    /// `"NVFP4A16"` = weight-only, data-free). `None` serves the repo as-is.
    #[serde(default)]
    pub quantize: Option<String>,
    /// Quantize the `speculator_repo` draft model to this scheme.
    #[serde(default)]
    pub quantize_draft: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{is_cuda_vllm_backend, SamplingDefaults};

    #[test]
    fn cuda_vllm_backend_matches_vllm_except_metal() {
        assert!(is_cuda_vllm_backend(Some("vllm"), "vllm"));
        assert!(is_cuda_vllm_backend(Some("vllm"), "vllm-spark"));
        assert!(is_cuda_vllm_backend(Some("vllm"), "nemotron-embed-vl"));
        assert!(!is_cuda_vllm_backend(Some("vllm"), "vllm-metal"));
        assert!(!is_cuda_vllm_backend(None, "whisper"));
        assert!(!is_cuda_vllm_backend(Some("sherpa"), "sherpa-onnx"));
    }

    #[test]
    fn a_generation_config_yields_only_its_sampling() {
        let parsed = SamplingDefaults::from_generation_config(
            r#"{"bos_token_id": 2, "do_sample": true, "eos_token_id": [1, 106, 50],
                "temperature": 1.0, "top_k": 64, "top_p": 0.95,
                "transformers_version": "5.5.0.dev0"}"#,
        )
        .unwrap();
        assert_eq!(
            parsed,
            SamplingDefaults {
                temperature: Some(1.0),
                top_p: Some(0.95),
                top_k: Some(64),
                min_p: None,
            }
        );
    }

    #[test]
    fn a_generation_config_without_sampling_declares_nothing() {
        let parsed =
            SamplingDefaults::from_generation_config(r#"{"bos_token_id": 2, "do_sample": false}"#)
                .unwrap();
        assert_eq!(parsed, SamplingDefaults::default());
    }

    #[test]
    fn mlx_defaults_keep_an_explicit_value_and_treat_negative_top_k_as_off() {
        let mut mlx = std::collections::HashMap::new();
        mlx.insert("default_top_p".to_string(), serde_json::json!(0.5));
        SamplingDefaults {
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(-1),
            min_p: Some(0.05),
        }
        .fill_mlx_defaults(&mut mlx);
        assert_eq!(mlx["default_temperature"], serde_json::json!(1.0));
        assert_eq!(mlx["default_top_p"], serde_json::json!(0.5));
        assert_eq!(mlx["default_top_k"], serde_json::json!(0));
        assert_eq!(mlx.len(), 3, "min_p has no slot in the bridge");
    }
}
