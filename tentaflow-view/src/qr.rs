// =============================================================================
// File: tentaflow-view/src/qr.rs
// Purpose: A text as a square picture for the camera of a phone (ISO/IEC 18004):
//          bytes, the middle level of repair, the smallest picture it fits in.
// =============================================================================

use crate::node::{boxed, Kind, Node, Place, Str};

/// Clear squares around the picture; a camera needs them to find it.
const MARGIN: usize = 4;
/// Repair bytes of one block, and how many blocks there are, by the version.
const REPAIR: [usize; 40] = [10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28];
const BLOCKS: [usize; 40] = [1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49];

fn times(x: u8, y: u8) -> u8 {
    (0..8).rev().fold(0, |own: u8, bit| {
        let twice = (own << 1) ^ if own & 0x80 != 0 { 0x1d } else { 0 };
        twice ^ if y >> bit & 1 == 1 { x } else { 0 }
    })
}

/// What the repair bytes are divided by.
fn divisor(degree: usize) -> Vec<u8> {
    let mut own = vec![0; degree];
    own[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for at in 0..degree {
            own[at] = times(own[at], root) ^ own.get(at + 1).copied().unwrap_or(0);
        }
        root = times(root, 2);
    }
    own
}

fn repair(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut left = vec![0; divisor.len()];
    for byte in data {
        let factor = byte ^ left.remove(0);
        left.push(0);
        for (own, by) in left.iter_mut().zip(divisor) {
            *own ^= times(*by, factor);
        }
    }
    left
}

/// Squares that carry the text and its repair, in bits.
fn room(version: usize) -> usize {
    let mut bits = (16 * version + 128) * version + 64;
    if version >= 2 {
        let marks = version / 7 + 2;
        bits -= (25 * marks - 10) * marks - 55;
        if version >= 7 {
            bits -= 36;
        }
    }
    bits
}

/// The bytes in the order they are drawn in: the blocks one through another.
fn bytes(text: &[u8], version: usize) -> Option<Vec<u8>> {
    let (each, blocks, all) = (REPAIR[version - 1], BLOCKS[version - 1], room(version) / 8);
    let space = all - each * blocks;
    let counted = if version < 10 { 8 } else { 16 };
    let mut bits: Vec<bool> = Vec::with_capacity(space * 8);
    let mut push = |value: usize, many: usize| bits.extend((0..many).rev().map(|at| value >> at & 1 == 1));
    push(0b0100, 4);
    push(text.len(), counted);
    text.iter().for_each(|byte| push(usize::from(*byte), 8));
    if bits.len() > space * 8 {
        return None;
    }
    let end = (bits.len() + 4).min(space * 8);
    bits.resize(end.next_multiple_of(8), false);
    let mut data: Vec<u8> = bits.chunks(8).map(|own| own.iter().fold(0, |byte, bit| byte << 1 | u8::from(*bit))).collect();
    data.extend([0xec, 0x11].into_iter().cycle().take(space - data.len()));

    let short = blocks - all % blocks;
    let by = divisor(each);
    let mut rest = data.as_slice();
    let parts: Vec<(&[u8], Vec<u8>)> = (0..blocks)
        .map(|nth| {
            let (own, after) = rest.split_at(all / blocks - each + usize::from(nth >= short));
            rest = after;
            (own, repair(own, &by))
        })
        .collect();
    let longest = parts.last().map_or(0, |part| part.0.len());
    let first = (0..longest).flat_map(|at| parts.iter().filter_map(move |part| part.0.get(at)));
    let last = (0..each).flat_map(|at| parts.iter().filter_map(move |part| part.1.get(at)));
    Some(first.chain(last).copied().collect())
}

pub struct Qr {
    /// Squares on a side.
    pub wide: usize,
    dark: Vec<bool>,
    /// Squares that do not carry the text.
    fixed: Vec<bool>,
}

impl Qr {
    /// `None` for a text longer than any picture can carry.
    pub fn of(text: &str) -> Option<Qr> {
        let (version, bytes) = (1..=40).find_map(|version| bytes(text.as_bytes(), version).map(|bytes| (version, bytes)))?;
        (0..8).map(|mask| Qr::masked(version, &bytes, mask)).min_by_key(Qr::hard)
    }

    fn masked(version: usize, bytes: &[u8], mask: usize) -> Qr {
        let wide = version * 4 + 17;
        let mut own = Qr { wide, dark: vec![false; wide * wide], fixed: vec![false; wide * wide] };
        own.marks(version, mask);
        own.writes(bytes);
        for at in 0..wide * wide {
            let (x, y) = (at % wide, at / wide);
            let turns = match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => (x / 3 + y / 2) % 2 == 0,
                5 => x * y % 2 + x * y % 3 == 0,
                6 => (x * y % 2 + x * y % 3) % 2 == 0,
                _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
            };
            own.dark[at] ^= turns && !own.fixed[at];
        }
        own
    }

    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.wide + x]
    }

    fn fix(&mut self, x: usize, y: usize, dark: bool) {
        let at = y * self.wide + x;
        (self.dark[at], self.fixed[at]) = (dark, true);
    }

    /// What a camera finds the picture by, and what it has to know about it.
    fn marks(&mut self, version: usize, mask: usize) {
        let wide = self.wide;
        for at in 0..wide {
            self.fix(6, at, at % 2 == 0);
            self.fix(at, 6, at % 2 == 0);
        }
        for (cx, cy) in [(3, 3), (wide - 4, 3), (3, wide - 4)] {
            for y in (cy as isize - 4)..=(cy as isize + 4) {
                for x in (cx as isize - 4)..=(cx as isize + 4) {
                    let far = (x - cx as isize).abs().max((y - cy as isize).abs());
                    if (0..wide as isize).contains(&x) && (0..wide as isize).contains(&y) {
                        self.fix(x as usize, y as usize, far != 2 && far != 4);
                    }
                }
            }
        }
        let marks = Qr::places(version);
        let last = marks.len().saturating_sub(1);
        for (i, cx) in marks.iter().enumerate() {
            for (j, cy) in marks.iter().enumerate() {
                if matches!((i, j), (0, 0)) || (i, j) == (0, last) || (i, j) == (last, 0) {
                    continue;
                }
                for y in 0..5 {
                    for x in 0..5 {
                        let edge = x == 0 || x == 4 || y == 0 || y == 4;
                        self.fix(cx + x - 2, cy + y - 2, edge || (x, y) == (2, 2));
                    }
                }
            }
        }
        // The level of repair is 0 for the middle one.
        let left = (0..10).fold(mask, |own, _| own << 1 ^ (own >> 9) * 0x537);
        let bits = (mask << 10 | left) ^ 0x5412;
        let bit = |at: usize| bits >> at & 1 == 1;
        for (at, (x, y)) in [(8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8), (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8)].into_iter().enumerate() {
            self.fix(x, y, bit(at));
        }
        for at in 0..8 {
            self.fix(wide - 1 - at, 8, bit(at));
        }
        for at in 8..15 {
            self.fix(8, wide - 15 + at, bit(at));
        }
        self.fix(8, wide - 8, true);
        if version >= 7 {
            let left = (0..12).fold(version, |own, _| own << 1 ^ (own >> 11) * 0x1f25);
            let bits = version << 12 | left;
            for at in 0..18 {
                let (long, short) = (wide - 11 + at % 3, at / 3);
                self.fix(long, short, bits >> at & 1 == 1);
                self.fix(short, long, bits >> at & 1 == 1);
            }
        }
    }

    /// Middles of the small squares that keep a large picture straight.
    fn places(version: usize) -> Vec<usize> {
        if version == 1 {
            return Vec::new();
        }
        let many = version / 7 + 2;
        let step = if version == 32 { 26 } else { (version * 4 + many * 2 + 1) / (many * 2 - 2) * 2 };
        let end = version * 4 + 10;
        std::iter::once(6).chain((0..many - 1).rev().map(|nth| end - nth * step)).collect()
    }

    /// Two columns at a time from the right edge, up and down in turns.
    fn writes(&mut self, bytes: &[u8]) {
        let mut bits = bytes.iter().flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1 == 1));
        let columns = (0..self.wide).rev().filter(|x| *x != 6).collect::<Vec<_>>();
        for (nth, pair) in columns.chunks(2).enumerate() {
            for down in 0..self.wide {
                let y = if nth % 2 == 0 { self.wide - 1 - down } else { down };
                for x in pair {
                    let at = y * self.wide + x;
                    if !self.fixed[at] {
                        self.dark[at] = bits.next().unwrap_or(false);
                    }
                }
            }
        }
    }

    /// How hard it is for a camera: long lines of one colour, blocks of it, things
    /// that look like the marks in the corners, too much of one colour.
    fn hard(&self) -> usize {
        const LOOKS: [bool; 7] = [true, false, true, true, true, false, true];
        let wide = self.wide;
        let mut points = 0;
        for turned in [false, true] {
            for line in 0..wide {
                let own: Vec<bool> = (0..wide).map(|at| if turned { self.is_dark(line, at) } else { self.is_dark(at, line) }).collect();
                points += own.chunk_by(|x, y| x == y).filter(|run| run.len() >= 5).map(|run| run.len() - 2).sum::<usize>();
                for at in own.windows(7).enumerate().filter(|(_, part)| **part == LOOKS).map(|(at, _)| at) {
                    let clear = |from: isize| (from..from + 4).all(|at| usize::try_from(at).ok().and_then(|at| own.get(at)).is_none_or(|dark| !dark));
                    points += 40 * (usize::from(clear(at as isize - 4)) + usize::from(clear(at as isize + 7)));
                }
            }
        }
        for y in 1..wide {
            for x in 1..wide {
                let own = self.is_dark(x, y);
                points += 3 * usize::from([(x - 1, y), (x, y - 1), (x - 1, y - 1)].into_iter().all(|(x, y)| self.is_dark(x, y) == own));
            }
        }
        let dark = self.dark.iter().filter(|dark| **dark).count();
        points + (dark * 20).abs_diff(wide * wide * 10) / (wide * wide) * 10
    }

    /// The dark squares as one shape, a square being one unit.
    fn shape(&self) -> String {
        let mut path = String::new();
        for y in 0..self.wide {
            let mut x = 0;
            while x < self.wide {
                let long = (x..self.wide).take_while(|x| self.is_dark(*x, y)).count();
                if long > 0 {
                    path.push_str(&format!("M{} {}h{long}v1h-{long}z", x + MARGIN, y + MARGIN));
                }
                x += long + 1;
            }
        }
        path
    }
}

/// The picture, as large as the stylesheet makes it; `None` when the text is too
/// long for one.
pub fn picture<M: 'static>(text: &str, label: impl Into<Str>) -> Option<Node<M>> {
    let qr = Qr::of(text)?;
    let side = qr.wide + 2 * MARGIN;
    let drawing = Node::new(Kind::Drawing, "tv-qr__in").attr("viewBox", format!("0 0 {side} {side}")).child(Node::new(Kind::Path, "").place(Place::Shape { path: qr.shape(), seen: false }));
    Some(boxed("tv-qr").attr("role", "img").attr("aria-label", label).child(drawing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(qr: &Qr) -> Vec<String> {
        (0..qr.wide).map(|y| (0..qr.wide).map(|x| if qr.is_dark(x, y) { '#' } else { '.' }).collect()).collect()
    }

    /// Made by another program (qrcode-generator 1.4), read back by a camera.
    #[test]
    fn the_same_squares_as_another_program_makes() {
        for (text, mask, made) in include!("../data/qr.in") {
            let (version, bytes) = (1..=40).find_map(|version| bytes(text.as_bytes(), version).map(|bytes| (version, bytes))).expect("it fits");
            let qr = Qr::masked(version, &bytes, mask);
            let made: Vec<&str> = made.split_whitespace().collect();
            assert_eq!(rows(&qr), made, "{text}");
        }
    }

    #[test]
    fn a_text_gets_the_smallest_picture_and_a_too_long_one_gets_none() {
        let wide = |many: usize| Qr::of(&"a".repeat(many)).map(|qr| qr.wide);
        assert_eq!([wide(14), wide(15), wide(2331), wide(2332)], [Some(21), Some(25), Some(177), None]);
    }
}
