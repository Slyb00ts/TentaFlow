// =============================================================================
// File: tentaflow-view/src/relations/layout.rs
// Purpose: Where things lie: those that belong together near each other, in rings
//          around the most important one, or in layers. The same things always
//          come to the same places.
// =============================================================================

const PUSH: f64 = 5600.0;
const LONG: f64 = 118.0;
const PULL: f64 = 0.035;
const HOME: f64 = 0.014;
const CALMS: f64 = 0.82;
const COOLS: f64 = 0.982;
/// Colder than this nothing moves any more.
const COLD: f64 = 0.02;
/// Free place between two things.
const APART: f64 = 22.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub x: f64,
    pub y: f64,
    vx: f64,
    vy: f64,
    pub r: f64,
    /// A hand holds it, or has put it there.
    pub held: bool,
}

/// `0..1`, always the same for the same name.
fn noise(name: &str, salt: u32) -> f64 {
    let hash = name.bytes().fold(0x811c_9dc5 ^ salt, |sum: u32, byte| (sum ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    // The last letters change only the low bits.
    f64::from(hash.wrapping_mul(0x9e37_79b1) >> 12) / f64::from(1u32 << 20)
}

impl Body {
    /// Somewhere around the middle of `many`.
    pub fn new(name: &str, many: usize, r: f64) -> Body {
        let (turn, far) = (noise(name, 7) * std::f64::consts::TAU, 30.0 + noise(name, 13) * 34.0 * (many as f64).sqrt());
        Body { x: turn.cos() * far, y: turn.sin() * far, r, ..Body::default() }
    }

    /// The same place with another size.
    pub fn sized(self, r: f64) -> Body {
        Body { r, ..self }
    }

    /// Beside another one, which was there before it.
    pub fn beside(name: &str, other: &Body, r: f64) -> Body {
        let turn = noise(name, 7) * std::f64::consts::TAU;
        Body { x: other.x + turn.cos() * LONG * 0.7, y: other.y + turn.sin() * LONG * 0.7, r, ..Body::default() }
    }
}

/// One step: everything pushes everything away, a tie pulls, and nothing goes too
/// far from the middle. `flat` is how much wider than high the window is.
pub fn step(all: &mut [Body], ties: &[(usize, usize)], heat: &mut f64, flat: f64) {
    for a in 0..all.len() {
        let (first, rest) = all.split_at_mut(a + 1);
        let one = &mut first[a];
        for (b, other) in rest.iter_mut().enumerate() {
            let (mut dx, mut dy) = (one.x - other.x, one.y - other.y);
            if dx * dx + dy * dy < 1.0 {
                let turn = (a * 31 + b * 17) as f64;
                (dx, dy) = (turn.cos(), turn.sin());
            }
            let far2 = dx * dx + dy * dy;
            let far = far2.sqrt();
            let least = one.r + other.r + APART;
            let force = PUSH * *heat / far2 + if far < least { (least - far) * 0.22 * *heat } else { 0.0 };
            let (fx, fy) = (dx / far * force, dy / far * force);
            one.vx += fx;
            one.vy += fy;
            other.vx -= fx;
            other.vy -= fy;
        }
    }
    for (a, b) in ties {
        let (dx, dy) = (all[*b].x - all[*a].x, all[*b].y - all[*a].y);
        let far = dx.hypot(dy).max(1.0);
        let force = PULL * (far - LONG - all[*a].r - all[*b].r) * *heat;
        let (fx, fy) = (dx / far * force, dy / far * force);
        all[*a].vx += fx;
        all[*a].vy += fy;
        all[*b].vx -= fx;
        all[*b].vy -= fy;
    }
    let (home_x, home_y) = (HOME / flat, HOME * flat);
    for own in all {
        if own.held {
            (own.vx, own.vy) = (0.0, 0.0);
            continue;
        }
        own.vx = (own.vx - own.x * home_x * *heat) * CALMS;
        own.vy = (own.vy - own.y * home_y * *heat) * CALMS;
        // A thing thrown far away would never come back into the picture.
        let quick = own.vx.hypot(own.vy);
        let most = (60.0 / quick.max(1e-9)).min(1.0);
        own.x += own.vx * most;
        own.y += own.vy * most;
    }
    *heat *= COOLS;
    if *heat < COLD {
        *heat = 0.0;
    }
}

/// How many ties away every thing is; `None` cannot be reached.
pub fn ways(from: usize, near: &[Vec<usize>]) -> Vec<Option<usize>> {
    let mut far = vec![None; near.len()];
    far[from] = Some(0);
    let mut row = std::collections::VecDeque::from([from]);
    while let Some(own) = row.pop_front() {
        for next in &near[own] {
            if far[*next].is_none() {
                far[*next] = far[own].map(|own| own + 1);
                row.push_back(*next);
            }
        }
    }
    far
}

/// The ways without those that close a circle.
fn forward(many: usize, led: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut next = vec![Vec::new(); many];
    for (a, b) in led {
        next[*a].push(*b);
    }
    // 1 while everything behind a thing is being asked, 2 after that.
    let (mut state, mut all) = (vec![0u8; many], Vec::new());
    for from in 0..many {
        if state[from] > 0 {
            continue;
        }
        state[from] = 1;
        let mut row = vec![(from, 0)];
        while let Some((own, nth)) = row.last_mut() {
            let Some(to) = next[*own].get(*nth).copied() else {
                state[*own] = 2;
                row.pop();
                continue;
            };
            *nth += 1;
            if state[to] != 1 {
                all.push((*own, to));
            }
            if state[to] == 0 {
                state[to] = 1;
                row.push((to, 0));
            }
        }
    }
    all
}

/// Things in rows: by the ways that lead one way, or by how far they are from the
/// one with the most ties.
fn rows(near: &[Vec<usize>], led: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let many = near.len();
    let mut row = vec![0usize; many];
    if led.is_empty() {
        let mut left: Vec<usize> = (0..many).collect();
        left.sort_by_key(|own| std::cmp::Reverse(near[*own].len()));
        let mut seen = vec![false; many];
        for from in left {
            if !seen[from] {
                for (own, far) in ways(from, near).into_iter().enumerate() {
                    if let Some(far) = far {
                        (row[own], seen[own]) = (far, true);
                    }
                }
            }
        }
    } else {
        // The longest way from a beginning.
        let led = forward(many, led);
        for _ in 0..many {
            let mut moved = false;
            for (a, b) in &led {
                if row[*b] < row[*a] + 1 {
                    (row[*b], moved) = (row[*a] + 1, true);
                }
            }
            if !moved {
                break;
            }
        }
    }
    let mut all: Vec<Vec<usize>> = vec![Vec::new(); row.iter().max().map_or(0, |most| most + 1)];
    for (own, row) in row.into_iter().enumerate() {
        all[row].push(own);
    }
    all.retain(|row| !row.is_empty());
    // Each stands over the middle of those it is tied with, so fewer lines cross.
    let mut place = vec![0.0f64; many];
    for _ in 0..4 {
        for row in &mut all {
            row.sort_by(|a, b| place[*a].total_cmp(&place[*b]).then(a.cmp(b)));
            let half = (row.len() as f64 - 1.0) / 2.0;
            for (nth, own) in row.iter().enumerate() {
                place[*own] = nth as f64 - half;
            }
        }
        let had = place.clone();
        for (own, near) in near.iter().enumerate().filter(|own| !own.1.is_empty()) {
            place[own] = near.iter().map(|other| had[*other]).sum::<f64>() / near.len() as f64;
        }
    }
    all
}

pub fn layers(all: &mut [Body], near: &[Vec<usize>], led: &[(usize, usize)]) {
    let rows = rows(near, led);
    // A long row goes up and down in steps, so that all of it stays near and every
    // name has room under its thing.
    let most = ((all.len() as f64).sqrt() * 1.7).ceil().max(7.0) as usize;
    let steps = |row: &Vec<usize>| row.len().div_ceil(most).max(1);
    let wide = (900.0 / rows.iter().map(|row| row.len().div_ceil(steps(row))).max().unwrap_or(1) as f64).clamp(104.0, 170.0);
    let mut y = 0.0;
    for row in &rows {
        let steps = steps(row);
        for (at, own) in row.iter().enumerate() {
            all[*own].x = (at as f64 - (row.len() as f64 - 1.0) / 2.0) * wide / steps as f64;
            all[*own].y = y + (at % steps) as f64 * 56.0;
        }
        y += 112.0 + (steps - 1) as f64 * 56.0;
    }
}

/// How far from the middle every ring is.
pub fn rings(all: &mut [Body], near: &[Vec<usize>]) -> Vec<f64> {
    let Some(middle) = (0..near.len()).max_by_key(|own| (near[*own].len(), std::cmp::Reverse(*own))) else { return Vec::new() };
    let mut all_wide = Vec::new();
    let far = ways(middle, near);
    let last = far.iter().flatten().max().map_or(0, |far| far + 1);
    let mut turn = vec![0.0f64; near.len()];
    let mut before = 0.0;
    for ring in 0..=last {
        let mut row: Vec<usize> = (0..near.len()).filter(|own| far[*own].unwrap_or(last) == ring).collect();
        if row.is_empty() {
            continue;
        }
        // Those that belong to one thing of the ring before stand side by side.
        let from = |own: usize| near[own].iter().copied().filter(|other| far[*other].is_some_and(|far| far < ring)).min().map_or(0.0, |other| turn[other]);
        row.sort_by(|a, b| from(*a).total_cmp(&from(*b)).then(a.cmp(b)));
        // As far as it has to be for all of them, but never on the ring before.
        let wide = if ring == 0 { 0.0 } else { (before + 112.0f64).max(row.len() as f64 * 62.0 / std::f64::consts::TAU) };
        for (nth, own) in row.iter().enumerate() {
            turn[*own] = nth as f64 / row.len() as f64 * std::f64::consts::TAU + ring as f64 * 0.4;
            (all[*own].x, all[*own].y) = (turn[*own].cos() * wide, turn[*own].sin() * wide);
        }
        before = wide;
        if wide > 0.0 {
            all_wide.push(wide);
        }
    }
    all_wide
}
