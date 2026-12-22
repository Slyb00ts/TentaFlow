// =============================================================================
// Plik: vision/mod.rs
// Opis: Silniki vision (detekcja twarzy, emocje, pose) wkompilowane w binarke.
//       Backend: tract-onnx (pure Rust ONNX runtime), bez ABI hell i bez Cargo
//       features - kompiluje sie na linux/macos/windows/ios/android.
//
//       Kazdy silnik implementuje wlasciwy trait (FaceDetector /
//       EmotionClassifier / PoseEstimator). Dispatcher (`load_engine`) bierze
//       engine_id i sciezke do ONNX (z `crate::vision_models::*_path()`)
//       i zwraca Box<dyn>.
//
//       Inference: bezstanowe; sesja tract'a (TypedRunnableModel) trzymana
//       w `Arc` pod `OnceLock`-iem zeby lazy init i zero kosztu re-loadu
//       miedzy requestami.
// =============================================================================

pub mod adr;
pub mod camera_cv_models;
pub mod nms;
// Process-wide vision runtime settings, frozen once from the `[vision]` config
// section (core) or the `--vision-config` CLI arg (vision-worker).
pub mod settings;
// Generyczny runner ONNX dla dynamicznych modeli z rejestru `vision_models`
// (silnik `onnx-cv`) + wspoldzielona warstwa ort i postprocess RF-DETR.
#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    feature = "inference-vision-gpu",
    feature = "vision-ort",
    feature = "vision-cuda-preprocess"
))]
pub mod gpu_preprocess;
#[cfg(not(feature = "vision-cuda-preprocess"))]
#[path = "gpu_preprocess_fallback.rs"]
pub mod gpu_preprocess;
#[cfg(feature = "vision-ort")]
pub mod onnx_cv;
#[cfg(feature = "vision-ort")]
pub mod ort_common;
pub mod preprocessing;
pub mod resize;
#[cfg(any(feature = "inference-vision-gpu", feature = "vision-ort"))]
pub mod rfdetr_post;

// Vendored Burn models (build-time ONNX→Burn codegen; regenerate via
// tools/burn-spike when the architecture changes). Each is its own module
// because every generated file defines a `Model`. Weights load at runtime (.bpk).
#[cfg(feature = "vision-burn")]
pub mod burn_backend;
#[cfg(feature = "vision-burn")]
#[path = "generated/depth_anything.rs"]
pub mod burn_depth_anything;
#[cfg(feature = "vision-burn")]
#[path = "generated/plate.rs"]
pub mod burn_plate;
#[cfg(feature = "vision-burn")]
#[path = "generated/rfdetr.rs"]
pub mod burn_rfdetr;
#[cfg(feature = "vision-burn")]
#[path = "generated/stan.rs"]
pub mod burn_stan;

#[cfg(feature = "inference-vision-gpu")]
pub mod classifier_stan;
// Cross-camera dynamic-batching inference front-end. Aggregates state/plate/adr
// crops from ALL cameras into one big batched forward per model (ort/TRT path).
#[cfg(feature = "inference-vision-gpu")]
pub mod depth_anything;
#[cfg(feature = "inference-vision-gpu")]
pub mod detector_rfdetr;
#[cfg(all(feature = "inference-vision-gpu", feature = "vision-ort"))]
pub mod inference_batcher;
// YOLOX-tiny COCO detector - vehicles run in parallel with RF-DETR (own ort
// pool) so each ADR/plate/sticker can be associated to the vehicle it sits on;
// persons feed the camera privacy probe.
#[cfg(all(feature = "inference-vision-gpu", feature = "vision-ort"))]
pub mod detector_coco;
// YuNet face detector for the camera privacy probe.
#[cfg(all(feature = "inference-vision-gpu", feature = "vision-ort"))]
pub mod face_yunet;
// Real-image fixtures shared by the detector tests.
#[cfg(feature = "inference-vision-gpu")]
pub mod ocr_plate;
#[cfg(all(test, feature = "inference-vision-gpu", feature = "vision-ort"))]
mod test_frames;
// Shared OCR crop pre-processing: perspective deskew (angled plates) + env-gated
// crop dumps. Feeds both the plate and ADR readers before the model.
#[cfg(feature = "inference-vision-gpu")]
pub mod ocr_prep;
// Process-wide runner singletons (detector / COCO / face / classifier / OCR). Shared
// by the camera analysis engine, the flow vision node, local CV and the batcher -
// none of which requires the `camera` ingest feature to exist.
#[cfg(feature = "inference-vision-gpu")]
pub mod runners;

// Apple Vision OCR (VNRecognizeTextRequest) - ZAWSZE skompilowany na macOS/iOS,
// bez feature flag (jak apple-tts). Systemowy silnik, nie wymaga modelu na dysku.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod apple_ocr;

// PaddleOCR-VL (MLX) through libMLXBridge.dylib: reads a page of a document
// (text, tables, formulas). Always built on macOS/iOS, like apple_ocr. The
// deploy of `paddle-ocr-mlx` registers it as the document parser below.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod paddle_ocr_mlx;

// PaddleOCR PP-OCRv5 (det -> cls -> rec) przez tract-onnx - embedded OCR runner
// dla nie-Apple (Linux/Windows). Ten sam trait OcrRunner co apple-ocr; pure tract
// (jak reszta vision), wiec kompiluje sie w domyslnym buildzie bez feature flag.
// Na macOS/iOS OCR pokrywa apple_ocr (Vision), wiec tam modulu nie wlaczamy.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub mod onnx_ocr;

// Nasz wytrenowany czytnik numerów ADR (mały CRNN) przez tract-onnx. Główny
// silnik trybu ADR; PP-OCRv5 (`onnx_ocr`) jest fallbackiem. Nie-Apple (na
// macOS/iOS OCR pokrywa apple_ocr), jak `onnx_ocr`.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub mod adr_ocr;

#[cfg(feature = "camera")]
pub mod hands;
pub mod hsemotion;
pub mod movenet;
pub mod scrfd;
pub mod yolo_pose;
pub mod yolov8_face;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, Result};
use parking_lot::RwLock;

/// Bbox + 5 keypoints + score. Wspolny typ dla wszystkich face detectorow.
#[derive(Debug, Clone)]
pub struct FaceDetection {
    /// (x1, y1, x2, y2) w pikselach orginalnego obrazka.
    pub bbox: (f32, f32, f32, f32),
    pub score: f32,
    /// 5 keypoints: lewe oko, prawe oko, nos, lewy kacik ust, prawy kacik ust.
    /// Format: [(x, y); 5] w pikselach orginalnego obrazka.
    /// `None` gdy detector nie ma keypoint head'a (np. golе YOLO bez face-kps).
    pub keypoints: Option<[(f32, f32); 5]>,
}

/// Wynik HSEmotion. 8 emocji + valence/arousal (continuous).
#[derive(Debug, Clone)]
pub struct EmotionResult {
    pub label: String,
    pub probabilities: Vec<(String, f32)>,
    /// Valence/arousal - continuous affect space. HSEmotion nie ma tego
    /// wyjscia → None.
    pub valence: Option<f32>,
    pub arousal: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct PoseKeypoint {
    pub id: u8,
    pub name: &'static str,
    pub x: f32,
    pub y: f32,
    pub score: f32,
}

#[derive(Debug, Clone)]
pub struct PoseDetection {
    pub bbox: (f32, f32, f32, f32),
    pub score: f32,
    pub keypoints: Vec<PoseKeypoint>,
}

/// Detector twarzy - wspolny trait dla SCRFD, YOLOv8-face.
pub trait FaceDetector: Send + Sync {
    /// `image_rgb` - pixele RGB w kolejnosci row-major (height * width * 3).
    /// `width`/`height` - wymiary `image_rgb`.
    fn detect(&self, image_rgb: &[u8], width: u32, height: u32) -> Result<Vec<FaceDetection>>;
}

/// Klasyfikator emocji - HSEmotion.
pub trait EmotionClassifier: Send + Sync {
    fn classify(&self, face_crop_rgb: &[u8], width: u32, height: u32) -> Result<EmotionResult>;
}

pub trait PoseEstimator: Send + Sync {
    fn estimate(&self, image_rgb: &[u8], width: u32, height: u32) -> Result<Vec<PoseDetection>>;
}

/// In-process OCR runner - wspolny kontrakt dla zamiennych silnikow OCR
/// (Apple Vision, a w przyszlosci inne natywne backendy). Mirror `FaceDetector`
/// itp.: `&self` + interior mutability w implementacji, zeby jeden runner
/// mogl byc dzielony przez VisionDispatcher i camera-enrich bez `&mut`.
///
/// `crop_rgb` - tightly-packed RGB24 (`cw*ch*3`). `None` = nic nie odczytano.
pub trait OcrRunner: Send + Sync {
    fn model_identity(&self) -> Result<(&'static str, String, &'static str)>;

    /// Zwraca ODRĘBNE linie tekstu posortowane góra→dół (tak jak wewnętrzny
    /// pipeline det→rec je sortuje). Baza dla `read` (konkatenacja) oraz dla
    /// odczytu ADR (`adr::snap_adr_from_lines`, który potrzebuje dolnego wiersza
    /// z numerem UN osobno). Pusty `Vec` = nic nie odczytano.
    fn read_lines(&self, crop_rgb: &[u8], cw: u32, ch: u32) -> Result<Vec<String>>;

    /// `crop_rgb` - tightly-packed RGB24 (`cw*ch*3`). `None` = nic nie odczytano.
    /// Domyślnie łączy linie z [`read_lines`] spacjami.
    fn read(&self, crop_rgb: &[u8], cw: u32, ch: u32) -> Result<Option<String>> {
        let lines = self.read_lines(crop_rgb, cw, ch)?;
        if lines.is_empty() {
            Ok(None)
        } else {
            Ok(Some(lines.join(" ")))
        }
    }
}

/// Globalny, nadpisywalny in-process OCR runner. Domyslnie `None` -
/// VisionDispatcher uzywa wtedy wbudowanego Burn `PlateOcr` (gated
/// `inference-vision-gpu`). Deploy `apple-ocr` ustawia tu silnik Apple Vision
/// przez `set_ocr_runner`, dzieki czemu OCR dziala na macOS/iOS bez
/// `inference-vision-gpu`. `set` ma pierwszenstwo nad wbudowanym runnerem.
static OCR_RUNNER: OnceLock<RwLock<Option<Arc<dyn OcrRunner>>>> = OnceLock::new();

fn ocr_runner_slot() -> &'static RwLock<Option<Arc<dyn OcrRunner>>> {
    OCR_RUNNER.get_or_init(|| RwLock::new(None))
}

/// Ustawia globalny in-process OCR runner (deploy `apple-ocr`). Zastepuje
/// poprzedni, jezeli byl.
pub fn set_ocr_runner(runner: Arc<dyn OcrRunner>) {
    *ocr_runner_slot().write() = Some(runner);
}

/// Zwraca clone Arc-a do aktywnego in-process OCR runnera, jezeli ustawiony.
/// VisionDispatcher woła to PRZED wbudowanym Burn runnerem.
pub fn get_ocr_runner() -> Option<Arc<dyn OcrRunner>> {
    ocr_runner_slot().read().clone()
}

/// Usuwa globalny OCR runner (stop service / rollback deployu apple-ocr).
pub fn clear_ocr_runner() {
    *ocr_runner_slot().write() = None;
}

/// Best-effort rejestracja wbudowanego OCR runnera dla camera-CV (tryb ADR),
/// gdy żaden nie jest jeszcze ustawiony. Na nie-Apple próbuje PP-OCRv5
/// (`onnx_ocr`) z bundla w `vision_models_dir()`; brak plików bundla = brak
/// zmiany (odczyt ADR zwróci wtedy błąd „deploy ppocrv5-ocr"). NIE nadpisuje
/// istniejącego runnera (np. Apple Vision albo już zdeployowanego onnx-ocr).
pub fn ensure_camera_ocr_runner() {
    if get_ocr_runner().is_some() {
        return;
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    if let Err(e) = onnx_ocr::register_as_ocr_runner() {
        tracing::debug!("[vision] auto-rejestracja PP-OCRv5 dla ADR pominięta: {e:#}");
    }
}

/// The engine that reads pages of documents inside this process.
pub(crate) const DOCUMENT_PARSER_ENGINE: &str = "paddle-ocr-mlx";

/// What the document parser made of one page.
pub struct ParsedPage {
    pub markdown: String,
    /// `stop` or `length`, as a chat model says it. `None`: the engine did not say how the page
    /// ended, so nobody knows whether it is whole.
    pub finish_reason: Option<&'static str>,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

/// Reads pages of documents in this process. Set by the deploy of `DOCUMENT_PARSER_ENGINE`.
pub(crate) trait DocumentParser: Send + Sync {
    /// The model in memory, by the name its service has in the catalog.
    fn model_name(&self) -> &str;
    fn version(&self) -> &crate::inference::artifact::Version;
    /// `image` is an encoded page (PNG, JPEG). Blocks until the page is read.
    fn parse(&self, image: &[u8], max_tokens: u32) -> Result<ParsedPage>;
}

static DOCUMENT_PARSER: RwLock<Option<Arc<dyn DocumentParser>>> = RwLock::new(None);

/// The engine holds one model and reads one page at a time, so pages, and the load that replaces
/// the model, take turns.
static DOCUMENT_PARSER_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The parser that holds this very model. `None` while it loads, after it was stopped, and when
/// another deployment of the engine took its place.
pub(crate) fn document_parser(model_name: &str) -> Option<Arc<dyn DocumentParser>> {
    let parser = DOCUMENT_PARSER.read().clone()?;
    (parser.model_name() == model_name).then_some(parser)
}

/// Reads one page with a parser that `document_parser` gave. A page whose caller left while it
/// waited for its turn is never started.
pub(crate) async fn parse_page(
    parser: Arc<dyn DocumentParser>,
    image: Vec<u8>,
    max_tokens: u32,
) -> Result<ParsedPage> {
    let turn = DOCUMENT_PARSER_TURN.lock().await;
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        // The evidence already names the version of `parser`, so no other one may read the page.
        let current = document_parser(parser.model_name());
        anyhow::ensure!(
            current.is_some_and(|current| Arc::ptr_eq(&current, &parser)),
            "the document parser was stopped or replaced"
        );
        parser.parse(&image, max_tokens)
    })
    .await?
}

/// Identyfikator silnika vision - odpowiada `engine.id` z manifestu TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionEngineKind {
    Yolov8Face,
    Scrfd,
    Hsemotion,
    Yolov8nPose,
    MovenetLightning,
}

impl VisionEngineKind {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "yolov8-face" => Some(Self::Yolov8Face),
            "scrfd" => Some(Self::Scrfd),
            "hsemotion" => Some(Self::Hsemotion),
            "yolov8n-pose" | "yolov8-pose" => Some(Self::Yolov8nPose),
            "movenet-lightning" => Some(Self::MovenetLightning),
            _ => None,
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Self::Yolov8Face => "yolov8-face",
            Self::Scrfd => "scrfd",
            Self::Hsemotion => "hsemotion",
            Self::Yolov8nPose => "yolov8n-pose",
            Self::MovenetLightning => "movenet-lightning",
        }
    }

    pub fn from_service_or_model_id(id: &str) -> Option<Self> {
        match id {
            "yolov8n-face" => Some(Self::Yolov8Face),
            "scrfd-2-5g-kps" => Some(Self::Scrfd),
            "hsemotion-enet-b0" => Some(Self::Hsemotion),
            "yolov8n-pose-coco" => Some(Self::Yolov8nPose),
            "movenet-lightning-singlepose" => Some(Self::MovenetLightning),
            _ => Self::from_id(id),
        }
    }
}

#[derive(Clone)]
enum Engine {
    FaceDetector(Arc<dyn FaceDetector>),
    Emotion(Arc<dyn EmotionClassifier>),
    Pose(Arc<dyn PoseEstimator>),
}

#[derive(Clone)]
pub struct LoadedEngine {
    engine: Engine,
    version: crate::inference::artifact::Version,
}

/// Globalny registry zaladowanych silnikow - `OnceLock` lazy init, `RwLock`
/// dla per-deploy upsert. Klucz: `service_name` (typowo `tentaflow-<engine>-<rand>`),
/// zeby kilka instancji tego samego enginu na jednym hoscie nie sie nadpisywalo.
static REGISTRY: OnceLock<RwLock<HashMap<String, LoadedEngine>>> = OnceLock::new();

fn registry() -> &'static RwLock<HashMap<String, LoadedEngine>> {
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Wkłada zaladowany silnik do registry pod kluczem `service_name`. Wolany
/// przez deploy handler. Stary wpis (gdy redeploy) jest zastapiony.
pub fn register_engine(service_name: String, engine: LoadedEngine) {
    registry().write().insert(service_name, engine);
}

/// Usuwa silnik z registry (np. przy stop service / delete service).
pub fn unregister_engine(service_name: &str) -> bool {
    registry().write().remove(service_name).is_some()
}

/// Otwiera ONNX z `vision_models::*_path()` i zwraca `LoadedEngine` zdatny
/// do wpisania do registry. Wolany przez deploy handler runtime=embedded.
pub fn load_engine(kind: VisionEngineKind, model_path: &Path) -> Result<LoadedEngine> {
    let version = crate::inference::artifact::Version::measure(model_path)?;
    let engine = match kind {
        VisionEngineKind::Scrfd => Engine::FaceDetector(Arc::new(scrfd::load(model_path)?)),
        VisionEngineKind::Yolov8Face => Engine::FaceDetector(Arc::new(yolov8_face::load(model_path)?)),
        VisionEngineKind::Hsemotion => Engine::Emotion(Arc::new(hsemotion::load(model_path)?)),
        VisionEngineKind::Yolov8nPose => Engine::Pose(Arc::new(yolo_pose::load(model_path)?)),
        VisionEngineKind::MovenetLightning => Engine::Pose(Arc::new(movenet::load(model_path)?)),
    };
    Ok(LoadedEngine { engine, version })
}

/// Mapuje engine_id do sciezki ONNX'a wyekstrahowanego z embedded blob'a.
/// Zwraca None gdy build.rs nie embedowal pliku (pusty placeholder).
pub fn model_path_for(kind: VisionEngineKind) -> Option<std::path::PathBuf> {
    match kind {
        VisionEngineKind::Yolov8Face => crate::vision_models::yolov8_face_path(),
        VisionEngineKind::Scrfd => crate::vision_models::scrfd_path(),
        VisionEngineKind::Hsemotion => crate::vision_models::hsemotion_path(),
        VisionEngineKind::Yolov8nPose => crate::vision_models::yolov8n_pose_path(),
        VisionEngineKind::MovenetLightning => crate::vision_models::movenet_lightning_path(),
    }
}

/// Wynik inference w jednolitym formacie - uzywany przez dispatch handler,
/// niezalezne od ktorego silnika (FaceDetector / Emotion / Pose).
#[derive(Debug, Clone)]
pub enum InferOutput {
    Faces(Vec<FaceDetection>),
    Poses(Vec<PoseDetection>),
    Emotion(EmotionResult),
}

/// Inference dispatch - bierze service_name z registry i wola odpowiedni
/// trait na obrazku RGB. Bezstanowe; wszystkie silniki sa Send+Sync wiec
/// caller moze to wywolywac z dowolnego watka tokio bez extra synchronizacji.
pub(crate) fn infer(
    db: &crate::db::DbPool,
    node: &str,
    ctx: &crate::services::runtime::context::ExecutionContext,
    service_name: &str,
    image_rgb: &[u8],
    width: u32,
    height: u32,
) -> Result<InferOutput> {
    if !registry().read().contains_key(service_name) {
        if let Some(kind) = VisionEngineKind::from_service_or_model_id(service_name) {
            let model_path = model_path_for(kind)
                .ok_or_else(|| anyhow!("vision: model '{}' is not available", kind.id()))?;
            let engine = load_engine(kind, &model_path)?;
            register_engine(service_name.to_string(), engine);
        }
    }

    let engine = registry().read().get(service_name).cloned()
        .ok_or_else(|| anyhow!("Vision model is unavailable"))?;
    let kind = match &engine.engine {
        Engine::FaceDetector(_) => "vision.face",
        Engine::Emotion(_) => "vision.emotion",
        Engine::Pose(_) => "vision.pose",
    };
    let access = crate::services::runtime::protection::native_media(
        db, node, ctx, kind, service_name, &engine.version,
        Some(crate::compliance::governance::material::Part::frame(image_rgb, width, height)),
    )?;
    let result = match engine.engine {
        Engine::FaceDetector(d) => d.detect(image_rgb, width, height).map(InferOutput::Faces),
        Engine::Emotion(e) => e.classify(image_rgb, width, height).map(InferOutput::Emotion),
        Engine::Pose(e) => e.estimate(image_rgb, width, height).map(InferOutput::Poses),
    };
    access.complete(result.is_ok())?;
    result
}
