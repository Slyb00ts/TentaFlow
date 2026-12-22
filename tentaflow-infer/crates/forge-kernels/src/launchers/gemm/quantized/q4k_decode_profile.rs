// =============================================================================
// Plik: q4k_decode_profile.rs
// Opis: Dobiera artefakt i plan uruchomienia GEMV Q4_K do formatu, operacji i GPU.
// Przykład: let profile = q4k_decode_profile(&caps);
// =============================================================================

use forge_types::{DeviceCaps, QuantKind, Vendor};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    DecodeGemv,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelFamily {
    Any,
    Dense,
    Qwen35,
    Bielik,
}

#[derive(Clone, Copy)]
pub enum Q4kDecodeModelFamily {
    Any,
    Dense,
    Qwen35,
    Bielik,
}

pub(super) fn uses_portable32_bielik(
    caps: &DeviceCaps,
    model: Q4kDecodeModelFamily,
    rows: usize,
    cols: usize,
) -> bool {
    caps.vendor == Vendor::Amd
        && caps.arch == "gfx1201"
        && matches!(model, Q4kDecodeModelFamily::Bielik)
        && cols == 5120
        && matches!(rows, 14_336 | 28_672)
}

impl Q4kDecodeModelFamily {
    fn profile_family(self) -> ModelFamily {
        match self {
            Self::Any => ModelFamily::Any,
            Self::Dense => ModelFamily::Dense,
            Self::Qwen35 => ModelFamily::Qwen35,
            Self::Bielik => ModelFamily::Bielik,
        }
    }
}

#[derive(Clone, Copy)]
enum DeviceScope {
    Any,
    VendorArch(Vendor, &'static str),
}

impl DeviceScope {
    fn matches(self, caps: &DeviceCaps) -> bool {
        match self {
            Self::Any => true,
            Self::VendorArch(vendor, arch) => caps.vendor == vendor && caps.arch == arch,
        }
    }

    fn specificity(self) -> u8 {
        match self {
            Self::Any => 0,
            Self::VendorArch(_, _) => 1,
        }
    }
}

fn model_specificity(model: ModelFamily) -> u8 {
    match model {
        ModelFamily::Any => 0,
        ModelFamily::Dense => 1,
        ModelFamily::Qwen35 => 1,
        ModelFamily::Bielik => 1,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Profile {
    format: QuantKind,
    operation: Operation,
    model: ModelFamily,
    device: DeviceScope,
    plain_artifact: &'static str,
    persistent_artifact: Option<&'static str>,
    narrow_persistent_artifact: Option<&'static str>,
    rows_per_block: u32,
    persistent_blocks_per_cu: Option<u32>,
    group4_artifact: Option<&'static str>,
    group4_cols: Option<usize>,
    persistent_exact_shape: Option<(usize, usize)>,
}

const PROFILES: &[Profile] = &[
    Profile {
        format: QuantKind::Q4K,
        operation: Operation::DecodeGemv,
        model: ModelFamily::Dense,
        device: DeviceScope::VendorArch(Vendor::Amd, "gfx1201"),
        plain_artifact: "gemv_q4_k_dp4a_amd_u4_f16",
        persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_f16"),
        narrow_persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_x4k_f16"),
        rows_per_block: 8,
        persistent_blocks_per_cu: Some(6),
        group4_artifact: None,
        group4_cols: None,
        persistent_exact_shape: None,
    },
    Profile {
        format: QuantKind::Q4K,
        operation: Operation::DecodeGemv,
        model: ModelFamily::Qwen35,
        device: DeviceScope::VendorArch(Vendor::Amd, "gfx1201"),
        plain_artifact: "gemv_q4_k_dp4a_amd_u4_f16",
        persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_f16"),
        narrow_persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_x4k_f16"),
        rows_per_block: 8,
        persistent_blocks_per_cu: Some(6),
        group4_artifact: Some("gemv_q4_k_dp4a_group4_f16"),
        group4_cols: Some(5120),
        persistent_exact_shape: None,
    },
    Profile {
        format: QuantKind::Q4K,
        operation: Operation::DecodeGemv,
        model: ModelFamily::Bielik,
        device: DeviceScope::VendorArch(Vendor::Amd, "gfx1201"),
        plain_artifact: "gemv_q4_k_dp4a_amd_u4_f16",
        persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_f16"),
        narrow_persistent_artifact: Some("gemv_q4_k_dp4a_amd_u4_persist_x4k_f16"),
        rows_per_block: 8,
        persistent_blocks_per_cu: Some(6),
        group4_artifact: None,
        group4_cols: None,
        persistent_exact_shape: Some((28672, 5120)),
    },
    Profile {
        format: QuantKind::Q4K,
        operation: Operation::DecodeGemv,
        model: ModelFamily::Any,
        device: DeviceScope::Any,
        plain_artifact: "gemv_q4_k_dp4a_f16",
        persistent_artifact: Some("gemv_q4_k_dp4a_persist_f16"),
        narrow_persistent_artifact: Some("gemv_q4_k_dp4a_persist_x4k_f16"),
        rows_per_block: 8,
        persistent_blocks_per_cu: None,
        group4_artifact: Some("gemv_q4_k_dp4a_group4_f16"),
        group4_cols: None,
        persistent_exact_shape: None,
    },
];

pub(super) fn q4k_decode_profile(caps: &DeviceCaps, model: Q4kDecodeModelFamily) -> Profile {
    PROFILES
        .iter()
        .filter(|profile| profile.format == QuantKind::Q4K)
        .filter(|profile| profile.operation == Operation::DecodeGemv)
        .filter(|profile| {
            profile.model == model.profile_family() || profile.model == ModelFamily::Any
        })
        .filter(|profile| profile.device.matches(caps))
        .max_by_key(|profile| {
            (
                (profile.model == model.profile_family())
                    .then_some(model_specificity(profile.model))
                    .unwrap_or(0),
                profile.device.specificity(),
            )
        })
        .copied()
        .expect("Q4_K decode must have a portable profile")
}

pub(super) fn uses_profiled_persistent_grid(profile: Profile) -> bool {
    profile.persistent_blocks_per_cu.is_some()
}

pub(super) fn plain_artifact(profile: Profile) -> &'static str {
    profile.plain_artifact
}

pub(super) fn persistent_artifact(profile: Profile, cols: usize) -> Option<&'static str> {
    if cols <= 4096 {
        profile
            .narrow_persistent_artifact
            .or(profile.persistent_artifact)
    } else {
        profile.persistent_artifact
    }
}

pub(super) fn rows_per_block(profile: Profile) -> u32 {
    profile.rows_per_block
}

pub(super) fn persistent_blocks_per_cu(profile: Profile) -> Option<u32> {
    profile.persistent_blocks_per_cu
}

pub(super) fn persistent_grid(
    profile: Profile,
    caps: &DeviceCaps,
    rows: usize,
    cols: usize,
    tiles: u32,
) -> Option<u32> {
    let blocks_per_cu = persistent_blocks_per_cu(profile)?;
    let wave = caps.sm_count.checked_mul(blocks_per_cu)?;
    if wave == 0 || tiles <= wave {
        return None;
    }
    if profile.persistent_exact_shape == Some((rows, cols)) {
        return Some(wave);
    }
    (tiles <= 2048).then_some(wave)
}

pub(super) fn group4_artifact(
    caps: &DeviceCaps,
    model: Q4kDecodeModelFamily,
    cols: usize,
) -> Option<&'static str> {
    let profile = q4k_decode_profile(caps, model);
    if model.profile_family() == ModelFamily::Qwen35 {
        return match profile.group4_cols {
            Some(expected) if expected == cols => profile.group4_artifact,
            _ => None,
        };
    }
    PROFILES
        .iter()
        .find(|candidate| {
            candidate.model == ModelFamily::Any
                && matches!(candidate.device, DeviceScope::Any)
                && candidate.group4_cols.is_none()
        })
        .and_then(|candidate| candidate.group4_artifact)
}
