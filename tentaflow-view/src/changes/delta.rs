// =============================================================================
// File: tentaflow-view/src/changes/delta.rs
// Purpose: What differs between two texts: which lines went and which came, which
//          of them are the same line written anew and which words changed in it;
//          and three texts, when two people changed the same one.
// =============================================================================

use std::collections::HashMap;
use std::ops::Range;

/// Looking for the shortest way takes the square of its length. Longer ones are cut
/// into pieces at the lines that are only once in each text.
const FAR: usize = 800;
/// So much of a line has to stay for it to be the same line.
const ALIKE: f64 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Same,
    Gone,
    Come,
}

fn numbered<'a>(all: impl Iterator<Item = &'a str>, known: &mut HashMap<&'a str, u32>) -> Vec<u32> {
    all.map(|own| {
        let next = known.len() as u32;
        *known.entry(own).or_insert(next)
    })
    .collect()
}

/// The shortest way from one row of things to another (Myers).
fn steps(a: &[u32], b: &[u32]) -> Vec<Step> {
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (own, other) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut all = vec![Step::Same; head];
    all.extend(middle(own, other));
    all.extend(vec![Step::Same; tail]);
    all
}

fn middle(a: &[u32], b: &[u32]) -> Vec<Step> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let far = (n + m).min(FAR as isize);
    // The furthest place in `a` on each diagonal, and how it was before each step.
    let mut best = vec![0isize; 2 * far as usize + 3];
    let nth = |k: isize| (k + far + 1) as usize;
    let mut before: Vec<Vec<isize>> = Vec::new();
    let mut end = None;
    if n > 0 && m > 0 {
        'far: for d in 0..=far {
            before.push(best[nth(-d - 1)..=nth(d + 1)].to_vec());
            for k in (-d..=d).step_by(2) {
                let mut x = if k == -d || (k != d && best[nth(k - 1)] < best[nth(k + 1)]) { best[nth(k + 1)] } else { best[nth(k - 1)] + 1 };
                while x < n && x - k < m && a[x as usize] == b[(x - k) as usize] {
                    x += 1;
                }
                best[nth(k)] = x;
                if x >= n && x - k >= m {
                    end = Some(d);
                    break 'far;
                }
            }
        }
    }
    let Some(end) = end else { return in_pieces(a, b) };
    let mut all = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..=end).rev() {
        let had = |k: isize| before[d as usize][(k + d + 1) as usize];
        let k = x - y;
        let from = if k == -d || (k != d && had(k - 1) < had(k + 1)) { k + 1 } else { k - 1 };
        let begin = if d == 0 { 0 } else { had(from) };
        let floor = if d == 0 { (0, 0) } else { (begin, begin - from) };
        while x > floor.0 && y > floor.1 {
            all.push(Step::Same);
            (x, y) = (x - 1, y - 1);
        }
        if d > 0 {
            all.push(if x > floor.0 { Step::Gone } else { Step::Come });
            (x, y) = floor;
        }
    }
    all.reverse();
    all
}

fn in_pieces(a: &[u32], b: &[u32]) -> Vec<Step> {
    // Where something is, when it is there only once.
    let once = |all: &[u32]| {
        let mut places: HashMap<u32, Option<usize>> = HashMap::new();
        for (nth, own) in all.iter().enumerate() {
            places.entry(*own).and_modify(|place| *place = None).or_insert(Some(nth));
        }
        places
    };
    let there = once(b);
    let mut pairs: Vec<(usize, usize)> = once(a).into_iter().filter_map(|(own, place)| Some((place?, there.get(&own).copied().flatten()?))).collect();
    pairs.sort_unstable();
    // The longest row of them that goes down in both texts.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; pairs.len()];
    for nth in 0..pairs.len() {
        let long = ends.partition_point(|end| pairs[*end].1 < pairs[nth].1);
        before[nth] = long.checked_sub(1).map(|at| ends[at]);
        if long == ends.len() {
            ends.push(nth);
        } else {
            ends[long] = nth;
        }
    }
    let mut row = Vec::new();
    let mut at = ends.last().copied();
    while let Some(nth) = at {
        row.push(pairs[nth]);
        at = before[nth];
    }
    if row.is_empty() {
        return [vec![Step::Gone; a.len()], vec![Step::Come; b.len()]].concat();
    }
    let mut all = Vec::new();
    let (mut x, mut y) = (0, 0);
    for (own, other) in row.into_iter().rev() {
        all.extend(steps(&a[x..own], &b[y..other]));
        all.push(Step::Same);
        (x, y) = (own + 1, other + 1);
    }
    all.extend(steps(&a[x..], &b[y..]));
    all
}

/// Lines that went and lines that came in their place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// Every place where the texts differ, from the top.
pub fn changes(a: &[String], b: &[String]) -> Vec<Change> {
    let mut known = HashMap::new();
    let (own, other) = (numbered(a.iter().map(String::as_str), &mut known), numbered(b.iter().map(String::as_str), &mut known));
    let mut all: Vec<Change> = Vec::new();
    let (mut x, mut y) = (0, 0);
    let mut goes_on = false;
    for step in steps(&own, &other) {
        let (gone, come) = (usize::from(step != Step::Come), usize::from(step != Step::Gone));
        if step == Step::Same {
            goes_on = false;
        } else {
            if !goes_on {
                all.push(Change { old: x..x, new: y..y });
            }
            goes_on = true;
            let last = all.last_mut().expect("a change that was begun");
            (last.old.end, last.new.end) = (x + gone, y + come);
        }
        (x, y) = (x + gone, y + come);
    }
    // The same lines may be said to have come a little higher or lower. The best place
    // is where they begin like a part of their own; two changes never touch.
    for nth in 0..all.len() {
        let above = nth.checked_sub(1).map_or(0, |nth| all[nth].old.end + 1);
        let under = all.get(nth + 1).map_or(a.len(), |next| next.old.start - 1);
        let own = &mut all[nth];
        let (lines, range) = if own.old.is_empty() { (b, &own.new) } else { (a, &own.old) };
        if own.old.is_empty() || own.new.is_empty() {
            let slid = slide(lines, range, own.old.start - above, under - own.old.end);
            (own.old, own.new) = (shifted(&own.old, slid), shifted(&own.new, slid));
        }
    }
    all
}

fn shifted(range: &Range<usize>, by: isize) -> Range<usize> {
    range.start.saturating_add_signed(by)..range.end.saturating_add_signed(by)
}

/// How far to move a block of lines so that it begins and ends well. It never goes
/// past the lines that are the same on both sides of it.
fn slide(lines: &[String], range: &Range<usize>, above: usize, under: usize) -> isize {
    let up = (1..=above.min(range.start)).take_while(|by| lines[range.start - by] == lines[range.end - by]).count();
    let down = (0..under.min(lines.len() - range.end)).take_while(|by| lines[range.start + by] == lines[range.end + by]).count();
    let margin = |nth: usize| lines.get(nth).filter(|line| !line.trim().is_empty()).map(|line| line.len() - line.trim_start().len());
    // Less is better: an empty line before it, and little margin at both ends.
    let cost = |by: isize| {
        let (first, last) = (range.start.saturating_add_signed(by), range.end.saturating_add_signed(by));
        let before = first.checked_sub(1).is_none_or(|nth| margin(nth).is_none());
        (margin(first).map_or(1000, |own| 2 * own) + usize::from(!before), margin(last - 1).is_some() as usize, by.unsigned_abs())
    };
    (-(up as isize)..=down as isize).min_by_key(|by| cost(*by)).unwrap_or(0)
}

/// Words, gaps and marks of a line.
fn words(line: &str) -> Vec<&str> {
    let mut all = Vec::new();
    let mut begin = 0;
    let kind = |letter: char| if letter.is_alphanumeric() || letter == '_' { 1 } else if letter.is_whitespace() { 2 } else { 0 };
    let mut last = 0;
    for (at, letter) in line.char_indices() {
        if at > 0 && (kind(letter) != last || last == 0) {
            all.push(&line[begin..at]);
            begin = at;
        }
        last = kind(letter);
    }
    if begin < line.len() {
        all.push(&line[begin..]);
    }
    all
}

/// A piece of a line that was written anew, and whether it stayed.
pub type Piece = (Step, String);

/// The line as it was and as it is, in one row of pieces. `None` when they have too
/// little in common to be the same line.
pub fn pieces(a: &str, b: &str) -> Option<Vec<Piece>> {
    let mut known = HashMap::new();
    let (own, other) = (words(a), words(b));
    let steps = steps(&numbered(own.iter().copied(), &mut known), &numbered(other.iter().copied(), &mut known));
    let (mut x, mut y) = (0, 0);
    let mut all: Vec<Piece> = Vec::new();
    let mut same = 0;
    let (mut gone, mut come) = (String::new(), String::new());
    let count = steps.len();
    for (nth, step) in steps.iter().enumerate() {
        match step {
            Step::Same => {
                let word = own[x];
                (x, y) = (x + 1, y + 1);
                // A gap between two changed words belongs to them.
                let lone = word.trim().is_empty() && !(gone.is_empty() && come.is_empty()) && nth + 1 < count && steps[nth + 1] != Step::Same;
                if lone {
                    gone.push_str(word);
                    come.push_str(word);
                    continue;
                }
                same += word.trim().chars().count();
                for (step, says) in [(Step::Gone, std::mem::take(&mut gone)), (Step::Come, std::mem::take(&mut come))] {
                    if !says.is_empty() {
                        all.push((step, says));
                    }
                }
                match all.last_mut() {
                    Some((Step::Same, says)) => says.push_str(word),
                    _ => all.push((Step::Same, word.to_owned())),
                }
            }
            Step::Gone => {
                gone.push_str(own[x]);
                x += 1;
            }
            Step::Come => {
                come.push_str(other[y]);
                y += 1;
            }
        }
    }
    for (step, says) in [(Step::Gone, gone), (Step::Come, come)] {
        if !says.is_empty() {
            all.push((step, says));
        }
    }
    let letters = |line: &str| line.chars().filter(|letter| !letter.is_whitespace()).count();
    let long = letters(a).max(letters(b));
    (long == 0 || same as f64 / long as f64 >= ALIKE).then_some(all)
}

/// A line that was, the one that is in its place, or both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub pieces: Option<Vec<Piece>>,
}

/// Which line that came is which that went.
pub fn rows(a: &[String], b: &[String], change: &Change) -> Vec<Row> {
    let (own, other) = (&a[change.old.clone()], &b[change.new.clone()]);
    let mut all = Vec::new();
    let between = |olds: Range<usize>, news: Range<usize>, all: &mut Vec<Row>| {
        for nth in 0..olds.len().max(news.len()) {
            let place = |range: &Range<usize>, first: usize| (nth < range.len()).then(|| first + range.start + nth);
            all.push(Row { old: place(&olds, change.old.start), new: place(&news, change.new.start), pieces: None });
        }
    };
    let (mut x, mut y) = (0, 0);
    if own.len() * other.len() <= 2500 {
        let alike: Vec<Vec<Option<Vec<Piece>>>> = own.iter().map(|a| other.iter().map(|b| pieces(a, b)).collect()).collect();
        let near = |x: usize, y: usize| {
            alike[x][y].as_ref().map(|all| {
                let same: usize = all.iter().filter(|(step, _)| *step == Step::Same).map(|(_, says)| says.trim().len()).sum();
                same as f64 / own[x].trim().len().max(other[y].trim().len()).max(1) as f64
            })
        };
        // The most that can stay from here to the end.
        let mut best = vec![vec![0.0f64; other.len() + 1]; own.len() + 1];
        for x in (0..own.len()).rev() {
            for y in (0..other.len()).rev() {
                best[x][y] = best[x + 1][y].max(best[x][y + 1]).max(near(x, y).map_or(0.0, |near| near + best[x + 1][y + 1]));
            }
        }
        let (mut a, mut b) = (0, 0);
        while a < own.len() && b < other.len() {
            if near(a, b).is_some_and(|near| near > 0.0 && near + best[a + 1][b + 1] >= best[a][b]) {
                between(x..a, y..b, &mut all);
                all.push(Row { old: Some(change.old.start + a), new: Some(change.new.start + b), pieces: alike[a][b].clone() });
                (a, b) = (a + 1, b + 1);
                (x, y) = (a, b);
            } else if best[a + 1][b] >= best[a][b + 1] {
                a += 1;
            } else {
                b += 1;
            }
        }
    }
    between(x..own.len(), y..other.len(), &mut all);
    all
}

/// Where the second text differs from the first, when both were made from `base`:
/// what only the second one changed, and (`true`) what both changed.
pub fn merged(base: &[String], mine: &[String], theirs: &[String]) -> Vec<(Change, bool)> {
    // The line each line of the base became, where it stayed.
    let stayed = |other: &[String]| {
        let mut all = vec![None; base.len()];
        let mut from = (0, 0);
        let mut ends = changes(base, other);
        ends.push(Change { old: base.len()..base.len(), new: other.len()..other.len() });
        for change in ends {
            for nth in 0..change.old.start - from.0 {
                all[from.0 + nth] = Some(from.1 + nth);
            }
            from = (change.old.end, change.new.end);
        }
        all
    };
    let (own, other) = (stayed(mine), stayed(theirs));
    let mut all = Vec::new();
    let (mut b, mut m, mut t) = (0, 0, 0);
    loop {
        // The next line of the base that stayed in both.
        let next = (b..base.len()).find(|nth| own[*nth].is_some() && other[*nth].is_some());
        let (end, m_end, t_end) = next.map_or((base.len(), mine.len(), theirs.len()), |nth| (nth, own[nth].expect("a line"), other[nth].expect("a line")));
        let (was, is, new) = (&base[b..end], &mine[m..m_end], &theirs[t..t_end]);
        if new != was && new != is {
            all.push((Change { old: m..m_end, new: t..t_end }, is != was));
        }
        let Some(_) = next else { return all };
        (b, m, t) = (end + 1, m_end + 1, t_end + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(says: &str) -> Vec<String> {
        says.split('\n').map(str::to_owned).collect()
    }

    /// The new text, made of the old one and the changes.
    fn made(a: &[String], b: &[String], changes: &[Change]) -> Vec<String> {
        let mut all = Vec::new();
        let mut at = 0;
        for change in changes {
            all.extend_from_slice(&a[at..change.old.start]);
            assert_eq!(all.len(), change.new.start, "{change:?}");
            all.extend_from_slice(&b[change.new.clone()]);
            at = change.old.end;
        }
        all.extend_from_slice(&a[at..]);
        all
    }

    #[test]
    fn the_new_text_is_the_old_one_with_the_changes() {
        let mut seed = 3u64;
        let mut next = |many: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % many
        };
        for _ in 0..3000 {
            let text = |next: &mut dyn FnMut(usize) -> usize| -> Vec<String> { (0..next(12)).map(|_| ["a", "b", "  c", "", "  d"][next(5)].to_owned()).collect() };
            let (a, b) = (text(&mut next), text(&mut next));
            let all = changes(&a, &b);
            assert_eq!(made(&a, &b, &all), b, "{a:?} {b:?} {all:?}");
            for change in &all {
                assert!(!(change.old.is_empty() && change.new.is_empty()));
                let rows = rows(&a, &b, change);
                assert_eq!(rows.iter().filter_map(|row| row.old).collect::<Vec<_>>(), change.old.clone().collect::<Vec<_>>());
                assert_eq!(rows.iter().filter_map(|row| row.new).collect::<Vec<_>>(), change.new.clone().collect::<Vec<_>>());
            }
            assert!(all.windows(2).all(|pair| pair[0].old.end < pair[1].old.start || pair[0].new.end < pair[1].new.start));
        }
    }

    #[test]
    fn it_is_the_shortest_way() {
        let (a, b) = (lines("a\nb\nc\na\nb\nb\na"), lines("c\nb\na\nb\na\nc"));
        let many: usize = changes(&a, &b).iter().map(|change| change.old.len() + change.new.len()).sum();
        assert_eq!(many, 5);
        assert!(changes(&a, &a).is_empty());
        // Nothing in common, and too far.
        let (a, b): (Vec<String>, Vec<String>) = ((0..4000).map(|nth| format!("a{nth}")).collect(), (0..4000).map(|nth| format!("b{nth}")).collect());
        assert_eq!(changes(&a, &b), [Change { old: 0..4000, new: 0..4000 }]);
        // Every third line of a long text is another one now.
        let b: Vec<String> = a.iter().enumerate().map(|(nth, line)| if nth % 3 == 0 { "x".into() } else { line.clone() }).collect();
        let all = changes(&a, &b);
        assert_eq!((all.len(), made(&a, &b, &all)), (1334, b));
    }

    #[test]
    fn a_new_part_begins_where_it_should() {
        let a = lines("fn a() {\n    x\n}\n\nfn c() {\n    z\n}");
        let b = lines("fn a() {\n    x\n}\n\nfn b() {\n    y\n}\n\nfn c() {\n    z\n}");
        assert_eq!(changes(&a, &b), [Change { old: 4..4, new: 4..8 }]);
        assert_eq!(changes(&b, &a), [Change { old: 4..8, new: 4..4 }]);
    }

    #[test]
    fn words_that_changed() {
        let show = |a, b| pieces(a, b).map(|all| all.into_iter().map(|(step, says)| format!("{}{says}", if step == Step::Same { "" } else if step == Step::Gone { "-" } else { "+" })).collect::<Vec<_>>());
        assert_eq!(show("max(b.dawak) as x", "max(b.dawka) as x"), Some(vec!["max(b.".into(), "-dawak".into(), "+dawka".into(), ") as x".into()]));
        assert_eq!(show("wraca co dwa lata idzie", "wraca co trzy miesiące idzie"), Some(vec!["wraca co ".into(), "-dwa lata".into(), "+trzy miesiące".into(), " idzie".into()]));
        assert_eq!(show("ala ma kota", "zupełnie coś innego"), None);
        assert_eq!(show("a", "a b"), Some(vec!["a".into(), "+ b".into()]));
    }

    #[test]
    fn a_line_finds_the_one_it_was() {
        let (a, b) = (lines("let a = 1;\nlet b = 2;"), lines("// nowe\nlet a = 10;\nlet b = 2 + 3;"));
        let all = rows(&a, &b, &Change { old: 0..2, new: 0..3 });
        assert_eq!(all.iter().map(|row| (row.old, row.new, row.pieces.is_some())).collect::<Vec<_>>(), [(None, Some(0), false), (Some(0), Some(1), true), (Some(1), Some(2), true)]);
    }

    #[test]
    fn two_people_and_one_text() {
        let base = lines("a\nb\nc\nd\ne\nf\ng");
        let mine = lines("a\nB\nc\nd\ne\nX\ng\nh");
        let theirs = lines("a\nb\nc\nD\ne\nY\ng\nh");
        // Mine alone is left as it is, theirs alone is a change, the same in both is
        // nothing, and one place is written by both.
        assert_eq!(merged(&base, &mine, &theirs), [(Change { old: 3..4, new: 3..4 }, false), (Change { old: 5..6, new: 5..6 }, true)]);
        assert!(merged(&base, &mine, &mine).is_empty());
        assert!(merged(&base, &mine, &base).is_empty());
        assert_eq!(merged(&base, &base, &theirs).iter().map(|(change, both)| (change.clone(), *both)).collect::<Vec<_>>(), changes(&base, &theirs).into_iter().map(|change| (change, false)).collect::<Vec<_>>());
        assert_eq!(merged(&[], &lines("a"), &lines("b")), [(Change { old: 0..1, new: 0..1 }, true)]);
    }
}
