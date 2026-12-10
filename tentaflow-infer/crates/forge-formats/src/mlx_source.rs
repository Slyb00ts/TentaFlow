// ===== File: mlx_source.rs - MLX checkpoints as a source for the existing engine =====
//
// Nothing here is a new inference path. The engine takes weights through one
// interface, `TensorSource`, and this is one implementation of it: MLX affine
// 4-bit repacked into GGML Q4_1, which the CUDA and HIP kernels already
// compute. Everything downstream - scheduler, KV cache, speculation, tiering -
// is untouched and unaware the checkpoint came from MLX.

use crate::safetensors::ShardedSafeTensors;
use crate::{repack_affine_to_q4_1, MlxAffineTensor, MlxParams, MlxQuantConfig};
use forge_types::{DType, ForgeError, QuantKind, Result};
use half::{bf16, f16};

use crate::source::{Fp8Host, NvFp4Host, TensorFetch, TensorSource};

/// Źródło tensorów dla checkpointów MLX.
///
/// Cała obsługa modeli MLX na CUDA i HIP sprowadza się do tego jednego typu.
/// Silnik ma już wszystko: dwadzieścia trzy kernele Q4_1, harmonogram, cache
/// KV, spekulację - i wczytuje wagi wyłącznie przez `TensorSource`. MLX affine
/// 4-bit liczy dokładnie to samo co Q4_1 (`q * skala + przesunięcie` na grupę
/// kolejnych wag), więc brakowało nie kernela, tylko przełożenia bitów.
///
/// Przepakowanie jest po stronie hosta, przy wczytywaniu, i jest sprawdzone co
/// do bitu wobec ścieżki MLX (`forge-formats`, `repack_affine_to_q4_1`).
pub struct MlxSource<'a> {
    st: &'a ShardedSafeTensors,
    cfg: MlxQuantConfig,
}

impl<'a> MlxSource<'a> {
    /// `None`, gdy katalog nie jest checkpointem MLX affine 4-bit - czyli gdy
    /// wagi ma wziąć zwykłe źródło safetensors.
    pub fn detect(config_text: &str, st: &'a ShardedSafeTensors) -> Option<Self> {
        let cfg = serde_json::from_str::<serde_json::Value>(config_text)
            .ok()
            .and_then(|v| MlxQuantConfig::from_config(&v).ok().flatten())
            .filter(|c| c.mode == crate::MlxMode::Affine && c.bits == 4)?;
        Some(Self { st, cfg })
    }

    fn sibling(name: &str, suffix: &str) -> Option<String> {
        name.strip_suffix(".weight").map(|b| format!("{b}{suffix}"))
    }

    /// Bajty tensora jako `u16`, element po elemencie. `cast_slice` tu nie
    /// przejdzie: dane są odwzorowane z pliku i nie muszą być wyrównane.
    fn u16s(&self, name: &str) -> Result<Vec<u16>> {
        let raw = self.st.data(name)?;
        Ok(raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect())
    }

    fn u32s(&self, name: &str) -> Result<Vec<u32>> {
        let raw = self.st.data(name)?;
        Ok(raw
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect())
    }

    /// `None`, gdy tensor nie jest kwantyzowaną trójką.
    fn fetch_quantized(&self, name: &str) -> Result<Option<TensorFetch>> {
        let (Some(scales_name), Some(biases_name)) = (
            Self::sibling(name, ".scales"),
            Self::sibling(name, ".biases"),
        ) else {
            return Ok(None);
        };
        let (Some(packed_t), Some(scales_t)) = (self.st.tensor(name), self.st.tensor(&scales_name))
        else {
            return Ok(None);
        };
        if self.st.tensor(&biases_name).is_none() {
            // Trójka niepełna to nie jest tensor niekwantyzowany, tylko zepsuty
            // checkpoint - cicha zamiana na zwykły odczyt dałaby śmieci.
            return Err(ForgeError::Format(format!(
                "MLX: {name} ma skale, ale nie ma przesunięć"
            )));
        }
        if packed_t.shape.len() != 2 {
            return Err(ForgeError::Format(format!(
                "MLX: {name} ma kształt {:?}, oczekiwano macierzy",
                packed_t.shape
            )));
        }
        let rows = packed_t.shape[0];
        let cols = packed_t.shape[1] * self.cfg.per_word();

        // Typ skal jest własnością KONWERTERA, nie formatu: mlx-lm zapisuje
        // bf16, mlx-whisper f16. Czytany jest więc z pliku, a nie zakładany -
        // pomyłka tutaj daje wynik bez podobieństwa do właściwego.
        let param_dtype = scales_t.dtype;
        let packed = self.u32s(name)?;
        let scales = self.u16s(&scales_name)?;
        let biases = self.u16s(&biases_name)?;
        let (sc_bf, bi_bf, sc_f, bi_f);
        let (scales, biases) = if param_dtype == DType::BF16 {
            sc_bf = scales
                .iter()
                .map(|b| bf16::from_bits(*b))
                .collect::<Vec<_>>();
            bi_bf = biases
                .iter()
                .map(|b| bf16::from_bits(*b))
                .collect::<Vec<_>>();
            (MlxParams::Bf16(&sc_bf), MlxParams::Bf16(&bi_bf))
        } else {
            sc_f = scales
                .iter()
                .map(|b| f16::from_bits(*b))
                .collect::<Vec<_>>();
            bi_f = biases
                .iter()
                .map(|b| f16::from_bits(*b))
                .collect::<Vec<_>>();
            (MlxParams::F16(&sc_f), MlxParams::F16(&bi_f))
        };
        let tensor = MlxAffineTensor {
            packed: &packed,
            scales,
            biases,
            rows,
            cols,
        };
        let blocks = repack_affine_to_q4_1(&tensor, &self.cfg)?;
        Ok(Some((
            blocks,
            DType::F16,
            QuantKind::Q4_1,
            vec![rows, cols],
        )))
    }
}

impl MlxSource<'_> {
    /// Trójka bez konwersji: nibble przepakowane do słów, a skale i
    /// przesunięcia oddane w typie, w jakim leżą w pliku.
    fn affine(&self, name: &str) -> Result<Option<crate::affine::AffineTriple>> {
        let (Some(scales_name), Some(biases_name)) = (
            Self::sibling(name, ".scales"),
            Self::sibling(name, ".biases"),
        ) else {
            return Ok(None);
        };
        let (Some(wi), Some(si)) = (self.st.tensor(name), self.st.tensor(&scales_name)) else {
            return Ok(None);
        };
        if self.st.tensor(&biases_name).is_none() {
            return Ok(None);
        }
        let rows = wi.shape[0];
        let cols = rows_cols_from(wi, self.cfg.per_word())?;
        let packed: Vec<u32> = self
            .st
            .data(name)?
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        Ok(Some(crate::affine::AffineTriple {
            packed,
            high: Vec::new(),
            bits: 4,
            scales: self.st.data(&scales_name)?.to_vec(),
            biases: self.st.data(&biases_name)?.to_vec(),
            param_dtype: si.dtype,
            group: self.cfg.group_size,
            rows,
            cols,
        }))
    }
}

fn rows_cols_from(info: &crate::safetensors::StTensor, per_word: usize) -> Result<usize> {
    Ok(info.shape[1] * per_word)
}

impl TensorSource for MlxSource<'_> {
    fn fetch_affine(&self, name: &str) -> Result<Option<crate::affine::AffineTriple>> {
        self.affine(name)
    }

    fn byte_len(&self, name: &str) -> Option<usize> {
        let info = self.st.tensor(name)?;
        Some(info.numel() * info.dtype.size())
    }

    fn fetch(&self, name: &str) -> Result<TensorFetch> {
        if let Some(found) = self.fetch_quantized(name)? {
            return Ok(found);
        }
        let t = self
            .st
            .tensor(name)
            .ok_or_else(|| ForgeError::Format(format!("missing tensor {name}")))?;
        let data = self.st.data(name)?.to_vec();
        Ok((data, t.dtype, QuantKind::None, t.shape.clone()))
    }

    fn fetch_optional(&self, name: &str) -> Result<Option<TensorFetch>> {
        if self.st.tensor(name).is_none() {
            return Ok(None);
        }
        self.fetch(name).map(Some)
    }

    fn fetch_nvfp4(&self, _name: &str) -> Result<Option<NvFp4Host>> {
        Ok(None)
    }

    fn fetch_fp8(&self, _name: &str) -> Result<Option<Fp8Host>> {
        Ok(None)
    }
}
