// =============================================================================
// File: tentaflow-view/src/face/mesh.rs
// Purpose: The files with the faces (written by `tools/face.mjs`), and the head
//          that is always there: its points, what every look does to them, and
//          the lines between them.
// =============================================================================

use super::Look;

/// Between which points, and whether it is an outline of an eye, a brow, a lip.
pub type Edge = (u16, u16, bool);

pub struct Bytes<'a>(pub &'a [u8]);

impl Bytes<'_> {
    pub fn take(&mut self, many: usize) -> Option<&[u8]> {
        let (own, rest) = self.0.split_at_checked(many)?;
        self.0 = rest;
        Some(own)
    }

    pub fn count(&mut self) -> Option<usize> {
        self.take(2).map(|own| usize::from(u16::from_le_bytes([own[0], own[1]])))
    }

    pub fn whole(&mut self) -> Option<i16> {
        self.take(2).map(|own| i16::from_le_bytes([own[0], own[1]]))
    }

    /// Numbers of one kind, written as steps of one size.
    pub fn many(&mut self, many: usize) -> Option<Vec<f32>> {
        let step = f32::from_le_bytes(self.take(4)?.try_into().ok()?);
        Some(self.take(many * 2)?.chunks_exact(2).map(|own| f32::from(i16::from_le_bytes([own[0], own[1]])) * step).collect())
    }

    /// Parts of a whole.
    pub fn parts(&mut self, many: usize) -> Option<Vec<f32>> {
        Some(self.take(many)?.iter().map(|own| f32::from(*own) / 255.0).collect())
    }

    /// Lines between points there are.
    pub fn edges(&mut self, points: usize) -> Option<Vec<Edge>> {
        let many = self.count()?;
        (0..many)
            .map(|_| {
                let (from, to) = (self.count()?, self.count()?);
                let own = (from & 0x7fff, to);
                (own.0 < points && own.1 < points).then_some((own.0 as u16, own.1 as u16, from & 0x8000 != 0))
            })
            .collect()
    }
}

pub struct Mesh {
    pub many: usize,
    pub at: Vec<f32>,
    pub normals: Vec<[f32; 3]>,
    /// How much a point belongs to the nose.
    pub nose: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
    looks: Vec<Vec<f32>>,
    pub edges: Vec<Edge>,
    /// Points of the eye on the left of who looks.
    pub eye: Vec<usize>,
}

const BLINK: usize = 3;

impl Mesh {
    pub fn read(bytes: &[u8]) -> Option<Mesh> {
        let mut bytes = Bytes(bytes);
        let (many, looks) = (bytes.count()?, bytes.count()?);
        let at = bytes.many(many * 3)?;
        let (nose, left, right) = (bytes.parts(many)?, bytes.parts(many)?, bytes.parts(many)?);
        let looks = (0..looks).map(|_| bytes.many(many * 3)).collect::<Option<Vec<_>>>()?;
        let edges = bytes.edges(many)?;
        let middle = at.chunks_exact(3).fold([0.0f32; 3], |all, own| [all[0] + own[0], all[1] + own[1], all[2] + own[2]]).map(|own| own / many as f32);
        let normals = at
            .chunks_exact(3)
            .map(|own| {
                let own = [own[0] - middle[0], own[1] - middle[1], own[2] - middle[2]];
                let long = own.iter().map(|own| own * own).sum::<f32>().sqrt();
                if long > 1e-6 { own.map(|own| own / long) } else { [0.0, 0.0, 1.0] }
            })
            .collect();
        // What the eyelid moves the most.
        let far = |at: usize| looks.get(BLINK).map_or(0.0, |own| own[at * 3..at * 3 + 3].iter().map(|own| own * own).sum::<f32>());
        let mut eye: Vec<usize> = (0..many).filter(|at| left[*at] >= 0.5 && far(*at) > 0.0).collect();
        eye.sort_by(|a, b| far(*b).total_cmp(&far(*a)));
        eye.truncate(12);
        Some(Mesh { many, at, normals, nose, left, right, looks, edges, eye })
    }

    /// The points as this look has them.
    pub fn pose(&self, look: &Look, to: &mut Vec<f32>) {
        to.clear();
        to.extend_from_slice(&self.at);
        let mut add = |nth: usize, much: f64, side: Option<&[f32]>| {
            if much.abs() <= 1e-4 {
                return;
            }
            let Some(moves) = self.looks.get(nth) else { return };
            for (at, (own, by)) in to.chunks_exact_mut(3).zip(moves.chunks_exact(3)).enumerate() {
                let much = much as f32 * side.map_or(1.0, |own| own[at]);
                for axis in 0..3 {
                    own[axis] += by[axis] * much;
                }
            }
        };
        add(0, look.open, None);
        add(1, look.smile, None);
        add(2, look.frown, None);
        add(BLINK, look.blink[0], Some(&self.left));
        add(BLINK, look.blink[1], Some(&self.right));
        add(4, look.brow[0], Some(&self.left));
        add(4, look.brow[1], Some(&self.right));
        add(6, look.angry, None);
        add(7, look.aa, None);
        add(8, look.oo, None);
        add(9, look.ee, None);
        add(11, look.ff, None);
    }
}
