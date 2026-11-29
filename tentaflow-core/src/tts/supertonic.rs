// =============================================================================
// Plik: tts/supertonic.rs
// Opis: Embedded TtsEngine dla Supertonic (Supertone/supertonic-3) przez ONNX
//       Runtime (`ort`, load-dynamic). Pipeline flow-matching: tokenizer ->
//       duration_predictor -> text_encoder -> sample_noisy_latent ->
//       vector_estimator (petla `total_step`) -> vocoder. Multilingual (31
//       jezykow + `na`), wybor glosu przez voice_styles/*.json. Desktop:
//       Linux/macOS/Windows. iOS jest osobna faza (tu nieobslugiwany).
// =============================================================================

#![cfg(feature = "inference-supertonic")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use ndarray::{Array, Array3};
use ort::session::Session;
use ort::value::Value;
use rand_distr::{Distribution, Normal};
use regex::Regex;
use serde::Deserialize;
use tracing::info;
use unicode_normalization::UnicodeNormalization;

use super::{SynthesizeParams, SynthesizeResult, TtsEngine, TtsModelInfo};

/// Lista jezykow wspieranych przez Supertonic. Tekst jest owijany tagiem
/// `<lang>...</lang>`; lang spoza listy jest odrzucany (model nie ma embeddingu).
const AVAILABLE_LANGS: &[&str] = &[
    "en", "ko", "ja", "ar", "bg", "cs", "da", "de", "el", "es", "et", "fi", "fr", "hi", "hr", "hu",
    "id", "it", "lt", "lv", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "tr", "uk", "vi", "na",
];

/// Domyslny jezyk gdy request nie poda `language` (multilingual model wymaga
/// taga). Spojny z `DEFAULT_VOICE` ponizej.
const DEFAULT_LANG: &str = "en";

/// Domyslny voice preset uzywany gdy ani request, ani voice_hint nie wskaze
/// glosu i `load_model` nie znajdzie konkretnego pliku.
const DEFAULT_VOICE: &str = "M1";

/// Liczba krokow solvera flow-matching (vector_estimator). Wyzej = lepsza
/// jakosc, wolniej; 10 daje wyrazniejsza mowe niz referencyjne 8.
const TOTAL_STEP: usize = 10;

/// Domyslny mnoznik tempa (duration /= speed). Wyzszy = szybsza mowa.
const DEFAULT_SPEED: f32 = 1.2;

/// Cisza wstawiana miedzy chunkami (sekundy) przy laczeniu dlugiego tekstu.
const SILENCE_DURATION: f32 = 0.3;

/// Maksymalna dlugosc chunku w znakach. ko/ja maja gestszy zapis -> krotszy
/// limit (120), reszta 300.
const MAX_CHUNK_LEN_DEFAULT: usize = 300;
const MAX_CHUNK_LEN_CJK: usize = 120;

const ABBREVIATIONS: &[&str] = &[
    "Dr.", "Mr.", "Mrs.", "Ms.", "Prof.", "Sr.", "Jr.", "St.", "Ave.", "Rd.", "Blvd.", "Dept.",
    "Inc.", "Ltd.", "Co.", "Corp.", "etc.", "vs.", "i.e.", "e.g.", "Ph.D.",
];

fn is_valid_lang(lang: &str) -> bool {
    AVAILABLE_LANGS.contains(&lang)
}

// =============================================================================
// Konfiguracja (tts.json) i voice style (voice_styles/*.json)
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
struct Config {
    ae: AeConfig,
    ttl: TtlConfig,
}

#[derive(Debug, Clone, Deserialize)]
struct AeConfig {
    sample_rate: i32,
    base_chunk_size: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct TtlConfig {
    chunk_compress_factor: i32,
    latent_dim: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct VoiceStyleData {
    style_ttl: StyleComponent,
    style_dp: StyleComponent,
}

#[derive(Debug, Clone, Deserialize)]
struct StyleComponent {
    data: Vec<Vec<Vec<f32>>>,
    dims: Vec<usize>,
}

/// Voice style spłaszczony do dwoch tensorow gotowych jako wejscia ONNX.
struct Style {
    ttl: Array3<f32>,
    dp: Array3<f32>,
}

/// Parses one voice style JSON and flattens `data` (nested
/// `Vec<Vec<Vec<f32>>>`) into an `Array3` of the shape `dims` names. `bsz=1`:
/// the embedded engine synthesizes one text at a time. `origin` names the
/// style in an error.
fn parse_voice_style(bytes: &[u8], origin: &str) -> Result<Style> {
    let data: VoiceStyleData =
        serde_json::from_slice(bytes).with_context(|| format!("parse {origin}"))?;
    let ttl = flatten_style(&data.style_ttl).with_context(|| format!("style_ttl of {origin}"))?;
    let dp = flatten_style(&data.style_dp).with_context(|| format!("style_dp of {origin}"))?;
    Ok(Style { ttl, dp })
}

fn flatten_style(c: &StyleComponent) -> Result<Array3<f32>> {
    if c.dims.len() != 3 {
        bail!("oczekiwano 3 wymiarow, otrzymano {:?}", c.dims);
    }
    let (d0, d1, d2) = (c.dims[0], c.dims[1], c.dims[2]);
    let mut flat = Vec::with_capacity(d0 * d1 * d2);
    for batch in &c.data {
        for row in batch {
            for &v in row {
                flat.push(v);
            }
        }
    }
    if flat.len() != d0 * d1 * d2 {
        bail!(
            "rozmiar danych {} != iloczyn dims {}x{}x{}",
            flat.len(),
            d0,
            d1,
            d2
        );
    }
    Array3::from_shape_vec((d0, d1, d2), flat).context("Array3::from_shape_vec")
}

// =============================================================================
// Tokenizer (czysty Rust)
// =============================================================================

/// Indekser unicode: plaska tablica dlugosci 65536, `indexer[codepoint]` ->
/// token_id (lub -1 gdy poza tablica / brak mapowania).
struct UnicodeProcessor {
    indexer: Vec<i64>,
}

impl UnicodeProcessor {
    fn new(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let indexer: Vec<i64> =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        Ok(Self { indexer })
    }

    /// Preprocess + mapowanie codepoint -> token_id. Zwraca `text_ids`
    /// (`[len]`, bsz=1 owijane przez caller) oraz `text_mask` `[1,1,len]`.
    fn call(&self, text: &str, lang: &str) -> Result<(Vec<i64>, Array3<f32>)> {
        let processed = preprocess_text(text, lang)?;
        let len = processed.chars().count();

        let mut ids = vec![0i64; len];
        for (j, ch) in processed.chars().enumerate() {
            let cp = ch as usize;
            ids[j] = if cp < self.indexer.len() {
                self.indexer[cp]
            } else {
                -1
            };
        }
        let mask = length_to_mask(len, len);
        Ok((ids, mask))
    }
}

/// Normalizacja tekstu zgodna z referencyjnym pipeline'em: NFKD, usuniecie
/// emoji, normalizacja myslnikow/cudzyslowow, `@ -> " at "`, scalanie spacji,
/// dolozenie kropki gdy brak koncowej interpunkcji, owiniecie tagiem jezyka.
fn preprocess_text(text: &str, lang: &str) -> Result<String> {
    let mut text: String = text.nfkd().collect();

    let emoji_pattern = Regex::new(
        r"[\x{1F600}-\x{1F64F}\x{1F300}-\x{1F5FF}\x{1F680}-\x{1F6FF}\x{1F700}-\x{1F77F}\x{1F780}-\x{1F7FF}\x{1F800}-\x{1F8FF}\x{1F900}-\x{1F9FF}\x{1FA00}-\x{1FA6F}\x{1FA70}-\x{1FAFF}\x{2600}-\x{26FF}\x{2700}-\x{27BF}\x{1F1E6}-\x{1F1FF}]+",
    )
    .expect("staly regex emoji");
    text = emoji_pattern.replace_all(&text, "").to_string();

    let replacements = [
        ("\u{2013}", "-"),
        ("\u{2011}", "-"),
        ("\u{2014}", "-"),
        ("_", " "),
        ("\u{201C}", "\""),
        ("\u{201D}", "\""),
        ("\u{2018}", "'"),
        ("\u{2019}", "'"),
        ("\u{00B4}", "'"),
        ("`", "'"),
        ("[", " "),
        ("]", " "),
        ("|", " "),
        ("/", " "),
        ("#", " "),
        ("\u{2192}", " "),
        ("\u{2190}", " "),
    ];
    for (from, to) in &replacements {
        text = text.replace(from, to);
    }

    for symbol in &["\u{2665}", "\u{2606}", "\u{2661}", "\u{00A9}", "\\"] {
        text = text.replace(symbol, "");
    }

    for (from, to) in &[
        ("@", " at "),
        ("e.g.,", "for example, "),
        ("i.e.,", "that is, "),
    ] {
        text = text.replace(from, to);
    }

    text = Regex::new(r" ,")
        .unwrap()
        .replace_all(&text, ",")
        .to_string();
    text = Regex::new(r" \.")
        .unwrap()
        .replace_all(&text, ".")
        .to_string();
    text = Regex::new(r" !")
        .unwrap()
        .replace_all(&text, "!")
        .to_string();
    text = Regex::new(r" \?")
        .unwrap()
        .replace_all(&text, "?")
        .to_string();
    text = Regex::new(r" ;")
        .unwrap()
        .replace_all(&text, ";")
        .to_string();
    text = Regex::new(r" :")
        .unwrap()
        .replace_all(&text, ":")
        .to_string();
    text = Regex::new(r" '")
        .unwrap()
        .replace_all(&text, "'")
        .to_string();

    while text.contains("\"\"") {
        text = text.replace("\"\"", "\"");
    }
    while text.contains("''") {
        text = text.replace("''", "'");
    }
    while text.contains("``") {
        text = text.replace("``", "`");
    }

    text = Regex::new(r"\s+")
        .unwrap()
        .replace_all(&text, " ")
        .to_string();
    text = text.trim().to_string();

    if !text.is_empty() {
        let ends_with_punct =
            Regex::new(r#"[.!?;:,'"\u{201C}\u{201D}\u{2018}\u{2019})\]}…。」』】〉》›»]$"#)
                .unwrap();
        if !ends_with_punct.is_match(&text) {
            text.push('.');
        }
    }

    if !is_valid_lang(lang) {
        bail!("nieobslugiwany jezyk '{lang}' dla Supertonic (dostepne: {AVAILABLE_LANGS:?})");
    }

    Ok(format!("<{lang}>{text}</{lang}>"))
}

/// Maska dlugosci `[1,1,max_len]` — 1.0 dla pierwszych `len` pozycji.
fn length_to_mask(len: usize, max_len: usize) -> Array3<f32> {
    let mut mask = Array3::<f32>::zeros((1, 1, max_len));
    for j in 0..len.min(max_len) {
        mask[[0, 0, j]] = 1.0;
    }
    mask
}

// =============================================================================
// Chunking dlugiego tekstu
// =============================================================================

/// Dzieli tekst na chunki <= `max_len` znakow: akapity -> zdania -> przecinki
/// -> slowa. Zachowuje granice zdan (pomijajac skroty z `ABBREVIATIONS`).
fn chunk_text(text: &str, max_len: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return vec![String::new()];
    }

    let para_re = Regex::new(r"\n\s*\n").unwrap();
    let mut chunks = Vec::new();

    for para in para_re.split(text) {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if para.len() <= max_len {
            chunks.push(para.to_string());
            continue;
        }

        let mut current = String::new();
        for sentence in split_sentences(para) {
            let sentence = sentence.trim();
            if sentence.is_empty() {
                continue;
            }
            let sentence_len = sentence.len();
            if sentence_len > max_len {
                if !current.is_empty() {
                    chunks.push(std::mem::take(&mut current).trim().to_string());
                }
                split_oversized_sentence(sentence, max_len, &mut current, &mut chunks);
                continue;
            }
            if current.len() + sentence_len + 1 > max_len && !current.is_empty() {
                chunks.push(std::mem::take(&mut current).trim().to_string());
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(sentence);
        }
        if !current.is_empty() {
            chunks.push(current.trim().to_string());
        }
    }

    if chunks.is_empty() {
        vec![String::new()]
    } else {
        chunks
    }
}

/// Zdanie dluzsze niz `max_len`: tnie po przecinkach, a zbyt dlugie czesci po
/// spacjach. Mutuje `current` (bufor laczacy krotkie czesci) i `chunks`.
fn split_oversized_sentence(
    sentence: &str,
    max_len: usize,
    current: &mut String,
    chunks: &mut Vec<String>,
) {
    for part in sentence.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.len() > max_len {
            let mut word_chunk = String::new();
            for word in part.split_whitespace() {
                if word_chunk.len() + word.len() + 1 > max_len && !word_chunk.is_empty() {
                    chunks.push(std::mem::take(&mut word_chunk).trim().to_string());
                }
                if !word_chunk.is_empty() {
                    word_chunk.push(' ');
                }
                word_chunk.push_str(word);
            }
            if !word_chunk.is_empty() {
                chunks.push(word_chunk.trim().to_string());
            }
        } else {
            if current.len() + part.len() + 2 > max_len && !current.is_empty() {
                chunks.push(std::mem::take(current).trim().to_string());
            }
            if !current.is_empty() {
                current.push_str(", ");
            }
            current.push_str(part);
        }
    }
}

/// Dzieli akapit na zdania po `[.!?]\s+`. Regex Rust nie ma lookbehind, wiec
/// granice konczace sie skrotem (np. "Dr.") sa scalane z nastepnym zdaniem.
fn split_sentences(text: &str) -> Vec<String> {
    let re = Regex::new(r"([.!?])\s+").unwrap();
    let matches: Vec<_> = re.find_iter(text).collect();
    if matches.is_empty() {
        return vec![text.to_string()];
    }

    let mut sentences = Vec::new();
    let mut last_end = 0;
    for m in matches {
        let before_punc = text[last_end..m.start()].trim();
        let punct = &text[m.start()..m.start() + 1];
        let is_abbrev = ABBREVIATIONS
            .iter()
            .any(|abbrev| format!("{before_punc}{punct}").ends_with(abbrev));
        if !is_abbrev {
            sentences.push(text[last_end..m.end()].to_string());
            last_end = m.end();
        }
    }
    if last_end < text.len() {
        sentences.push(text[last_end..].to_string());
    }
    if sentences.is_empty() {
        vec![text.to_string()]
    } else {
        sentences
    }
}

// =============================================================================
// Latent (czysty Rust)
// =============================================================================

/// Losuje `noisy_latent [1,latent_dim_val,latent_len]` ~ Normal(0,1) i maskuje.
/// `latent_dim_val = latent_dim * chunk_compress`, `chunk_size = base_chunk_size
/// * chunk_compress`, `latent_len = ceil(duration*sample_rate / chunk_size)`.
fn sample_noisy_latent(
    duration: f32,
    sample_rate: i32,
    base_chunk_size: i32,
    chunk_compress: i32,
    latent_dim: i32,
) -> (Array3<f32>, Array3<f32>) {
    let wav_len = (duration * sample_rate as f32) as usize;
    let chunk_size = (base_chunk_size * chunk_compress) as usize;
    let latent_len = wav_len.div_ceil(chunk_size);
    let latent_dim_val = (latent_dim * chunk_compress) as usize;

    let latent_mask = length_to_mask(latent_len, latent_len);

    let normal = Normal::new(0.0f32, 1.0f32).expect("Normal(0,1) zawsze poprawny");
    let mut rng = rand::rng();

    let mut noisy = Array3::<f32>::zeros((1, latent_dim_val, latent_len));
    for d in 0..latent_dim_val {
        for t in 0..latent_len {
            noisy[[0, d, t]] = normal.sample(&mut rng) * latent_mask[[0, 0, t]];
        }
    }
    (noisy, latent_mask)
}

// =============================================================================
// Sesje ONNX + stan silnika
// =============================================================================

/// Zaladowane sesje ONNX + tokenizer + config + voice style. Trzymane razem,
/// bo `Session::run` wymaga `&mut`, a `synthesize(&self,...)` — calosc jest
/// pod jednym Mutexem (synteza i tak jest sekwencyjna na jeden engine).
struct Loaded {
    cfg: Config,
    processor: UnicodeProcessor,
    dp: Session,
    text_enc: Session,
    vector_est: Session,
    vocoder: Session,
    style: Style,
    /// Aktualnie zaladowany voice preset (np. `M1`). Pozwala wykryc, czy
    /// `synthesize` zazadalo innego glosu i przeladowac tylko `style`.
    voice: String,
}

impl Loaded {
    /// Pelny pipeline dla jednego chunku tekstu. Zwraca (wav, duration_sec).
    fn infer_chunk(&mut self, text: &str, lang: &str, speed: f32) -> Result<(Vec<f32>, f32)> {
        let (text_ids, text_mask) = self.processor.call(text, lang)?;
        let len = text_ids.len();
        let text_ids_arr =
            Array::from_shape_vec((1, len), text_ids).context("Array text_ids [1,len]")?;

        let sample_rate = self.cfg.ae.sample_rate;

        // 1. duration_predictor.
        let duration = {
            let text_ids_value = Value::from_array(text_ids_arr.clone())?;
            let style_dp_value = Value::from_array(self.style.dp.clone())?;
            let text_mask_value = Value::from_array(text_mask.clone())?;
            let out = self.dp.run(ort::inputs! {
                "text_ids" => &text_ids_value,
                "style_dp" => &style_dp_value,
                "text_mask" => &text_mask_value,
            })?;
            let (_, data) = out["duration"].try_extract_tensor::<f32>()?;
            let raw = *data.first().ok_or_else(|| anyhow!("puste duration"))?;
            raw / speed
        };

        // 2. text_encoder.
        let style_ttl_value = Value::from_array(self.style.ttl.clone())?;
        let text_emb = {
            let text_ids_value = Value::from_array(text_ids_arr.clone())?;
            let text_mask_value = Value::from_array(text_mask.clone())?;
            let out = self.text_enc.run(ort::inputs! {
                "text_ids" => &text_ids_value,
                "style_ttl" => &style_ttl_value,
                "text_mask" => &text_mask_value,
            })?;
            let (shape, data) = out["text_emb"].try_extract_tensor::<f32>()?;
            Array3::from_shape_vec(
                (shape[0] as usize, shape[1] as usize, shape[2] as usize),
                data.to_vec(),
            )
            .context("Array3 text_emb")?
        };

        // 3. sample_noisy_latent.
        let (mut xt, latent_mask) = sample_noisy_latent(
            duration,
            sample_rate,
            self.cfg.ae.base_chunk_size,
            self.cfg.ttl.chunk_compress_factor,
            self.cfg.ttl.latent_dim,
        );

        // 4. vector_estimator — petla flow-matching. Solver jest w grafie:
        //    kazdy krok przyjmuje xt + indeks kroku i zwraca nowy xt.
        let total_step_arr = Array::from_elem(1, TOTAL_STEP as f32);
        for step in 0..TOTAL_STEP {
            let current_step_arr = Array::from_elem(1, step as f32);
            let xt_value = Value::from_array(xt.clone())?;
            let text_emb_value = Value::from_array(text_emb.clone())?;
            let latent_mask_value = Value::from_array(latent_mask.clone())?;
            let text_mask_value = Value::from_array(text_mask.clone())?;
            let current_step_value = Value::from_array(current_step_arr)?;
            let total_step_value = Value::from_array(total_step_arr.clone())?;

            let out = self.vector_est.run(ort::inputs! {
                "noisy_latent" => &xt_value,
                "text_emb" => &text_emb_value,
                "style_ttl" => &style_ttl_value,
                "latent_mask" => &latent_mask_value,
                "text_mask" => &text_mask_value,
                "current_step" => &current_step_value,
                "total_step" => &total_step_value,
            })?;
            let (shape, data) = out["denoised_latent"].try_extract_tensor::<f32>()?;
            xt = Array3::from_shape_vec(
                (shape[0] as usize, shape[1] as usize, shape[2] as usize),
                data.to_vec(),
            )
            .context("Array3 denoised_latent")?;
        }

        // 5. vocoder.
        let wav = {
            let latent_value = Value::from_array(xt)?;
            let out = self.vocoder.run(ort::inputs! {
                "latent" => &latent_value,
            })?;
            let (_, data) = out["wav_tts"].try_extract_tensor::<f32>()?;
            data.to_vec()
        };

        // Przytnij do duration*sample_rate (vocoder dopelnia do pelnego chunku).
        let wav_len = (sample_rate as f32 * duration) as usize;
        let trimmed = wav[..wav_len.min(wav.len())].to_vec();
        Ok((trimmed, duration))
    }

    /// Synteza calego tekstu: chunking -> per-chunk infer -> sklejenie z cisza.
    fn synthesize(&mut self, text: &str, lang: &str, speed: f32) -> Result<Vec<f32>> {
        let max_len = if lang == "ko" || lang == "ja" {
            MAX_CHUNK_LEN_CJK
        } else {
            MAX_CHUNK_LEN_DEFAULT
        };
        let chunks = chunk_text(text, max_len);
        let sample_rate = self.cfg.ae.sample_rate;

        let mut wav_cat: Vec<f32> = Vec::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let (wav, _dur) = self.infer_chunk(chunk, lang, speed)?;
            if i > 0 {
                let silence_len = (SILENCE_DURATION * sample_rate as f32) as usize;
                wav_cat.extend(std::iter::repeat_n(0.0f32, silence_len));
            }
            wav_cat.extend_from_slice(&wav);
        }
        Ok(wav_cat)
    }
}

// =============================================================================
// The model's files (Supertone/supertonic-3)
// =============================================================================

/// The repository's directory of the four ONNX graphs, `tts.json` and
/// `unicode_indexer.json`.
const MODEL_DIRECTORY: &str = "onnx";

/// The repository's directory of voice presets, one `<voice>.json` each.
const VOICES_DIRECTORY: &str = "voice_styles";

/// The repository's voice presets (5 female + 5 male).
const VOICE_PRESETS: &[&str] = &["F1", "F2", "F3", "F4", "F5", "M1", "M2", "M3", "M4", "M5"];

/// The "Jarvis" voice (a voice clone) this binary carries: a voice of every
/// model directory, read from memory, never written beside the repository's
/// files.
const JARVIS_VOICE: &str = "jarvis";
const JARVIS_VOICE_STYLE: &[u8] = include_bytes!("../../assets/voices/supertonic/jarvis.json");

/// **The model's files, in the node's one hub cache**: the repository's
/// `onnx/` and `voice_styles/` as the repository lays them out. The answer is
/// the snapshot directory, which [`SupertonicTtsEngine`] loads as it is; an
/// engine that fetched the repository before (TentaForge, a container) left
/// these same files.
pub async fn prepare_model(repo_id: &str) -> Result<PathBuf> {
    let directories = vec![MODEL_DIRECTORY.to_string(), VOICES_DIRECTORY.to_string()];
    crate::hub::model_store::ModelStore::shared()
        .fetch_to_log(
            repo_id,
            None,
            crate::hub::model_store::ModelDownloadSelection::Under(directories),
            None,
            "tts",
        )
        .await
        .map_err(|e| anyhow!("download {repo_id}: {e}"))
}

// =============================================================================
// TtsEngine impl
// =============================================================================

pub struct SupertonicTtsEngine {
    loaded: Mutex<Option<Loaded>>,
    info: Mutex<Option<TtsModelInfo>>,
    /// The model directory `load_model` was given: a voice asked for later is
    /// read from its `voice_styles/`.
    model_dir: Mutex<Option<PathBuf>>,
    /// The deploy preset's voice (`M1`). `load_model` picks the voice by
    /// [`pick_voice`].
    voice_hint: Mutex<Option<String>>,
}

impl Default for SupertonicTtsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SupertonicTtsEngine {
    pub fn new() -> Self {
        Self {
            loaded: Mutex::new(None),
            info: Mutex::new(None),
            model_dir: Mutex::new(None),
            voice_hint: Mutex::new(None),
        }
    }

    /// Ustawia podpowiedz voice (preset id) przed `load_model`. Z `vits-piper`-
    /// stylu hint wyciagamy stem `M1`/`F2`, jezeli zawarty w stringu.
    pub fn set_voice_hint(&self, hint: Option<&str>) {
        *self.voice_hint.lock().unwrap() = hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
}

/// The voices of a model directory: the repository's `voice_styles/*.json`
/// by name, and the Jarvis voice this binary carries.
fn voice_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join(VOICES_DIRECTORY))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
        .filter_map(|path| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .filter(|name| name != JARVIS_VOICE)
        .collect();
    names.sort();
    names.push(JARVIS_VOICE.to_string());
    names
}

/// **The voice a hint names.** The exact name first (`M1`), then a voice whose
/// name the hint contains (a preset may wrap it, `supertonic-3-m1`; longer
/// names first, so `m10` is never read as `m1`), then DEFAULT_VOICE, then the
/// first voice of the directory.
fn pick_voice(dir: &Path, hint: Option<&str>) -> String {
    let available = voice_names(dir);
    if let Some(hint) = hint {
        if let Some(exact) = available
            .iter()
            .find(|name| name.eq_ignore_ascii_case(hint))
        {
            return exact.clone();
        }
        let hint = hint.to_ascii_lowercase();
        let mut by_length: Vec<&String> = available.iter().collect();
        by_length.sort_by_key(|name| std::cmp::Reverse(name.len()));
        if let Some(contained) = by_length
            .into_iter()
            .find(|name| hint.contains(&name.to_ascii_lowercase()))
        {
            return contained.clone();
        }
    }
    if let Some(default) = available.iter().find(|name| *name == DEFAULT_VOICE) {
        return default.clone();
    }
    available[0].clone()
}

/// The style of a voice [`pick_voice`] named.
fn load_voice(dir: &Path, name: &str) -> Result<Style> {
    if name == JARVIS_VOICE {
        return parse_voice_style(JARVIS_VOICE_STYLE, JARVIS_VOICE);
    }
    let path = dir.join(VOICES_DIRECTORY).join(format!("{name}.json"));
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    parse_voice_style(&bytes, &path.display().to_string())
}

/// `ort` runs in `load-dynamic` mode, so it needs to locate `libonnxruntime` at
/// runtime. We set `ORT_DYLIB_PATH` once — the runtime already mapped into the
/// process first, then the binary dir and standard locations — so a deploy
/// needs no env wiring.
fn ensure_ort_dylib() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // The runtime sherpa-onnx linked wins, even over ORT_DYLIB_PATH: any
        // other copy would be a second ONNX Runtime in the process.
        if let Some(mapped) = crate::inference::onnxruntime::mapped_onnxruntime() {
            std::env::set_var("ORT_DYLIB_PATH", &mapped);
            tracing::info!("[supertonic] ORT_DYLIB_PATH -> {} (already mapped)", mapped.display());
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
        // Katalogi z linkera (`LD_LIBRARY_PATH` / `DYLD_*`) — deploy uruchamia
        // binarke z `native-libs/<platform>/lib-dynamic` na tej liscie, gdzie
        // lezy (czesto wylacznie wersjonowany) libonnxruntime.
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

        // Najpierw dokladna nazwa (`libonnxruntime.so`), potem wersjonowana
        // (`libonnxruntime.so.1.22.0`) — native-libs dostarcza tylko wersjonowany
        // plik, wiec bez tego fallbacku ort load-dynamic nie znajduje runtime'u.
        let found = search_dirs.iter().map(|d| d.join(libname)).find(|p| p.exists())
            .or_else(|| find_versioned_dylib(&search_dirs, libname));
        if let Some(found) = found {
            std::env::set_var("ORT_DYLIB_PATH", &found);
            tracing::info!("[supertonic] ORT_DYLIB_PATH -> {}", found.display());
        } else {
            tracing::warn!(
                "[supertonic] nie znaleziono {libname} (ani wersjonowanego) — ort load-dynamic zawiedzie"
            );
        }
    });
}

/// Szuka wersjonowanego `<libname>.<ver>` (np. `libonnxruntime.so.1.22.0`) w
/// podanych katalogach — `ensure_ort_dylib` probuje go gdy brak dokladnej nazwy.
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

impl SupertonicTtsEngine {
    /// Builds the four sessions from a model directory (a snapshot of the
    /// repository: `onnx/` and `voice_styles/`) and loads the voice. Apart
    /// from `load_model`, since a voice change at run time uses it too.
    fn build_loaded(&self, model_dir: &Path) -> Result<(Loaded, String)> {
        ensure_ort_dylib();
        let graphs = model_dir.join(MODEL_DIRECTORY);
        let cfg_bytes = std::fs::read(graphs.join("tts.json"))
            .with_context(|| format!("no tts.json in {}", graphs.display()))?;
        let cfg: Config = serde_json::from_slice(&cfg_bytes).context("parse tts.json")?;

        let processor = UnicodeProcessor::new(&graphs.join("unicode_indexer.json"))?;

        let session = |name: &str| -> Result<Session> {
            let path = graphs.join(name);
            Session::builder()
                .context("Session::builder")?
                .commit_from_file(&path)
                .with_context(|| format!("commit ONNX {}", path.display()))
        };
        let dp = session("duration_predictor.onnx")?;
        let text_enc = session("text_encoder.onnx")?;
        let vector_est = session("vector_estimator.onnx")?;
        let vocoder = session("vocoder.onnx")?;

        let hint = self.voice_hint.lock().unwrap().clone();
        let voice_name = pick_voice(model_dir, hint.as_deref());
        let style = load_voice(model_dir, &voice_name)?;

        Ok((
            Loaded {
                cfg,
                processor,
                dp,
                text_enc,
                vector_est,
                vocoder,
                style,
                voice: voice_name.clone(),
            },
            voice_name,
        ))
    }
}

impl TtsEngine for SupertonicTtsEngine {
    fn backend_name(&self) -> &str {
        "supertonic"
    }

    fn load_model(&mut self, model_dir: &Path) -> Result<TtsModelInfo> {
        let (loaded, voice_name) = self.build_loaded(model_dir)?;
        let info = TtsModelInfo {
            name: format!("supertonic-{voice_name}"),
            backend: "supertonic".to_string(),
            sample_rate: loaded.cfg.ae.sample_rate as u32,
            speakers: VOICE_PRESETS.len() as u32,
        };
        *self.loaded.lock().unwrap() = Some(loaded);
        *self.info.lock().unwrap() = Some(info.clone());
        *self.model_dir.lock().unwrap() = Some(model_dir.to_path_buf());
        info!("[supertonic] model zaladowany (voice {voice_name})");
        Ok(info)
    }

    fn synthesize(&self, params: SynthesizeParams) -> Result<SynthesizeResult> {
        let lang = params.language.as_deref().unwrap_or(DEFAULT_LANG);
        let speed = if params.speed > 0.0 {
            params.speed
        } else {
            DEFAULT_SPEED
        };

        let mut guard = self.loaded.lock().unwrap();
        let loaded = guard.as_mut().ok_or_else(|| anyhow!("model not loaded"))?;

        // Zmiana glosu w locie: gdy request wskaze inny voice niz zaladowany,
        // przeladuj tylko `style` (sesje ONNX sa niezalezne od glosu).
        if let Some(req_voice) = params.voice.as_deref().filter(|v| !v.is_empty()) {
            if req_voice != loaded.voice {
                let dir = self.model_dir.lock().unwrap().clone();
                if let Some(dir) = dir {
                    let voice = pick_voice(&dir, Some(req_voice));
                    loaded.style = load_voice(&dir, &voice)?;
                    loaded.voice = voice;
                }
            }
        }

        let samples = loaded.synthesize(&params.text, lang, speed)?;
        let sample_rate = loaded.cfg.ae.sample_rate as u32;
        Ok(SynthesizeResult {
            samples,
            sample_rate,
        })
    }

    fn model_info(&self) -> Option<&TtsModelInfo> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A voice is a file of the repository's `voice_styles/`, by name, or
    /// the Jarvis voice from memory**: nothing is written beside the
    /// repository's files, so the model directory can be a hub snapshot.
    #[test]
    fn a_voice_is_picked_by_name_and_jarvis_needs_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let voices = dir.path().join(VOICES_DIRECTORY);
        std::fs::create_dir_all(&voices).unwrap();
        for name in ["M10", "F2", "M1"] {
            std::fs::write(voices.join(format!("{name}.json")), b"{}").unwrap();
        }
        std::fs::write(voices.join("notes.txt"), b"").unwrap();
        assert_eq!(voice_names(dir.path()), ["F2", "M1", "M10", "jarvis"]);
        assert_eq!(pick_voice(dir.path(), Some("m1")), "M1");
        assert_eq!(pick_voice(dir.path(), Some("supertonic-3-m10")), "M10");
        assert_eq!(pick_voice(dir.path(), Some("supertonic-3-f2")), "F2");
        assert_eq!(pick_voice(dir.path(), Some("Jarvis")), "jarvis");
        assert_eq!(pick_voice(dir.path(), Some("nobody")), DEFAULT_VOICE);
        assert_eq!(pick_voice(dir.path(), None), DEFAULT_VOICE);

        let jarvis = load_voice(dir.path(), JARVIS_VOICE).unwrap();
        assert!(!jarvis.ttl.is_empty() && !jarvis.dp.is_empty());
        assert!(!voices.join("jarvis.json").exists(), "read from memory");
        assert!(
            load_voice(dir.path(), "M1").is_err(),
            "a file is read as a style"
        );

        // A directory without voices still has the one this binary carries.
        let bare = tempfile::tempdir().unwrap();
        assert_eq!(pick_voice(bare.path(), Some("M1")), "jarvis");
    }

    /// **The embedded engine speaks from the node's hub cache**: the model
    /// directory is the repository's snapshot, as the repository lays it out.
    #[tokio::test]
    #[ignore = "needs the network (400 MB from the hub) and ONNX Runtime"]
    async fn the_embedded_engine_speaks_from_the_nodes_hub_cache() {
        let root = crate::paths::TestModelsRoot::new();
        let dir = prepare_model("Supertone/supertonic-3").await.unwrap();
        assert!(dir.starts_with(
            root.dir
                .path()
                .join("models--Supertone--supertonic-3/snapshots")
        ));
        assert!(dir.join("onnx/vocoder.onnx").is_file());
        let mut engine = SupertonicTtsEngine::new();
        engine.set_voice_hint(Some("supertonic-3-f1"));
        let info = engine.load_model(&dir).unwrap();
        assert_eq!(info.name, "supertonic-F1");

        let say = |voice: &str| {
            engine
                .synthesize(SynthesizeParams {
                    text: "The quick brown fox jumps over the lazy dog.".to_string(),
                    language: Some("en".to_string()),
                    voice: Some(voice.to_string()),
                    ..Default::default()
                })
                .unwrap()
        };
        let female = say("F1");
        let jarvis = say("jarvis");
        println!(
            "LIVE_SUPERTONIC F1={} jarvis={} samples at {} Hz",
            female.samples.len(),
            jarvis.samples.len(),
            female.sample_rate
        );
        assert!(female.samples.len() > female.sample_rate as usize);
        assert!(jarvis.samples.len() > jarvis.sample_rate as usize);
        assert!(
            std::fs::read_dir(dir.join(VOICES_DIRECTORY))
                .unwrap()
                .flatten()
                .all(|voice| voice.file_name() != "jarvis.json"),
            "nothing is written into the snapshot"
        );
    }

    #[test]
    fn preprocess_wraps_lang_tag_and_adds_period() {
        let out = preprocess_text("Witaj swiecie", "pl").unwrap();
        assert!(out.starts_with("<pl>"), "tag jezyka: {out}");
        assert!(out.ends_with("</pl>"));
        assert!(out.contains("."), "kropka dolozona: {out}");
    }

    #[test]
    fn preprocess_rejects_unknown_lang() {
        assert!(preprocess_text("hi", "xx").is_err());
    }

    #[test]
    fn preprocess_replaces_at_and_strips_emoji() {
        let out = preprocess_text("mail@x \u{1F600}", "en").unwrap();
        assert!(out.contains(" at "), "@ -> ' at ': {out}");
        assert!(!out.contains('\u{1F600}'), "emoji usuniete: {out}");
    }

    #[test]
    fn chunk_text_splits_long_paragraphs() {
        let long = "Zdanie pierwsze. ".repeat(40);
        let chunks = chunk_text(&long, 300);
        assert!(chunks.len() > 1, "dlugi tekst dzielony na chunki");
        assert!(chunks.iter().all(|c| c.len() <= 320));
    }

    #[test]
    fn length_to_mask_marks_prefix() {
        let m = length_to_mask(3, 5);
        assert_eq!(m[[0, 0, 0]], 1.0);
        assert_eq!(m[[0, 0, 2]], 1.0);
        assert_eq!(m[[0, 0, 3]], 0.0);
    }

    #[test]
    fn sample_noisy_latent_shapes_and_mask() {
        let (noisy, mask) = sample_noisy_latent(0.5, 44100, 512, 6, 24);
        assert_eq!(noisy.shape()[1], 144, "latent_dim_val = 24*6");
        let latent_len = noisy.shape()[2];
        assert_eq!(mask.shape()[2], latent_len);
        // Zamaskowane pozycje (wszystkie tu aktywne) => brak zerowania w prefiksie.
        assert!(latent_len > 0);
    }
}
