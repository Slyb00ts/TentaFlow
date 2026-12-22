// =============================================================================
// File: collectors/intern.rs - Deduplicating interners for names and stack frames.
// =============================================================================

use std::collections::HashMap;
use tentaflow_protocol::profiling::Frame;

/// Interner for arbitrary strings (kernel names, NVTX labels, API call names).
/// Returns a stable `u32` id for each unique string.
pub struct NameInterner {
    table: HashMap<String, u32>,
    list: Vec<String>,
}

impl NameInterner {
    pub fn new() -> Self {
        Self {
            table: HashMap::new(),
            list: Vec::new(),
        }
    }

    /// Intern a string; returns its index in the final names vector.
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.table.get(s) {
            return id;
        }
        let id = u32::try_from(self.list.len()).expect("more than u32::MAX interned names");
        let owned = s.to_owned();
        self.list.push(owned.clone());
        self.table.insert(owned, id);
        id
    }

    /// Consume the interner and return the names vector indexed by the ids
    /// previously returned from `intern`.
    pub fn into_vec(self) -> Vec<String> {
        self.list
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

impl Default for NameInterner {
    fn default() -> Self {
        Self::new()
    }
}

/// Hash-friendly mirror of `Frame` (the CBOR `Frame` cannot derive `Hash`
/// because of its `Option<u32>` and `Option<String>` fields' equality
/// semantics being preserved here explicitly).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub symbol: String,
    pub module: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

impl From<Frame> for FrameKey {
    fn from(f: Frame) -> Self {
        Self {
            symbol: f.symbol,
            module: f.module,
            file: f.file,
            line: f.line,
        }
    }
}

impl From<FrameKey> for Frame {
    fn from(k: FrameKey) -> Self {
        Self {
            symbol: k.symbol,
            module: k.module,
            file: k.file,
            line: k.line,
        }
    }
}

/// Interner for stack frames (deduplicated by all four fields) and full
/// stacks (vectors of frame ids).
pub struct FrameInterner {
    table: HashMap<FrameKey, u32>,
    list: Vec<Frame>,
    stack_table: HashMap<Vec<u32>, u32>,
    stacks: Vec<Vec<u32>>,
}

impl FrameInterner {
    pub fn new() -> Self {
        Self {
            table: HashMap::new(),
            list: Vec::new(),
            stack_table: HashMap::new(),
            stacks: Vec::new(),
        }
    }

    /// Intern a single frame; returns the FrameId.
    pub fn intern_frame(&mut self, key: FrameKey) -> u32 {
        if let Some(&id) = self.table.get(&key) {
            return id;
        }
        let id = u32::try_from(self.list.len()).expect("more than u32::MAX interned frames");
        let frame: Frame = key.clone().into();
        self.list.push(frame);
        self.table.insert(key, id);
        id
    }

    /// Intern a full stack (leaf-first ordering); returns the StackId.
    pub fn intern_stack(&mut self, frames_leaf_first: Vec<u32>) -> u32 {
        if let Some(&id) = self.stack_table.get(&frames_leaf_first) {
            return id;
        }
        let id = u32::try_from(self.stacks.len()).expect("more than u32::MAX interned stacks");
        self.stacks.push(frames_leaf_first.clone());
        self.stack_table.insert(frames_leaf_first, id);
        id
    }

    /// Consume the interner; returns `(frames, stacks)` for embedding in a
    /// `ProfileReportV2`.
    pub fn into_parts(self) -> (Vec<Frame>, Vec<Vec<u32>>) {
        (self.list, self.stacks)
    }

    pub fn frame_count(&self) -> usize {
        self.list.len()
    }

    pub fn stack_count(&self) -> usize {
        self.stacks.len()
    }
}

impl Default for FrameInterner {
    fn default() -> Self {
        Self::new()
    }
}
