// =============================================================================
// Plik: tts/sherpa.rs
// Opis: Adapter sherpa-onnx VITS TTS nad C API (sherpa-rs-sys). Wkompilowany w
//       binarke tentaflow przez Cargo feature `inference-sherpa`. Zaczyna
//       od konfiguracji VITS Piper (model + tokens + opcjonalny espeak-ng-
//       data); generate zwraca surowe sample float32 + sample rate.
// =============================================================================

use anyhow::{anyhow, Context, Result};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tracing::info;

use super::piper_tokens::{generate_tokens_from_piper_json, heal_missing_space_token};
use super::{SynthesizeParams, SynthesizeResult, TtsEngine, TtsModelInfo};

/// **The engine's directory of prepared voices, at the models root.** A
/// voice's files are a Hugging Face repository's and lie in the node's hub
/// cache with every other engine's; what lies here is what the engine made
/// of them for sherpa-onnx (one flat directory a voice: the `.onnx` with the
/// metadata the loader asks for, `tokens.txt`, `espeak-ng-data/`).
fn prepared_voices_dir() -> PathBuf {
    crate::paths::models_root().join("sherpa-onnx")
}

/// Repo HF z gwarantowanym katalogiem `espeak-ng-data/` — uzywany jako shared
/// fallback dla raw Piper voices (ktore maja tylko `<voice>.onnx` + `.onnx.json`,
/// bez espeak data). ~25 MB, sprawdzony bundle.
const ESPEAK_FALLBACK_REPO: &str = "csukuangfj/vits-piper-en_US-amy-medium";

/// Per-voice inference tuning for known-weak community voices. Piper ships
/// models with training-time defaults (noise_scale 0.667, length_scale 1.0),
/// but some fine-tunes trained on tiny datasets articulate poorly there —
/// whole words smear into neighbors (ASR hears "łódź" as "uc"/"łycz").
/// Slower tempo plus less sampling noise stabilizes articulation; measured
/// with a whisper-small round-trip (3/3 clean repetitions vs 0/3 on defaults).
/// Keyed by a fragment of the picked `<voice>.onnx` stem, so multi-voice
/// repos only affect the matching voice.
const VOICE_SYNTH_TUNING: &[(&str, f32, f32)] = &[
    // WitoldG/polish_piper_models — fine-tuned from the en_US lessac
    // checkpoint on ~10 h of speech; mushes [w] („ł”) and soft affricates
    // (ć/dź) at training defaults.
    ("jarvis_wg_glos", 1.3, 0.45),
];

/// Returns `(length_scale, noise_scale)` for a voice stem, if tuned.
fn voice_tuning(model_stem: &str) -> Option<(f32, f32)> {
    VOICE_SYNTH_TUNING
        .iter()
        .find(|(key, _, _)| model_stem.contains(key))
        .map(|(_, ls, ns)| (*ls, *ns))
}

/// **Brings a VITS Piper voice of a Hugging Face repository to the node and
/// prepares it for sherpa-onnx.** The repository's files go to the hub cache
/// through the one store; the prepared directory is laid out from the
/// snapshot. Two kinds of repository are served:
///
/// 1. A sherpa bundle: `<voice>.onnx`, `tokens.txt` and `espeak-ng-data/`.
/// 2. A raw Piper voice: `<voice>.onnx` and `<voice>.onnx.json`. `tokens.txt`
///    is generated from the `phoneme_id_map`, the ONNX metadata the loader
///    asks for is appended to a copy of the model, and `espeak-ng-data/`
///    comes from `ESPEAK_FALLBACK_REPO`.
///
/// A repository of several voices gives one: the alphabetically first
/// `.onnx`. A voice that is prepared is answered without the network.
pub async fn prepare_model(repo_id: &str) -> Result<PathBuf> {
    use crate::hub::model_store::{ModelDownloadSelection, ModelStore};

    let safe_name = repo_id
        .replace('/', "_")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
        .collect::<String>();
    let target = prepared_voices_dir().join(&safe_name);

    if target.join("tokens.txt").exists()
        && target.join("espeak-ng-data").is_dir()
        && find_file_with_ext(&target, ".onnx").is_some()
    {
        info!("[sherpa-onnx] the voice is prepared: {}", target.display());
        // A directory an earlier version prepared may lack the ONNX metadata
        // of a raw Piper voice, or the space phoneme in `tokens.txt`.
        let t = target.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            if let Some(onnx_json) = find_file_with_ext(&t, ".onnx.json") {
                heal_missing_space_token(&t.join("tokens.txt"), &onnx_json)?;
            }
            ensure_piper_onnx_metadata(&t)
        })
        .await
        .context("blocking task panic")??;
        return Ok(target);
    }

    let store = ModelStore::shared();
    let listed = store.listing(repo_id, None).await.map_err(|e| anyhow!(e))?;
    let files = voice_files(repo_id, &listed)?;
    info!("[sherpa-onnx] {repo_id}: {} files of one voice", files.len());
    let named = files.iter().map(|file| file.path.clone()).collect();
    let snapshot = store
        .fetch_to_log(repo_id, None, ModelDownloadSelection::Files(named), None, "tts")
        .await
        .map_err(|e| anyhow!(e))?;
    // A voice needs the eSpeak phonemizer's data: without it there is no sound.
    let espeak = if files.iter().any(|file| file.path.starts_with(ESPEAK_DATA)) {
        None
    } else {
        let under = ModelDownloadSelection::Under(vec![ESPEAK_DATA.trim_end_matches('/').into()]);
        let shared = store
            .fetch_to_log(ESPEAK_FALLBACK_REPO, None, under, None, "tts")
            .await
            .map_err(|e| anyhow!(e))?;
        Some(shared.join(ESPEAK_DATA))
    };

    let laid_out = target.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        lay_out(&snapshot, &files, espeak.as_deref(), &laid_out)?;
        ensure_piper_onnx_metadata(&laid_out)
    })
    .await
    .context("blocking task panic")??;

    Ok(target)
}

/// The directory of the eSpeak data in a repository and in a prepared voice.
const ESPEAK_DATA: &str = "espeak-ng-data/";

/// A file of a voice: its path in the repository and its name in the
/// prepared directory.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VoiceFile {
    path: String,
    name: String,
}

/// **The files of one voice among a repository's paths**: the alphabetically
/// first `.onnx` and what belongs to it. A voice in a directory of the
/// repository is flattened (its files are named without the directory); in a
/// repository that holds several voices side by side, the model and the
/// configuration of the others are left out, while what the voices share
/// (`tokens.txt`, a lexicon, the eSpeak data) is taken.
fn voice_files(repo: &str, listed: &[String]) -> Result<Vec<VoiceFile>> {
    let model = listed
        .iter()
        .filter(|path| path.ends_with(".onnx") && !path.starts_with('.'))
        .min()
        .ok_or_else(|| anyhow!("repository {repo} holds no .onnx file"))?;
    let directory = model.rfind('/').map_or("", |at| &model[..=at]);
    let stem = model.strip_suffix(".onnx").unwrap_or(model);

    let mut files = Vec::new();
    for path in listed {
        if path.starts_with('.') {
            continue;
        }
        let espeak = path.starts_with(ESPEAK_DATA);
        let Some(name) = path.strip_prefix(directory).filter(|name| !name.is_empty()) else {
            if espeak {
                files.push(VoiceFile {
                    path: path.clone(),
                    name: path.clone(),
                });
            }
            continue;
        };
        let of_a_voice = name.ends_with(".onnx") || name.ends_with(".onnx.json");
        let wanted = name == "tokens.txt"
            || of_a_voice
            || espeak
            || name == "lexicon.txt"
            || name == "dict_dir/lexicon.txt";
        if !wanted || (directory.is_empty() && of_a_voice && !path.starts_with(stem)) {
            continue;
        }
        files.push(VoiceFile {
            path: path.clone(),
            name: if espeak { path.clone() } else { name.to_string() },
        });
    }
    let has = |end: &str| files.iter().any(|file| file.name.ends_with(end));
    if !has("tokens.txt") && !has(".onnx.json") {
        anyhow::bail!(
            "repository {repo} has neither tokens.txt nor <voice>.onnx.json: no tokens can be built"
        );
    }
    Ok(files)
}

/// **Lays a voice out for sherpa-onnx from its snapshot.** A file the engine
/// writes later is a copy: the model of a raw Piper voice (metadata is
/// appended to it) and `tokens.txt` (a missing space phoneme is healed in
/// it). Every other file is another name of the cache's bytes where the
/// system gives one, so nothing the engine does can change the hub cache.
fn lay_out(
    snapshot: &Path,
    files: &[VoiceFile],
    shared_espeak: Option<&Path>,
    target: &Path,
) -> Result<()> {
    let raw_piper = files.iter().any(|file| file.name.ends_with(".onnx.json"));
    let tokens = target.join("tokens.txt");
    for file in files.iter().filter(|file| file.name != "tokens.txt") {
        let written_later = file.name.ends_with(".onnx") && raw_piper;
        place(&snapshot.join(&file.path), &target.join(&file.name), written_later)?;
    }
    if let Some(shared) = shared_espeak {
        place_directory(shared, &target.join(ESPEAK_DATA.trim_end_matches('/')))?;
    }

    // `tokens.txt` last: a voice is taken for prepared once it is there, so a
    // preparation that stopped half-way is done again.
    match files.iter().find(|file| file.name == "tokens.txt") {
        Some(file) => place(&snapshot.join(&file.path), &tokens, true)?,
        None => {
            let onnx_json = find_file_with_ext(target, ".onnx.json")
                .ok_or_else(|| anyhow!("no <voice>.onnx.json in {}", target.display()))?;
            info!("[sherpa-onnx] generating tokens.txt from {}", onnx_json.display());
            generate_tokens_from_piper_json(&onnx_json, &tokens)?;
        }
    }
    Ok(())
}

/// One file of the cache under a name of the prepared directory: a copy
/// where the engine writes it later, else a hard link (the cache's link is
/// followed first, so the name is the blob's), and a copy where the system
/// gives no link.
fn place(from: &Path, to: &Path, written_later: bool) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create dir {}", parent.display()))?;
    }
    let blob = std::fs::canonicalize(from).with_context(|| format!("read {}", from.display()))?;
    if to.exists() {
        std::fs::remove_file(to).with_context(|| format!("replace {}", to.display()))?;
    }
    if !written_later && std::fs::hard_link(&blob, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(&blob, to)
        .with_context(|| format!("copy {} -> {}", blob.display(), to.display()))?;
    Ok(())
}

/// A directory of the cache, file by file, under the prepared directory.
fn place_directory(from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from).with_context(|| format!("read dir {}", from.display()))? {
        let entry = entry?;
        let (source, name) = (entry.path(), to.join(entry.file_name()));
        if source.is_dir() {
            place_directory(&source, &name)?;
        } else if source.is_file() {
            place(&source, &name, false)?;
        }
    }
    Ok(())
}

/// Raw Piper voices (`<voice>.onnx` + `<voice>.onnx.json`) nie maja metadanych
/// ONNX, ktorych wymaga loader VITS w sherpa-onnx (`sample_rate`, `n_speakers`,
/// `language`, `comment`). Bez nich `OfflineTtsVitsModel::Init` rzuca
/// "'sample_rate' does not exist in the metadata". Wstrzykujemy je raz, czytajac
/// wartosci z `<voice>.onnx.json` (Piper config) i dopisujac `metadata_props` do
/// protobuf modelu. Idempotentne (marker per voice). Voices z formatu
/// sherpa-bundle (bez `.onnx.json`) pomijamy — maja juz metadane.
fn ensure_piper_onnx_metadata(dir: &Path) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let onnx = entry.path();
        let Some(name) = onnx.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".onnx") || name.ends_with(".onnx.json") {
            continue;
        }
        let json = dir.join(format!("{name}.json"));
        if !json.exists() {
            continue;
        }
        let marker = dir.join(format!("{name}.sherpa-meta"));
        if marker.exists() {
            continue;
        }
        let meta = piper_metadata_from_json(&json)?;
        append_onnx_metadata(&onnx, &meta)
            .with_context(|| format!("wstrzykiwanie metadanych VITS do {}", onnx.display()))?;
        std::fs::write(&marker, b"1").ok();
        info!(
            "[sherpa-onnx] wstrzyknieto metadane VITS do {}",
            onnx.display()
        );
    }
    Ok(())
}

/// Buduje wpisy metadanych VITS z Piper `<voice>.onnx.json`. Wszystkie wartosci
/// sa stringami — ONNX `metadata_props` to mapa string→string, sherpa parsuje
/// inty z napisow.
fn piper_metadata_from_json(json_path: &Path) -> Result<Vec<(String, String)>> {
    let bytes =
        std::fs::read(json_path).with_context(|| format!("read {}", json_path.display()))?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("parse json {}", json_path.display()))?;

    let sample_rate = v
        .get("audio")
        .and_then(|a| a.get("sample_rate"))
        .and_then(|x| x.as_i64())
        .unwrap_or(22050);
    let n_speakers = v
        .get("num_speakers")
        .and_then(|x| x.as_i64())
        .unwrap_or(1)
        .max(1);
    let voice = v
        .get("espeak")
        .and_then(|e| e.get("voice"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    // `language` jest wymagane przez sherpa (brak defaultu); spadamy na espeak
    // voice gdy Piper json nie ma `language.code`.
    let language = v
        .get("language")
        .and_then(|l| l.get("code"))
        .and_then(|x| x.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if voice.is_empty() {
                "unknown".to_string()
            } else {
                voice.clone()
            }
        });

    Ok(vec![
        ("model_type".to_string(), "vits".to_string()),
        // `comment` musi zawierac "piper" — sherpa po tym wykrywa is_piper i
        // wlacza espeak phonemizer + interspersed blanks.
        ("comment".to_string(), "piper".to_string()),
        ("language".to_string(), language),
        ("voice".to_string(), voice),
        ("sample_rate".to_string(), sample_rate.to_string()),
        ("n_speakers".to_string(), n_speakers.to_string()),
        // Piper trenuje z blank tokenami; sherpa default 0 dalby zly prozodyjnie
        // / niezrozumialy dzwiek.
        ("add_blank".to_string(), "1".to_string()),
    ])
}

/// Dopisuje wpisy `metadata_props` (ModelProto field 14) na koniec
/// zserializowanego ONNX. Protobuf scala powtarzalne pola dopisane na koncu
/// wiadomosci, wiec nie musimy parsowac/przepisywac calego ModelProto. Raw Piper
/// `.onnx` nie ma `metadata_props`, wiec nie powstaja duplikaty kluczy.
fn append_onnx_metadata(onnx_path: &Path, entries: &[(String, String)]) -> Result<()> {
    let mut bytes =
        std::fs::read(onnx_path).with_context(|| format!("read {}", onnx_path.display()))?;
    for (key, value) in entries {
        // StringStringEntryProto { key = field 1, value = field 2 }
        let mut entry = Vec::new();
        pb_string_field(&mut entry, 1, key);
        pb_string_field(&mut entry, 2, value);
        // ModelProto.metadata_props = field 14 (length-delimited message)
        pb_len_field(&mut bytes, 14, &entry);
    }
    // Written beside the model and renamed over it: whole or unchanged, and
    // never through another name of the same bytes.
    let partial = onnx_path.with_extension("onnx.partial");
    std::fs::write(&partial, &bytes)
        .and_then(|()| std::fs::rename(&partial, onnx_path))
        .with_context(|| format!("write {}", onnx_path.display()))?;
    Ok(())
}

fn pb_varint(buf: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n != 0 {
            buf.push(byte | 0x80);
        } else {
            buf.push(byte);
            break;
        }
    }
}

fn pb_string_field(buf: &mut Vec<u8>, field: u64, s: &str) {
    pb_varint(buf, (field << 3) | 2);
    pb_varint(buf, s.len() as u64);
    buf.extend_from_slice(s.as_bytes());
}

fn pb_len_field(buf: &mut Vec<u8>, field: u64, data: &[u8]) {
    pb_varint(buf, (field << 3) | 2);
    pb_varint(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

/// Instancja `SherpaOnnxOfflineTts` z modelem VITS. Konfiguracje C budujemy od
/// wyzerowanych struktur, tak jak przyklady sherpa-onnx (`memset` = wartosci
/// domyslne), wiec pola dopisywane w kolejnych wersjach C API nie psuja
/// kompilacji i dostaja swoje wartosci domyslne.
struct VitsTts {
    tts: *const sherpa_rs_sys::SherpaOnnxOfflineTts,
}

// SAFETY: sherpa-onnx pozwala uzywac instancji TTS z dowolnego watku; dostep
// jest i tak serializowany przez Mutex w SherpaTtsEngine.
unsafe impl Send for VitsTts {}

struct VitsParams<'a> {
    model: &'a Path,
    tokens: &'a Path,
    /// Katalog `espeak-ng-data`; `None` gdy voice go nie potrzebuje.
    data_dir: Option<&'a Path>,
    length_scale: f32,
    noise_scale: f32,
    noise_scale_w: f32,
    num_threads: i32,
}

fn c_path(path: &Path) -> Result<CString> {
    CString::new(path.to_string_lossy().into_owned())
        .with_context(|| format!("sciezka z bajtem NUL: {}", path.display()))
}

impl VitsTts {
    fn new(p: VitsParams<'_>) -> Result<Self> {
        let model = c_path(p.model)?;
        let tokens = c_path(p.tokens)?;
        let data_dir = match p.data_dir {
            Some(dir) => c_path(dir)?,
            None => CString::default(),
        };
        let provider = CString::new("cpu").expect("static provider name");
        // SAFETY: wszystkie struktury to POD z C API, zero to ich wartosc
        // domyslna; wskazniki na CString zyja do konca wywolania Create, ktore
        // kopiuje konfiguracje.
        let tts = unsafe {
            let mut config: sherpa_rs_sys::SherpaOnnxOfflineTtsConfig = std::mem::zeroed();
            config.max_num_sentences = 1;
            config.model.num_threads = p.num_threads;
            config.model.provider = provider.as_ptr();
            config.model.vits.model = model.as_ptr();
            config.model.vits.tokens = tokens.as_ptr();
            config.model.vits.data_dir = data_dir.as_ptr();
            config.model.vits.length_scale = p.length_scale;
            config.model.vits.noise_scale = p.noise_scale;
            config.model.vits.noise_scale_w = p.noise_scale_w;
            sherpa_rs_sys::SherpaOnnxCreateOfflineTts(&config)
        };
        if tts.is_null() {
            anyhow::bail!(
                "sherpa-onnx nie utworzyl TTS dla {} (zly model lub tokens)",
                p.model.display()
            );
        }
        Ok(Self { tts })
    }

    /// Synteza jednego tekstu; zwraca sample float32 i sample rate modelu.
    fn generate(&mut self, text: &str, sid: i32, speed: f32) -> Result<(Vec<f32>, u32)> {
        let text = CString::new(text).context("tekst z bajtem NUL")?;
        // SAFETY: `self.tts` jest zywa instancja; zwrocony bufor audio nalezy
        // do nas i zwalniamy go po skopiowaniu probek.
        unsafe {
            let audio =
                sherpa_rs_sys::SherpaOnnxOfflineTtsGenerate(self.tts, text.as_ptr(), sid, speed);
            if audio.is_null() {
                anyhow::bail!("sherpa-onnx nie zwrocil audio");
            }
            let a = &*audio;
            let result = if a.n < 0 || a.samples.is_null() {
                Err(anyhow!("sherpa-onnx zwrocil puste audio"))
            } else {
                let samples = std::slice::from_raw_parts(a.samples, a.n as usize).to_vec();
                Ok((samples, a.sample_rate as u32))
            };
            sherpa_rs_sys::SherpaOnnxDestroyOfflineTtsGeneratedAudio(audio);
            result
        }
    }
}

impl Drop for VitsTts {
    fn drop(&mut self) {
        // SAFETY: instancja utworzona w `new`, zwalniana dokladnie raz.
        unsafe { sherpa_rs_sys::SherpaOnnxDestroyOfflineTts(self.tts) };
    }
}

/// Embedded TTS engine wokol sherpa-onnx VITS Piper. Loaduje model z
/// katalogu zawierajacego `<model>.onnx` + `tokens.txt` + opcjonalnie
/// `espeak-ng-data/` (wymagane dla wiekszosci VITS Piper voices).
pub struct SherpaTtsEngine {
    inner: Mutex<Option<VitsTts>>,
    model_info: Mutex<Option<TtsModelInfo>>,
    /// Podpowiedz ktory voice wybrac z wielogłosowego repo (np. preset
    /// `vits-piper-pl_PL-jarvis_wg_glos-medium`). `load_model` preferuje
    /// `<voice>.onnx`, ktorego stem jest zawarty w tej podpowiedzi; bez niej
    /// (lub gdy brak dopasowania) bierze pierwszy `.onnx` w katalogu.
    voice_hint: Mutex<Option<String>>,
}

impl Default for SherpaTtsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SherpaTtsEngine {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            model_info: Mutex::new(None),
            voice_hint: Mutex::new(None),
        }
    }

    /// Ustawia podpowiedz voice (preset/model_name) przed `load_model`.
    pub fn set_voice_hint(&self, hint: Option<&str>) {
        *self.voice_hint.lock().unwrap() = hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
}

/// Wybiera `<voice>.onnx` z katalogu pasujacy do podpowiedzi voice (stem pliku
/// zawarty w `hint`, np. `pl_PL-jarvis_wg_glos-medium` w
/// `vits-piper-pl_PL-jarvis_wg_glos-medium`). Bez dopasowania spada na pierwszy
/// `.onnx` — zachowanie dla single-voice repo.
fn pick_onnx_for_voice(dir: &Path, hint: Option<&str>) -> Option<PathBuf> {
    if let Some(hint) = hint {
        let entries = std::fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !name.ends_with(".onnx") || name.ends_with(".onnx.json") {
                continue;
            }
            let stem = name.trim_end_matches(".onnx");
            if !stem.is_empty() && hint.contains(stem) {
                return Some(path);
            }
        }
    }
    find_file_with_ext(dir, ".onnx")
}

/// Znajduje pierwszy plik o danym suffix w katalogu (przyklad: `.onnx` /
/// `tokens.txt`). Zwraca pelna sciezke albo None.
fn find_file_with_ext(dir: &Path, ext: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    // Specjalny przypadek: szukajac `.onnx` chcemy wykluczyc `.onnx.json`,
    // bo to plik konfiguracyjny Pipera, nie model.
    let exclude_onnx_json = ext == ".onnx";
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if exclude_onnx_json && name.ends_with(".onnx.json") {
                    continue;
                }
                if name.ends_with(ext) {
                    return Some(path);
                }
            }
        }
    }
    None
}

impl TtsEngine for SherpaTtsEngine {
    fn backend_name(&self) -> &str {
        "sherpa-onnx"
    }

    fn load_model(&mut self, model_dir: &Path) -> Result<TtsModelInfo> {
        let hint = self.voice_hint.lock().unwrap().clone();
        let model_path = pick_onnx_for_voice(model_dir, hint.as_deref())
            .ok_or_else(|| anyhow!("brak pliku .onnx w {}", model_dir.display()))?;
        let tokens_path = model_dir.join("tokens.txt");
        if !tokens_path.exists() {
            anyhow::bail!("brak tokens.txt w {}", model_dir.display());
        }
        let espeak_dir = model_dir.join("espeak-ng-data");

        let model_stem = model_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let (length_scale, noise_scale) = voice_tuning(&model_stem).unwrap_or((1.0, 0.667));

        let tts = VitsTts::new(VitsParams {
            model: &model_path,
            tokens: &tokens_path,
            data_dir: espeak_dir.exists().then_some(espeak_dir.as_path()),
            length_scale,
            noise_scale,
            noise_scale_w: 0.8,
            num_threads: 2,
        })?;
        // Sample rate poznajemy po pierwszej syntezie — ustawiamy domyslny
        // VITS 22050 Hz; faktyczna wartosc dopowiada SynthesizeResult.
        let info = TtsModelInfo {
            name: model_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("vits")
                .to_string(),
            backend: "sherpa-onnx".to_string(),
            sample_rate: 22050,
            speakers: 1,
        };

        *self.inner.lock().unwrap() = Some(tts);
        *self.model_info.lock().unwrap() = Some(info.clone());
        Ok(info)
    }

    fn synthesize(&self, params: SynthesizeParams) -> Result<SynthesizeResult> {
        let mut guard = self.inner.lock().unwrap();
        let tts = guard.as_mut().ok_or_else(|| anyhow!("model not loaded"))?;
        let (samples, sample_rate) = tts.generate(&params.text, params.speaker_id, params.speed)?;
        Ok(SynthesizeResult {
            samples,
            sample_rate,
        })
    }

    fn model_info(&self) -> Option<&TtsModelInfo> {
        // Mutex nie pozwala na safe & — caller dostaje clone przez load_model.
        // Zwracamy None zeby nie naruszac borrow rules; w praktyce caller
        // trzyma zwrocony info z load_model.
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), b"\x08\x07").unwrap();
    }

    #[test]
    fn pick_onnx_for_voice_prefers_matching_voice() {
        let dir = tempfile::tempdir().unwrap();
        // Wielogłosowe repo — kilka voices obok siebie.
        touch(dir.path(), "pl_PL-jarvis_wg_glos-medium.onnx");
        touch(dir.path(), "pl_PL-justyna_wg_glos-medium.onnx");
        touch(dir.path(), "pl_PL-zenski_wg_glos-medium.onnx");
        // Piper config sibling — picker musi go pomijac (to nie model).
        touch(dir.path(), "pl_PL-jarvis_wg_glos-medium.onnx.json");

        let picked =
            pick_onnx_for_voice(dir.path(), Some("vits-piper-pl_PL-jarvis_wg_glos-medium"))
                .expect("powinien znalezc voice");
        assert_eq!(
            picked.file_name().and_then(|s| s.to_str()),
            Some("pl_PL-jarvis_wg_glos-medium.onnx"),
            "voice hint musi wybrac Jarvisa, nie pierwszy z dysku"
        );
    }

    #[test]
    fn pick_onnx_for_voice_falls_back_without_hint_or_match() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "only-voice.onnx");
        // Brak hinta → pierwszy .onnx.
        assert!(pick_onnx_for_voice(dir.path(), None).is_some());
        // Hint bez dopasowania → tez fallback na pierwszy (single-voice repo).
        assert!(pick_onnx_for_voice(dir.path(), Some("nieistniejacy-voice")).is_some());
    }

    fn names(files: &[VoiceFile]) -> Vec<(&str, &str)> {
        files
            .iter()
            .map(|file| (file.path.as_str(), file.name.as_str()))
            .collect()
    }

    /// **One voice of a repository**: a bundle whole, the first voice of a
    /// directory flattened, and of voices side by side only the first one's
    /// model and configuration with what they share.
    #[test]
    fn one_voice_is_chosen_of_a_repositorys_paths() {
        let listed = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let bundle = listed(&[
            ".gitattributes",
            "README.md",
            "en_US-amy-medium.onnx",
            "espeak-ng-data/phontab",
            "espeak-ng-data/lang/en",
            "tokens.txt",
        ]);
        assert_eq!(
            names(&voice_files("o/bundle", &bundle).unwrap()),
            [
                ("en_US-amy-medium.onnx", "en_US-amy-medium.onnx"),
                ("espeak-ng-data/phontab", "espeak-ng-data/phontab"),
                ("espeak-ng-data/lang/en", "espeak-ng-data/lang/en"),
                ("tokens.txt", "tokens.txt"),
            ]
        );

        let in_directories = listed(&[
            "pl/b/b.onnx",
            "pl/b/b.onnx.json",
            "pl/a/a.onnx",
            "pl/a/a.onnx.json",
            "pl/a/MODEL_CARD",
            "espeak-ng-data/phontab",
        ]);
        assert_eq!(
            names(&voice_files("o/dirs", &in_directories).unwrap()),
            [
                ("pl/a/a.onnx", "a.onnx"),
                ("pl/a/a.onnx.json", "a.onnx.json"),
                ("espeak-ng-data/phontab", "espeak-ng-data/phontab"),
            ]
        );

        let side_by_side = listed(&[
            "pl_PL-zenski.onnx",
            "pl_PL-zenski.onnx.json",
            "pl_PL-jarvis.onnx",
            "pl_PL-jarvis.onnx.json",
            "lexicon.txt",
        ]);
        assert_eq!(
            names(&voice_files("o/flat", &side_by_side).unwrap()),
            [
                ("pl_PL-jarvis.onnx", "pl_PL-jarvis.onnx"),
                ("pl_PL-jarvis.onnx.json", "pl_PL-jarvis.onnx.json"),
                ("lexicon.txt", "lexicon.txt"),
            ]
        );

        assert!(voice_files("o/none", &listed(&["README.md"])).is_err());
        assert!(voice_files("o/no-tokens", &listed(&["a.onnx"])).is_err());
    }

    /// **Preparing a voice never changes the hub cache.** A raw Piper voice's
    /// model and `tokens.txt` are copies (the engine writes them); the rest
    /// is another name of the cache's bytes. Fails if the model is linked:
    /// the metadata would be appended to the blob.
    #[cfg(unix)]
    #[test]
    fn a_prepared_voice_leaves_the_cache_as_it_was() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        let snapshot = dir.path().join("snapshots/commit");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::create_dir_all(snapshot.join("espeak-ng-data")).unwrap();
        let config = br#"{"audio":{"sample_rate":22050},"espeak":{"voice":"pl"},
            "num_speakers":1,"phoneme_id_map":{"_":[0],"a":[1]," ":[2]}}"#;
        let held: [(&str, &str, &[u8]); 3] = [
            ("v.onnx", "b1", b"onnx-bytes"),
            ("v.onnx.json", "b2", config),
            ("espeak-ng-data/phontab", "b3", b"phontab"),
        ];
        let mut files = Vec::new();
        for (path, blob, bytes) in held {
            std::fs::write(blobs.join(blob), bytes).unwrap();
            std::os::unix::fs::symlink(blobs.join(blob), snapshot.join(path)).unwrap();
            files.push(VoiceFile {
                path: path.to_string(),
                name: path.to_string(),
            });
        }
        let target = dir.path().join("prepared");
        lay_out(&snapshot, &files, None, &target).unwrap();
        ensure_piper_onnx_metadata(&target).unwrap();

        assert_eq!(std::fs::read(blobs.join("b1")).unwrap(), b"onnx-bytes");
        let prepared = std::fs::read(target.join("v.onnx")).unwrap();
        assert!(prepared.starts_with(b"onnx-bytes") && prepared.len() > 10);
        assert!(target.join("tokens.txt").is_file());
        let inode = |path: std::path::PathBuf| std::fs::metadata(path).unwrap().ino();
        assert_eq!(
            inode(target.join("espeak-ng-data/phontab")),
            inode(blobs.join("b3")),
            "the eSpeak data is the cache's own bytes"
        );
        assert_ne!(inode(target.join("v.onnx")), inode(blobs.join("b1")));
    }

    /// **The embedded voices speak from the node's hub cache**: a sherpa
    /// bundle and a raw Piper voice. The repository's files lie in the hub's
    /// layout, the prepared voice under the models root, and every large
    /// blob still holds the bytes its name says after the engine prepared
    /// and loaded the voice.
    #[tokio::test]
    #[ignore = "needs the network (about 200 MB from the hub)"]
    async fn the_embedded_voices_speak_from_the_nodes_hub_cache() {
        let root = crate::paths::TestModelsRoot::new();
        for repo in [
            "csukuangfj/vits-piper-pl_PL-gosia-medium",
            "WitoldG/polish_piper_models",
        ] {
            let dir = prepare_model(repo).await.unwrap();
            assert!(dir.starts_with(root.dir.path().join("sherpa-onnx")), "{dir:?}");
            let mut engine = SherpaTtsEngine::new();
            engine.load_model(&dir).unwrap();
            let spoken = engine
                .synthesize(SynthesizeParams {
                    text: "Dzisiaj rano spadł pierwszy śnieg i całe miasto zrobiło się białe."
                        .to_string(),
                    language: Some("pl".to_string()),
                    ..Default::default()
                })
                .unwrap();
            println!(
                "LIVE_SHERPA {repo}: {} samples at {} Hz",
                spoken.samples.len(),
                spoken.sample_rate
            );
            assert!(spoken.samples.len() > spoken.sample_rate as usize);

            let cached = root
                .dir
                .path()
                .join(format!("models--{}", repo.replace('/', "--")));
            assert!(cached.join("refs/main").is_file());
            let mut large = 0;
            for blob in std::fs::read_dir(cached.join("blobs")).unwrap().flatten() {
                let name = blob.file_name().to_string_lossy().into_owned();
                if name.len() == 64 {
                    large += 1;
                    let bytes = crate::hub::model_store::sha256_of(&blob.path()).unwrap();
                    assert_eq!(bytes, name, "{repo}: a blob the engine changed");
                }
            }
            assert!(large > 0, "{repo}: the model is a large file");
            // prepared once: the second answer needs no hub
            assert_eq!(prepare_model(repo).await.unwrap(), dir);
        }
    }

    #[test]
    fn voice_tuning_hits_jarvis_stem_only() {
        assert_eq!(
            voice_tuning("pl_PL-jarvis_wg_glos-medium"),
            Some((1.3, 0.45))
        );
        assert_eq!(voice_tuning("en_US-amy-medium"), None);
        assert_eq!(voice_tuning("pl_PL-gosia-medium"), None);
    }
}
