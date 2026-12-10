// =============================================================================
// File: gpu_topology.rs - host GPU interconnect topology and the NCCL_P2P_LEVEL
// auto-tuning decision shared by the native and docker multi-GPU deploy paths.
// =============================================================================

use std::collections::HashMap;
use std::sync::OnceLock;

use super::LogSink;

/// Interconnect class of one GPU pair, the exact `nvidia-smi topo -m` cell
/// (`NV#` collapsed to NVLink). The NCCL decision reduces it via `is_remote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// `NV#` - NVLink; NCCL already picks the right transport, never override.
    NvLink,
    /// `PIX` - same PCIe switch.
    Pix,
    /// `PXB` - multiple PCIe bridges, no host bridge crossing.
    Pxb,
    /// `PHB` - same host bridge; NCCL's default P2P level still covers it.
    Phb,
    /// `NODE` - crosses PCIe host bridges within one NUMA node.
    Node,
    /// `SYS` - crosses the QPI/UPI link between NUMA nodes.
    Sys,
    Unknown,
}

impl Link {
    fn parse(cell: &str) -> Self {
        let c = cell.trim();
        if c.starts_with("NV") {
            Link::NvLink
        } else {
            match c {
                "PIX" => Link::Pix,
                "PXB" => Link::Pxb,
                "PHB" => Link::Phb,
                "NODE" => Link::Node,
                "SYS" => Link::Sys,
                _ => Link::Unknown,
            }
        }
    }

    /// Wire label shared with the mesh protocol (`MeshGpuLink.link`).
    pub fn as_str(self) -> &'static str {
        match self {
            Link::NvLink => "NVL",
            Link::Pix => "PIX",
            Link::Pxb => "PXB",
            Link::Phb => "PHB",
            Link::Node => "NODE",
            Link::Sys => "SYS",
            Link::Unknown => "UNKNOWN",
        }
    }

    /// `NODE` / `SYS`: NCCL disables P2P by default here even though the driver
    /// can route it - the only classes where `NCCL_P2P_LEVEL=SYS` helps.
    fn is_remote(self) -> bool {
        matches!(self, Link::Node | Link::Sys)
    }
}

/// Undirected pair links + driver P2P read status, keyed by `(min, max)` index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuTopology {
    links: HashMap<(u32, u32), Link>,
    p2p_ok: HashMap<(u32, u32), bool>,
    gpu_indices: Vec<u32>,
}

impl GpuTopology {
    /// Builds a topology from the `nvidia-smi topo -m` and `nvidia-smi topo -p2p r`
    /// outputs. Only the GPU×GPU block of each matrix is read (NIC columns and the
    /// affinity trailer are ignored).
    pub fn from_nvidia_smi(topo_matrix: &str, p2p_matrix: &str) -> Self {
        let mut topo = GpuTopology::default();
        for (a, b, cell) in parse_matrix(topo_matrix) {
            topo.links.insert(pair_key(a, b), Link::parse(cell));
            if !topo.gpu_indices.contains(&a) {
                topo.gpu_indices.push(a);
            }
        }
        for (a, b, cell) in parse_matrix(p2p_matrix) {
            topo.p2p_ok
                .insert(pair_key(a, b), cell.trim().eq_ignore_ascii_case("OK"));
        }
        topo.gpu_indices.sort_unstable();
        topo
    }

    /// Every GPU index present in the topology matrix, ascending.
    pub fn gpu_indices(&self) -> &[u32] {
        &self.gpu_indices
    }

    fn link(&self, a: u32, b: u32) -> Link {
        self.links
            .get(&pair_key(a, b))
            .copied()
            .unwrap_or(Link::Unknown)
    }

    fn p2p_ok(&self, a: u32, b: u32) -> bool {
        self.p2p_ok.get(&pair_key(a, b)).copied().unwrap_or(false)
    }

    /// Every known pair `(a, b, link, p2p_ok)` with `a < b`, ordered by index.
    /// `p2p_ok` is `None` when the P2P matrix had no cell for the pair.
    pub fn pairs(&self) -> impl Iterator<Item = (u32, u32, Link, Option<bool>)> + '_ {
        let mut keys: Vec<(u32, u32)> = self.links.keys().copied().collect();
        keys.sort_unstable();
        keys.into_iter()
            .map(move |(a, b)| (a, b, self.link(a, b), self.p2p_ok.get(&(a, b)).copied()))
    }
}

fn pair_key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// Yields `(row_gpu, col_gpu, cell)` for the GPU×GPU block of an nvidia-smi
/// matrix. nvidia-smi underlines the header with ANSI SGR even when piped, and
/// column labels are tab-separated ("CPU Affinity" contains a space), so the
/// escape codes are stripped first and rows are split on tabs.
fn parse_matrix(raw: &str) -> Vec<(u32, u32, &str)> {
    let mut lines = raw.lines();
    let header = loop {
        match lines.next() {
            Some(l) if l.trim().is_empty() => continue,
            Some(l) => break l,
            None => return Vec::new(),
        }
    };
    let header_cols: Vec<String> = header
        .split('\t')
        .map(|c| strip_ansi(c).trim().to_string())
        .collect();
    // Column positions of GPUs relative to the first labelled column; the row's
    // leading label cell occupies that same position, so offsets line up.
    let mut gpu_cols: Vec<(usize, u32)> = Vec::new();
    for (i, col) in header_cols.iter().enumerate() {
        if let Some(idx) = gpu_label_index(col) {
            gpu_cols.push((i, idx));
        }
    }
    if gpu_cols.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in lines {
        let cells: Vec<&str> = line.split('\t').collect();
        let Some(first) = cells.first() else { continue };
        let Some(row_gpu) = gpu_label_index(strip_ansi(first).trim()) else {
            // Legend / NIC rows end the GPU block.
            continue;
        };
        for (col, col_gpu) in &gpu_cols {
            if *col_gpu == row_gpu {
                continue;
            }
            if let Some(cell) = cells.get(*col) {
                out.push((row_gpu, *col_gpu, *cell));
            }
        }
    }
    out
}

fn gpu_label_index(label: &str) -> Option<u32> {
    label.strip_prefix("GPU")?.trim().parse().ok()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Which GPUs a deploy will span, as seen by the engine process/container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuScope {
    /// Every GPU on the host (wizard mode `all`, docker `--gpus all`).
    All,
    /// Explicit host GPU indices (`gpu_ids` from the wizard, docker device ids).
    Indices(Vec<u32>),
}

/// Outcome of the pure decision, so callers can log the reasoning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Export `NCCL_P2P_LEVEL=SYS`; `pair` is the first remote-linked P2P-capable pair.
    Set { pair: (u32, u32), link: Link },
    /// Leave NCCL's default; the string is the human-readable reason.
    Keep(&'static str),
}

impl Decision {
    pub fn env_value(&self) -> Option<&'static str> {
        match self {
            Decision::Set { .. } => Some("SYS"),
            Decision::Keep(_) => None,
        }
    }
}

/// Decides whether `NCCL_P2P_LEVEL=SYS` helps for the GPUs in `gpu_ids`.
/// NCCL's default P2P level stops at PHB, so on multi-socket hosts a pair reached
/// over NODE/SYS silently falls back to host-staged copies even when the driver
/// reports P2P as available; raising the level restores direct transfers there.
/// NVLink anywhere in the set means NCCL already has the best path - do nothing.
pub fn nccl_p2p_level_for(topo: &GpuTopology, gpu_ids: &[u32]) -> Decision {
    let mut ids: Vec<u32> = gpu_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return Decision::Keep("single GPU");
    }
    let mut candidate: Option<(u32, u32)> = None;
    for (i, &a) in ids.iter().enumerate() {
        for &b in &ids[i + 1..] {
            match topo.link(a, b) {
                Link::NvLink => return Decision::Keep("NVLink present"),
                Link::Unknown => return Decision::Keep("unknown link class"),
                link if link.is_remote() => {
                    if !topo.p2p_ok(a, b) {
                        return Decision::Keep("P2P unavailable on a NODE/SYS pair");
                    }
                    candidate.get_or_insert((a, b));
                }
                _ => {}
            }
        }
    }
    match candidate {
        Some(pair) => Decision::Set {
            pair,
            link: topo.link(pair.0, pair.1),
        },
        None => Decision::Keep("all pairs within PHB"),
    }
}

/// Engines whose multi-GPU path runs on NCCL. llama.cpp/embedded/MLX split
/// tensors themselves; a Metal-served vLLM has no NCCL either.
pub fn engine_uses_nccl(engine_id: &str) -> bool {
    use crate::deploy::launch_dialect::{dialect_for, Dialect};
    let id = engine_id.to_ascii_lowercase();
    if id.ends_with("-metal") {
        return false;
    }
    matches!(dialect_for(&id), Dialect::Vllm | Dialect::Sglang)
        || id.starts_with("vllm")
        || id.starts_with("trt-llm")
        || id.starts_with("tensorrt-llm")
}

/// Host topology probed once per process - PCIe/NVLink wiring does not change
/// at runtime. `None` when `nvidia-smi` is missing or the matrix has no GPUs.
pub fn host_topology() -> Option<&'static GpuTopology> {
    static TOPO: OnceLock<Option<GpuTopology>> = OnceLock::new();
    TOPO.get_or_init(|| {
        let run = |args: &[&str]| {
            std::process::Command::new("nvidia-smi")
                .args(args)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let matrix = run(&["topo", "-m"])?;
        let p2p = run(&["topo", "-p2p", "r"])?;
        let topo = GpuTopology::from_nvidia_smi(&matrix, &p2p);
        (!topo.gpu_indices.is_empty()).then_some(topo)
    })
    .as_ref()
}

const NCCL_P2P_LEVEL: &str = "NCCL_P2P_LEVEL";

/// Applies the auto decision to a deploy env. Runs AFTER `apply_engine_env`: a
/// user-supplied `engine_env.NCCL_P2P_LEVEL` (any value, including empty) turns
/// the automation off, and an empty value is dropped from the env instead of
/// being exported as an empty string (which NCCL would treat as an invalid level).
pub fn apply_nccl_p2p_level_env(
    engine_id: &str,
    user_config: &serde_json::Value,
    scope: GpuScope,
    topo: Option<&GpuTopology>,
    env: &mut HashMap<String, String>,
    log_sink: Option<&LogSink>,
) {
    let explicit = user_config
        .get("engine_env")
        .and_then(|v| v.as_object())
        .and_then(|o| o.get(NCCL_P2P_LEVEL));
    if let Some(v) = explicit {
        if v.as_str().is_some_and(|s| s.trim().is_empty()) {
            env.remove(NCCL_P2P_LEVEL);
        }
        return;
    }
    if !engine_uses_nccl(engine_id) || env.contains_key(NCCL_P2P_LEVEL) {
        return;
    }
    let Some(topo) = topo else { return };
    let ids: Vec<u32> = match scope {
        GpuScope::All => topo.gpu_indices().to_vec(),
        GpuScope::Indices(ids) => ids,
    };
    let decision = nccl_p2p_level_for(topo, &ids);
    let msg = match &decision {
        Decision::Set { pair, link } => {
            env.insert(NCCL_P2P_LEVEL.to_string(), "SYS".to_string());
            format!(
                "[gpu] NCCL_P2P_LEVEL=SYS: GPU{} <-> GPU{} linked via {} with P2P available (gpus=[{}])",
                pair.0,
                pair.1,
                link.as_str(),
                join_ids(&ids)
            )
        }
        Decision::Keep(reason) => format!(
            "[gpu] NCCL_P2P_LEVEL left at NCCL default: {} (gpus=[{}])",
            reason,
            join_ids(&ids)
        ),
    };
    tracing::info!("{}", msg);
    if let Some(s) = log_sink {
        s.info(&msg);
    }
}

fn join_ids(ids: &[u32]) -> String {
    ids.iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Parses wizard `gpu_ids` (numbers or numeric strings) into host indices.
/// Non-numeric entries are dropped - the topology is keyed by nvidia-smi index.
pub fn parse_gpu_indices<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<u32> {
    ids.into_iter()
        .filter_map(|s| s.trim().parse::<u32>().ok())
        .collect()
}

/// GPU scope of a native deploy from the wizard's `gpu_select_mode` / `gpu_ids`,
/// mirroring `apply_gpu_selection_env`: `none` → no GPUs, an empty `specific`
/// list behaves like `all`.
pub fn wizard_gpu_scope(user_config: &serde_json::Value) -> Option<GpuScope> {
    match user_config
        .get("gpu_select_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("all")
    {
        "none" => None,
        "specific" => {
            let ids: Vec<String> = user_config
                .get("gpu_ids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|id| match id {
                            serde_json::Value::String(s) => Some(s.clone()),
                            serde_json::Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let parsed = parse_gpu_indices(ids.iter().map(String::as_str));
            if parsed.is_empty() {
                Some(GpuScope::All)
            } else {
                Some(GpuScope::Indices(parsed))
            }
        }
        _ => Some(GpuScope::All),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAZAI_TOPO: &str =
        "\t\x1b[4mGPU0\tGPU1\tGPU2\tCPU Affinity\tNUMA Affinity\tGPU NUMA ID\x1b[0m\n\
GPU0\t X \tPHB\tNODE\t0-31\t0\t\tN/A\n\
GPU1\tPHB\t X \tNODE\t0-31\t0\t\tN/A\n\
GPU2\tNODE\tNODE\t X \t0-31\t0\t\tN/A\n\
\n\
Legend:\n\
\n\
  X    = Self\n";

    const HAZAI_P2P: &str = " \t\x1b[4mGPU0\tGPU1\tGPU2\t\x1b[0m\n \
GPU0\tX\tOK\tOK\t\n \
GPU1\tOK\tX\tOK\t\n \
GPU2\tOK\tOK\tX\t\n\
\n\
Legend:\n";

    #[test]
    fn parses_real_nvidia_smi_output() {
        let t = GpuTopology::from_nvidia_smi(HAZAI_TOPO, HAZAI_P2P);
        assert_eq!(t.gpu_indices(), &[0, 1, 2]);
        assert_eq!(t.link(0, 1), Link::Phb);
        assert_eq!(t.link(1, 0), Link::Phb);
        assert_eq!(t.link(0, 2), Link::Node);
        assert!(t.p2p_ok(0, 2));
        assert!(t.p2p_ok(2, 1));
        let pairs: Vec<_> = t.pairs().collect();
        assert_eq!(
            pairs,
            vec![
                (0, 1, Link::Phb, Some(true)),
                (0, 2, Link::Node, Some(true)),
                (1, 2, Link::Node, Some(true)),
            ]
        );
    }
}
