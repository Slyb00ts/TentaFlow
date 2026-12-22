// =============================================================================
// Plik: mtp.rs
// Opis: Typowane wagi MTP i stan draftu NextN korzystający ze wspólnej puli KV.
// Przykład: MtpWeights::load(descriptor, params, loader, embedding, output)
// =============================================================================

use std::sync::Arc;

use forge_formats::{Hyperparams, MtpDescriptor, MtpWeightRole};
use forge_hal::{DevBuffer, Device, Event, Pool, Stream};
use forge_kernels::{Kernels, Nvfp4GgufLayout};
use forge_types::{ForgeError, MemKind, Result};

use crate::kv::{KvCache, SeqKv};
use crate::weights::{
    AttnWeights, DenseFfn, DevWeight, GateUpWeights, LayerFfn, LayerMixer, LayerWeights, QkvWeights,
};

/// Adapter źródła tensorów używany przez loader MTP niezależnie od GGUF i safetensors.
pub trait MtpTensorLoader {
    fn matrix(&mut self, name: &str, rows: usize, cols: usize) -> Result<DevWeight>;
    /// Ładuje macierz i GWARANTUJE Q8_0 na urządzeniu, przekwantowując z
    /// formatu pliku, jeżeli trzeba. Używane wyłącznie dla `eh_proj`: cała
    /// ścieżka MTP (`mtp_prepare_f16`, `mtp_project_joined_q8_f16`) czyta ją
    /// jednym kernelem Q8_0, a checkpointy Q4_K trzymają tę jedną macierz w
    /// Q4_K. Przekwantowanie kosztuje tu 26 MiB VRAM na całą głowę i jest
    /// tańsze niż drugi komplet kerneli o innej arytmetyce.
    fn matrix_q8(&mut self, name: &str, rows: usize, cols: usize) -> Result<DevWeight>;
    fn vector(&mut self, name: &str, len: usize) -> Result<DevBuffer>;
}

pub struct MtpLayerWeights {
    pub eh_proj: DevWeight,
    pub enorm: DevBuffer,
    pub hnorm: DevBuffer,
    pub shared_head_norm: DevBuffer,
    pub block: LayerWeights,
}

pub enum MtpEmbedding {
    Device(DevWeight),
    HostF16,
}

impl MtpEmbedding {
    pub fn mode(&self) -> &'static str {
        match self {
            MtpEmbedding::Device(_) => "device",
            MtpEmbedding::HostF16 => "host",
        }
    }
}

pub struct MtpWeights {
    pub descriptor: MtpDescriptor,
    pub shares_target_embedding: bool,
    /// Jeden staged wiersz embeddingu używany jako wejście kernela MTP.
    pub token_embedding: DevBuffer,
    pub embedding: MtpEmbedding,
    /// Waga współdzieląca alokacje LM headu targetu.
    pub output: DevWeight,
    /// Opcjonalna, stratna kopia headu używana wyłącznie do propozycji draftu.
    pub draft_output: Option<DevWeight>,
    pub layers: Vec<MtpLayerWeights>,
}

impl MtpWeights {
    pub fn runtime_supported(&self) -> bool {
        let [layer] = self.layers.as_slice() else {
            return false;
        };
        let LayerMixer::Attention(attention) = &layer.block.mixer else {
            return false;
        };
        let LayerFfn::Dense(ffn) = &layer.block.ffn else {
            return false;
        };
        matches!(&layer.eh_proj, DevWeight::Q8_0 { .. })
            && matches!(&attention.attn_qkv, QkvWeights::Split { .. })
            && matches!(&ffn.gate_up, GateUpWeights::Split { .. })
            && matches!(
                &self.embedding,
                MtpEmbedding::HostF16
                    | MtpEmbedding::Device(DevWeight::F16 { .. })
                    | MtpEmbedding::Device(DevWeight::Q8_0 { .. })
                    | MtpEmbedding::Device(DevWeight::Q4K { .. })
                    | MtpEmbedding::Device(DevWeight::NvFp4Gguf {
                        layout: Nvfp4GgufLayout::RowMajor36,
                        ..
                    })
            )
            && !matches!(
                &self.output,
                DevWeight::NvFp4 { .. } | DevWeight::NvFp4Gguf { .. }
            )
    }

    pub fn load(
        descriptor: &MtpDescriptor,
        params: &Hyperparams,
        loader: &mut dyn MtpTensorLoader,
        target_embedding: &DevBuffer,
        embedding: MtpEmbedding,
        target_output: &DevWeight,
    ) -> Result<Self> {
        if descriptor.block_count == 0 || descriptor.layers.len() != descriptor.block_count {
            return Err(ForgeError::Format(format!(
                "MTP: block_count={} nie odpowiada liczbie map warstw {}",
                descriptor.block_count,
                descriptor.layers.len()
            )));
        }
        let embedding_bytes = params
            .hidden_size
            .checked_mul(2)
            .ok_or_else(|| ForgeError::Format("MTP: przepełnienie rozmiaru embeddingu".into()))?;
        if target_embedding.len() < embedding_bytes {
            return Err(ForgeError::Format(format!(
                "MTP: staged embedding targetu ma {} bajtów, wymagano {embedding_bytes}",
                target_embedding.len()
            )));
        }
        if target_output.rows() != params.vocab_size || target_output.cols() != params.hidden_size {
            return Err(ForgeError::Format(format!(
                "MTP: LM head targetu ma kształt [{}, {}], wymagano [{}, {}]",
                target_output.rows(),
                target_output.cols(),
                params.vocab_size,
                params.hidden_size
            )));
        }
        let first_layer = descriptor.layers.first().ok_or_else(|| {
            ForgeError::Format("MTP: deskryptor nie zawiera mapy pierwszej warstwy".into())
        })?;
        let shares_target_embedding = !first_layer.contains_key(&MtpWeightRole::Embedding)
            && descriptor.share_target_embedding;
        let embedding = match first_layer.get(&MtpWeightRole::Embedding) {
            Some(name) => {
                MtpEmbedding::Device(loader.matrix(name, params.vocab_size, params.hidden_size)?)
            }
            None if descriptor.share_target_embedding => embedding,
            None => {
                return Err(ForgeError::Format(
                    "MTP: brak dedykowanego embeddingu i jawnego fallbacku targetu".into(),
                ))
            }
        };
        let output = match first_layer.get(&MtpWeightRole::SharedHead) {
            Some(name) => loader.matrix(name, params.vocab_size, params.hidden_size)?,
            None if descriptor.share_target_output => share_weight(target_output),
            None => {
                return Err(ForgeError::Format(
                    "MTP: brak dedykowanego shared headu i jawnego fallbacku targetu".into(),
                ))
            }
        };
        if output.rows() != params.vocab_size || output.cols() != params.hidden_size {
            return Err(ForgeError::Format(format!(
                "MTP: shared head ma kształt [{}, {}], wymagano [{}, {}]",
                output.rows(),
                output.cols(),
                params.vocab_size,
                params.hidden_size
            )));
        }
        if let MtpEmbedding::Device(weight) = &embedding {
            if weight.rows() != params.vocab_size || weight.cols() != params.hidden_size {
                return Err(ForgeError::Format(format!(
                    "MTP: embedding targetu ma kształt [{}, {}], wymagano [{}, {}]",
                    weight.rows(),
                    weight.cols(),
                    params.vocab_size,
                    params.hidden_size
                )));
            }
        }

        let hidden = params.hidden_size;
        let q_dim = params.n_heads * params.head_dim;
        let q_rows = if params.attn_gated { 2 * q_dim } else { q_dim };
        let kv_dim = params.n_kv_heads * params.head_dim;
        let inter = params.intermediate_size;
        let mut layers = Vec::with_capacity(descriptor.block_count);
        for (index, names) in descriptor.layers.iter().enumerate() {
            // The speculation head repeats the trunk's block, so a mixture trunk
            // gives it a mixture block - and this loader builds a dense one. It
            // is refused HERE, where the native MTP runtime is assembled, rather
            // than at the descriptor: a checkpoint whose head this runtime
            // cannot compute is still a checkpoint whose trunk it can.
            if names.contains_key(&MtpWeightRole::FfnGateExps) {
                return Err(ForgeError::Unsupported(format!(
                    "MTP: warstwa {index} niesie ekspertów, a natywny runtime MTP \
                     liczy tylko blok gęsty"
                )));
            }
            let name = |role| {
                names.get(&role).map(String::as_str).ok_or_else(|| {
                    ForgeError::Format(format!("MTP: warstwa {index} nie ma roli {role:?}"))
                })
            };
            let q_norm = names
                .get(&MtpWeightRole::AttnQNorm)
                .map(|tensor| loader.vector(tensor, params.head_dim))
                .transpose()?;
            let k_norm = names
                .get(&MtpWeightRole::AttnKNorm)
                .map(|tensor| loader.vector(tensor, params.head_dim))
                .transpose()?;
            let block = LayerWeights {
                hc_attn: None,
                hc_ffn: None,
                // Głowa MTP nie ma norm sandwich ani skali warstwy.
                post_attn_norm: None,
                post_ffw_norm: None,
                layer_output_scale: None,
                attn_norm: loader.vector(name(MtpWeightRole::AttnNorm)?, hidden)?,
                ffn_norm: loader.vector(name(MtpWeightRole::FfnNorm)?, hidden)?,
                mixer: LayerMixer::Attention(Box::new(AttnWeights {
                    v_norm: None,
                    attn_gate: None,
                    q_norm,
                    k_norm,
                    attn_qkv: QkvWeights::Split {
                        q: loader.matrix(name(MtpWeightRole::AttnQ)?, q_rows, hidden)?,
                        k: loader.matrix(name(MtpWeightRole::AttnK)?, kv_dim, hidden)?,
                        v: loader.matrix(name(MtpWeightRole::AttnV)?, kv_dim, hidden)?,
                    },
                    attn_o: loader.matrix(name(MtpWeightRole::AttnO)?, hidden, q_dim)?,
                })),
                ffn: LayerFfn::Dense(DenseFfn {
                    gate_up: GateUpWeights::Split {
                        gate: loader.matrix(name(MtpWeightRole::FfnGate)?, inter, hidden)?,
                        up: loader.matrix(name(MtpWeightRole::FfnUp)?, inter, hidden)?,
                    },
                    down: loader.matrix(name(MtpWeightRole::FfnDown)?, hidden, inter)?,
                }),
            };
            layers.push(MtpLayerWeights {
                eh_proj: loader.matrix_q8(name(MtpWeightRole::EhProj)?, hidden, 2 * hidden)?,
                enorm: loader.vector(name(MtpWeightRole::ENorm)?, hidden)?,
                hnorm: loader.vector(name(MtpWeightRole::HNorm)?, hidden)?,
                shared_head_norm: loader.vector(name(MtpWeightRole::SharedHeadNorm)?, hidden)?,
                block,
            });
        }

        Ok(Self {
            descriptor: descriptor.clone(),
            shares_target_embedding,
            token_embedding: target_embedding.clone(),
            embedding,
            output,
            draft_output: None,
            layers,
        })
    }
}

fn share_weight(weight: &DevWeight) -> DevWeight {
    match weight {
        DevWeight::Fp8Row {
            buf,
            scales,
            rows,
            cols,
        } => DevWeight::Fp8Row {
            buf: buf.clone(),
            scales: scales.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::F16 { buf, rows, cols } => DevWeight::F16 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q8_0 { buf, rows, cols } => DevWeight::Q8_0 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q4K { buf, rows, cols } => DevWeight::Q4K {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q6K { buf, rows, cols } => DevWeight::Q6K {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q5K { buf, rows, cols } => DevWeight::Q5K {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q3K { buf, rows, cols } => DevWeight::Q3K {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q2K { buf, rows, cols } => DevWeight::Q2K {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q4_0 { buf, rows, cols } => DevWeight::Q4_0 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q4_1 { buf, rows, cols } => DevWeight::Q4_1 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q5_0 { buf, rows, cols } => DevWeight::Q5_0 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Q5_1 { buf, rows, cols } => DevWeight::Q5_1 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq4Nl { buf, rows, cols } => DevWeight::Iq4Nl {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq4Xs { buf, rows, cols } => DevWeight::Iq4Xs {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Mxfp4 { buf, rows, cols } => DevWeight::Mxfp4 {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq2Xs { buf, rows, cols } => DevWeight::Iq2Xs {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq2S { buf, rows, cols } => DevWeight::Iq2S {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq3S { buf, rows, cols } => DevWeight::Iq3S {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq2Xxs { buf, rows, cols } => DevWeight::Iq2Xxs {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq3Xxs { buf, rows, cols } => DevWeight::Iq3Xxs {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq1S { buf, rows, cols } => DevWeight::Iq1S {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::Iq1M { buf, rows, cols } => DevWeight::Iq1M {
            buf: buf.clone(),
            rows: *rows,
            cols: *cols,
        },
        DevWeight::NvFp4 {
            storage,
            inv_global_scale,
            rows,
            cols,
        } => DevWeight::NvFp4 {
            storage: match storage {
                crate::weights::NvFp4CtStorage::RowMajorE4M3 { packed, scales } => {
                    crate::weights::NvFp4CtStorage::RowMajorE4M3 {
                        packed: packed.clone(),
                        scales: scales.clone(),
                    }
                }
                crate::weights::NvFp4CtStorage::S0N64K128 { data } => {
                    crate::weights::NvFp4CtStorage::S0N64K128 { data: data.clone() }
                }
            },
            inv_global_scale: *inv_global_scale,
            rows: *rows,
            cols: *cols,
        },
        DevWeight::NvFp4Gguf {
            buf,
            output_scale,
            rows,
            cols,
            layout,
        } => DevWeight::NvFp4Gguf {
            buf: buf.clone(),
            output_scale: *output_scale,
            rows: *rows,
            cols: *cols,
            layout: *layout,
        },
    }
}

/// Stan jednej sekwencji MTP korzystającej ze współdzielonego cache stron.
pub struct MtpDraftState {
    device: Arc<dyn Device>,
    pub seq: SeqKv,
    pub recurrent_hidden: DevBuffer,
    pub catchup_hidden: DevBuffer,
    pub prepared_hidden: DevBuffer,
    pub logits: DevBuffer,
    pub page_table: DevBuffer,
    pub seq_len: DevBuffer,
    pub position: DevBuffer,
    pub token_ids: DevBuffer,
    pub pinned_token_ids: DevBuffer,
    pub pinned_scalar: DevBuffer,
    pub pinned_scalar_ready: Event,
    pub pinned_scalar_recorded: bool,
    zero_hidden: DevBuffer,
    empty_page_table: DevBuffer,
    zero_scalar: DevBuffer,
    checkpoint_hidden: DevBuffer,
    checkpoint_page_table: DevBuffer,
    checkpoint_seq_len: DevBuffer,
    checkpoint_position: DevBuffer,
    step_hidden: DevBuffer,
    checkpoint_len: Option<usize>,
    host_embedding_gathers: u64,
}

fn new_page_mapping(position: usize, page_size: usize, pages: &[i32]) -> Option<(usize, i32)> {
    position.is_multiple_of(page_size).then(|| {
        (
            pages.len() - 1,
            *pages.last().expect("grow dodał stronę na granicy"),
        )
    })
}

impl MtpDraftState {
    pub fn new(
        device: Arc<dyn Device>,
        kv: &KvCache,
        hidden_size: usize,
        vocab_size: usize,
    ) -> Result<Self> {
        if kv.cfg.n_layers != 1 {
            return Err(ForgeError::Format(format!(
                "MTP wymaga dokładnie jednej warstwy KV, otrzymano {}",
                kv.cfg.n_layers
            )));
        }
        let hidden_bytes = hidden_size
            .checked_mul(2)
            .ok_or_else(|| ForgeError::Format("MTP: przepełnienie rozmiaru hidden".into()))?;
        if hidden_bytes == 0 {
            return Err(ForgeError::Format(
                "MTP: hidden_size musi być dodatni".into(),
            ));
        }
        let logits_bytes = vocab_size
            .checked_mul(4)
            .ok_or_else(|| ForgeError::Format("MTP: przepełnienie rozmiaru logitów".into()))?;
        if logits_bytes == 0 {
            return Err(ForgeError::Format(
                "MTP: vocab_size musi być dodatni".into(),
            ));
        }
        let max_pages_per_seq = kv.cfg.max_pages_per_seq;
        let seq = kv.new_seq();
        let recurrent_hidden = device.alloc(hidden_bytes, MemKind::Device, Pool::Activations)?;
        let page_table = device.alloc(max_pages_per_seq * 4, MemKind::Device, Pool::Activations)?;
        let seq_len = device.alloc(4, MemKind::Device, Pool::Activations)?;
        let position = device.alloc(4, MemKind::Device, Pool::Activations)?;
        device.write(&vec![0u8; hidden_bytes], &recurrent_hidden, 0)?;
        device.write(&vec![0xff; max_pages_per_seq * 4], &page_table, 0)?;
        device.write(&[0u8; 4], &seq_len, 0)?;
        device.write(&[0u8; 4], &position, 0)?;
        let zero_hidden = device.alloc(hidden_bytes, MemKind::PinnedHost, Pool::Activations)?;
        let empty_page_table = device.alloc(
            max_pages_per_seq * 4,
            MemKind::PinnedHost,
            Pool::Activations,
        )?;
        let zero_scalar = device.alloc(4, MemKind::PinnedHost, Pool::Activations)?;
        unsafe {
            std::ptr::write_bytes(
                zero_hidden
                    .host_ptr()
                    .expect("pinned zero hidden ma mapowanie"),
                0,
                hidden_bytes,
            );
            std::ptr::write_bytes(
                empty_page_table
                    .host_ptr()
                    .expect("pinned pusta tabela stron ma mapowanie"),
                0xff,
                max_pages_per_seq * 4,
            );
            std::ptr::write_bytes(
                zero_scalar
                    .host_ptr()
                    .expect("pinned zero scalar ma mapowanie"),
                0,
                4,
            );
        }
        Ok(Self {
            recurrent_hidden,
            catchup_hidden: device.alloc(hidden_bytes, MemKind::Device, Pool::Activations)?,
            prepared_hidden: device.alloc(hidden_bytes, MemKind::Device, Pool::Activations)?,
            logits: device.alloc(logits_bytes, MemKind::Device, Pool::Activations)?,
            page_table,
            seq_len,
            position,
            token_ids: device.alloc(5 * 4, MemKind::Device, Pool::Activations)?,
            pinned_token_ids: device.alloc(5 * 4, MemKind::PinnedHost, Pool::Activations)?,
            pinned_scalar: device.alloc(4, MemKind::PinnedHost, Pool::Activations)?,
            pinned_scalar_ready: device.create_event()?,
            pinned_scalar_recorded: false,
            zero_hidden,
            empty_page_table,
            zero_scalar,
            checkpoint_hidden: device.alloc(hidden_bytes, MemKind::Device, Pool::Activations)?,
            checkpoint_page_table: device.alloc(
                max_pages_per_seq * 4,
                MemKind::Device,
                Pool::Activations,
            )?,
            checkpoint_seq_len: device.alloc(4, MemKind::Device, Pool::Activations)?,
            checkpoint_position: device.alloc(4, MemKind::Device, Pool::Activations)?,
            step_hidden: device.alloc(4 * hidden_bytes, MemKind::Device, Pool::Activations)?,
            device,
            seq,
            checkpoint_len: None,
            host_embedding_gathers: 0,
        })
    }

    pub fn grow(&mut self, kv: &mut KvCache) -> Result<()> {
        kv.grow(&mut self.seq)
    }

    pub fn checkpoint(&mut self, stream: &Stream) -> Result<()> {
        if self.checkpoint_len.is_some() {
            return Err(ForgeError::Scheduler(
                "MTP: poprzedni checkpoint nie został rozstrzygnięty".into(),
            ));
        }
        self.device.copy(
            &self.recurrent_hidden,
            0,
            &self.checkpoint_hidden,
            0,
            self.recurrent_hidden.len(),
            stream,
        )?;
        self.device.copy(
            &self.page_table,
            0,
            &self.checkpoint_page_table,
            0,
            self.page_table.len(),
            stream,
        )?;
        self.device
            .copy(&self.seq_len, 0, &self.checkpoint_seq_len, 0, 4, stream)?;
        self.device
            .copy(&self.position, 0, &self.checkpoint_position, 0, 4, stream)?;
        self.checkpoint_len = Some(self.seq.len);
        Ok(())
    }

    /// Zeruje pusty runtime w ramach aktywnej transakcji bez kasowania checkpointu.
    pub fn reset_pending(&mut self, kv: &mut KvCache, stream: &Stream) -> Result<()> {
        if self.checkpoint_len != Some(0) || self.seq.len != 0 || !self.seq.pages.is_empty() {
            return Err(ForgeError::Scheduler(
                "MTP: transakcyjny reset wymaga pustego checkpointu".into(),
            ));
        }
        self.device.copy(
            &self.zero_hidden,
            0,
            &self.recurrent_hidden,
            0,
            self.recurrent_hidden.len(),
            stream,
        )?;
        self.device.copy(
            &self.empty_page_table,
            0,
            &self.page_table,
            0,
            self.page_table.len(),
            stream,
        )?;
        self.device
            .copy(&self.zero_scalar, 0, &self.seq_len, 0, 4, stream)?;
        self.device
            .copy(&self.zero_scalar, 0, &self.position, 0, 4, stream)?;
        kv.release(&mut self.seq);
        Ok(())
    }

    /// Czyści cały stan sekwencji MTP na tym samym streamie co wcześniejszy compute.
    pub fn reset(&mut self, kv: &mut KvCache, stream: &Stream) -> Result<()> {
        self.device.copy(
            &self.zero_hidden,
            0,
            &self.recurrent_hidden,
            0,
            self.recurrent_hidden.len(),
            stream,
        )?;
        self.device.copy(
            &self.empty_page_table,
            0,
            &self.page_table,
            0,
            self.page_table.len(),
            stream,
        )?;
        self.device
            .copy(&self.zero_scalar, 0, &self.seq_len, 0, 4, stream)?;
        self.device
            .copy(&self.zero_scalar, 0, &self.position, 0, 4, stream)?;
        kv.release(&mut self.seq);
        self.checkpoint_len = None;
        Ok(())
    }

    pub fn stage_step(
        &mut self,
        kv: &mut KvCache,
        kernels: &Kernels,
        stream: &Stream,
    ) -> Result<usize> {
        let position = self.seq.len;
        self.grow(kv)?;
        let mapping = new_page_mapping(position, kv.cfg.page_size, &self.seq.pages);
        kernels.mtp_stage_step(
            &self.position,
            &self.seq_len,
            &self.page_table,
            position,
            self.seq.len,
            mapping.map(|value| value.0),
            mapping.map(|value| value.1),
            stream,
        )?;
        Ok(position)
    }

    /// Rezerwuje ciąg pozycji MTP i aktualizuje jego tabelę stron jednym zapisem.
    pub fn stage_batch(
        &mut self,
        kv: &mut KvCache,
        n_tokens: usize,
    ) -> Result<(usize, Vec<i32>, i32, i32)> {
        if n_tokens == 0 {
            return Err(ForgeError::Scheduler("MTP: pusty batch catch-up".into()));
        }
        let base = self.seq.len;
        for _ in 0..n_tokens {
            self.grow(kv)?;
        }
        let mut page_table = vec![-1i32; kv.cfg.max_pages_per_seq];
        page_table[..self.seq.pages.len()].copy_from_slice(&self.seq.pages);
        Ok((
            base,
            page_table,
            self.seq.len as i32,
            (self.seq.len - 1) as i32,
        ))
    }

    pub fn rollback(&mut self, kv: &mut KvCache, stream: &Stream) -> Result<()> {
        let len = self.checkpoint_len.ok_or_else(|| {
            ForgeError::Scheduler("MTP: rollback bez aktywnego checkpointu".into())
        })?;
        self.device.copy(
            &self.checkpoint_hidden,
            0,
            &self.recurrent_hidden,
            0,
            self.recurrent_hidden.len(),
            stream,
        )?;
        self.device.copy(
            &self.checkpoint_page_table,
            0,
            &self.page_table,
            0,
            self.page_table.len(),
            stream,
        )?;
        self.device
            .copy(&self.checkpoint_seq_len, 0, &self.seq_len, 0, 4, stream)?;
        self.device
            .copy(&self.checkpoint_position, 0, &self.position, 0, 4, stream)?;
        kv.rollback(&mut self.seq, len);
        self.checkpoint_len = None;
        Ok(())
    }

    pub fn save_step_hidden(&self, step: usize, stream: &Stream) -> Result<()> {
        if step >= 4 {
            return Err(ForgeError::Scheduler(format!(
                "MTP: indeks checkpointu hidden {step} wykracza poza pojemność"
            )));
        }
        self.device.copy(
            &self.recurrent_hidden,
            0,
            &self.step_hidden,
            step * self.recurrent_hidden.len(),
            self.recurrent_hidden.len(),
            stream,
        )
    }

    pub fn commit_prefix(
        &mut self,
        kv: &mut KvCache,
        retained: usize,
        stream: &Stream,
    ) -> Result<()> {
        let base = self
            .checkpoint_len
            .ok_or_else(|| ForgeError::Scheduler("MTP: commit bez aktywnego checkpointu".into()))?;
        if retained == 0 || retained > 4 || base + retained > self.seq.len {
            return Err(ForgeError::Scheduler(format!(
                "MTP: niepoprawna długość zatwierdzenia {retained} dla zakresu {}..{}",
                base, self.seq.len
            )));
        }
        self.device.copy(
            &self.step_hidden,
            (retained - 1) * self.recurrent_hidden.len(),
            &self.recurrent_hidden,
            0,
            self.recurrent_hidden.len(),
            stream,
        )?;
        kv.rollback(&mut self.seq, base + retained);
        self.checkpoint_len = None;
        Ok(())
    }

    pub(crate) fn validate_commit_prefix_metadata(&self, retained: usize) -> Result<usize> {
        let base = self
            .checkpoint_len
            .ok_or_else(|| ForgeError::Scheduler("MTP: commit bez aktywnego checkpointu".into()))?;
        if retained == 0 || retained > 4 || base + retained > self.seq.len {
            return Err(ForgeError::Scheduler(format!(
                "MTP: niepoprawna długość zatwierdzenia {retained} dla zakresu {}..{}",
                base, self.seq.len
            )));
        }
        Ok(base + retained)
    }

    pub(crate) fn apply_commit_prefix_metadata(&mut self, kv: &mut KvCache, target: usize) {
        kv.rollback(&mut self.seq, target);
        self.checkpoint_len = None;
    }

    /// Zatwierdza sekwencyjny catch-up wykonany od aktywnego checkpointu.
    pub fn commit_catchup(&mut self, retained: usize) -> Result<()> {
        self.validate_commit_catchup(retained)?;
        self.apply_commit_catchup();
        Ok(())
    }

    pub(crate) fn validate_commit_catchup(&self, retained: usize) -> Result<()> {
        let base = self.checkpoint_len.ok_or_else(|| {
            ForgeError::Scheduler("MTP: commit catch-up bez aktywnego checkpointu".into())
        })?;
        if retained == 0 || base + retained != self.seq.len {
            return Err(ForgeError::Scheduler(format!(
                "MTP: niepoprawna długość catch-up {retained} dla zakresu {base}..{}",
                self.seq.len
            )));
        }
        Ok(())
    }

    pub(crate) fn apply_commit_catchup(&mut self) {
        self.checkpoint_len = None;
    }

    pub fn checkpoint_len(&self) -> Option<usize> {
        self.checkpoint_len
    }

    pub fn record_host_embedding_gather(&mut self) {
        self.host_embedding_gathers += 1;
    }

    pub fn host_embedding_gathers(&self) -> u64 {
        self.host_embedding_gathers
    }

    pub fn release(&mut self, kv: &mut KvCache) {
        kv.release(&mut self.seq);
        self.checkpoint_len = None;
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::kv::KvConfig;

    use forge_hal::cpu::CpuDevice;

    #[test]
    fn commit_zachowuje_prefiks_dla_accepted_od_zera_do_trzech() {
        for budget in [2, 3] {
            for accepted in 0..=budget {
                let device: Arc<dyn Device> = CpuDevice::new();
                let stream = device.create_stream().unwrap();
                let config = KvConfig {
                    n_layers: 1,
                    n_kv_heads: 1,
                    head_dim: 32,
                    page_size: 2,
                    n_pages: 4,
                    max_pages_per_seq: 4,
                    quant: crate::kv::KvQuant::F16,
                };
                let mut kv = KvCache::new(device.as_ref(), config).unwrap();
                let mut state = MtpDraftState::new(device.clone(), &kv, 4, 8).unwrap();
                state.checkpoint(&stream).unwrap();
                for step in 0..=budget {
                    state.grow(&mut kv).unwrap();
                    device
                        .write(&[step as u8 + 1; 8], &state.recurrent_hidden, 0)
                        .unwrap();
                    state.save_step_hidden(step, &stream).unwrap();
                }

                state.commit_prefix(&mut kv, accepted + 1, &stream).unwrap();
                assert_eq!(state.seq.len, accepted + 1);
                assert_eq!(state.checkpoint_len(), None);
                let mut hidden = [0u8; 8];
                device
                    .read(&state.recurrent_hidden, 0, &mut hidden)
                    .unwrap();
                assert_eq!(hidden, [accepted as u8 + 1; 8]);

                state.release(&mut kv);
                assert_eq!(state.seq.len, 0);
                assert_eq!(kv.free_page_count(), 4);
            }
        }
    }

    #[test]
    fn nieudany_rollback_zachowuje_checkpoint_i_kv() {
        let device: Arc<dyn Device> = CpuDevice::new();
        let stream = device.create_stream().unwrap();
        let config = KvConfig {
            n_layers: 1,
            n_kv_heads: 1,
            head_dim: 32,
            page_size: 2,
            n_pages: 4,
            max_pages_per_seq: 4,
            quant: crate::kv::KvQuant::F16,
        };
        let mut kv = KvCache::new(device.as_ref(), config).unwrap();
        let mut state = MtpDraftState::new(device.clone(), &kv, 4, 8).unwrap();
        state.grow(&mut kv).unwrap();
        state.checkpoint(&stream).unwrap();
        state.grow(&mut kv).unwrap();
        let len = state.seq.len;
        let pages = state.seq.pages.clone();
        state.checkpoint_hidden = device.alloc(1, MemKind::Device, Pool::Activations).unwrap();

        assert!(state.rollback(&mut kv, &stream).is_err());
        assert_eq!(state.seq.len, len);
        assert_eq!(state.seq.pages, pages);
        assert_eq!(state.checkpoint_len(), Some(1));
    }
}
