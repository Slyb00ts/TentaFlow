// =============================================================================
// File: tentaflow-view/src/changes/mod.rs
// Purpose: Two versions of a text beside each other: what went, what came, which
//          words changed. A change can be taken or left one by one, and where two
//          people wrote in the same place, one of them, or both, is chosen. The
//          owner asks `result()` and `is_done()`, and gets `decided` and `save`.
// =============================================================================

pub mod delta;
mod view;

use std::ops::Range;

use crate::code::{self, Inside, Tongue};
use crate::data::Value;
use crate::locale::Locale;
use crate::node::Str;
use crate::parts::Kept;
use crate::run::{Control, Cx};

use delta::{Change, Row};

/// Lines around a change that are always shown.
const AROUND: usize = 3;
/// Lines that come with one press.
const MORE: usize = 20;
/// Lines of one change, and changes, that are drawn before somebody asks for more.
const LINES: usize = 300;
const PARTS: usize = 100;
/// Narrower than this the versions are never side by side.
const WIDE: f64 = 720.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// What went, and under it what came.
    Under,
    Beside,
    /// One text with words crossed out and words added, for what people read.
    Within,
}

/// What happens with a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fate {
    #[default]
    Waits,
    Taken,
    Left,
    /// Of two people both keep what they wrote.
    Both,
}

impl Fate {
    pub fn name(self) -> &'static str {
        match self {
            Fate::Waits => "waits",
            Fate::Taken => "taken",
            Fate::Left => "left",
            Fate::Both => "both",
        }
    }
}

#[derive(Clone, Debug)]
pub enum ChangesMsg {
    Way(Way),
    Sized(f64),
    Decide(usize, Fate),
    /// All that still wait, but never where two people wrote.
    Rest(Fate),
    Next { back: bool },
    /// Lines between the changes: from above, from below or all of them.
    Open(usize, End),
    /// The rest of a long change.
    Lines(usize),
    Parts,
    More,
    Shut,
    Fold,
    CopyResult,
    Save,
    Saved(Result<(), Str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Above,
    Under,
    All,
}

struct Part {
    change: Change,
    rows: Vec<Row>,
    /// Two people wrote here.
    clash: bool,
    fate: Fate,
    drawn: usize,
}

pub struct Changes {
    locale: Locale,
    name: Option<Str>,
    /// What it was called before.
    was: Option<Str>,
    tongue: Tongue,
    before: Vec<String>,
    after: Vec<String>,
    begins: [Vec<Inside>; 2],
    parts: Vec<Part>,
    /// Lines shown after the change above and before the one below, for every gap: as
    /// many as came with each press.
    open: Vec<(Vec<usize>, Vec<usize>)>,
    way: Way,
    /// Something people read, not code.
    prose: bool,
    reviews: bool,
    folds: bool,
    folded: bool,
    wide: f64,
    here: Option<usize>,
    many: usize,
    more: bool,
    kept: Kept,
}

/// A text without a letter has no lines, so a new file is only lines that came.
fn lines(says: &str) -> Vec<String> {
    if says.is_empty() {
        return Vec::new();
    }
    says.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect()
}

impl Changes {
    pub fn new(locale: Locale, language: &str, before: &str, after: &str) -> Changes {
        let (before, after) = (lines(before), lines(after));
        let all = delta::changes(&before, &after).into_iter().map(|change| (change, false)).collect();
        Changes::of(locale, language, before, after, all)
    }

    /// Two people changed `base`. Shown is what comes with `theirs`; where both wrote
    /// in one place, somebody has to choose.
    pub fn merge(locale: Locale, language: &str, base: &str, mine: &str, theirs: &str) -> Changes {
        let (mine, theirs) = (lines(mine), lines(theirs));
        let all = delta::merged(&lines(base), &mine, &theirs);
        Changes { reviews: true, ..Changes::of(locale, language, mine, theirs, all) }
    }

    fn of(locale: Locale, language: &str, before: Vec<String>, after: Vec<String>, all: Vec<(Change, bool)>) -> Changes {
        let tongue = code::tongue(language);
        let begins = [&before, &after].map(|own| {
            let mut inside = Inside::Nothing;
            own.iter()
                .map(|line| {
                    let next = code::line(&tongue, inside, line).1;
                    std::mem::replace(&mut inside, next)
                })
                .collect()
        });
        let parts: Vec<Part> = all.into_iter().map(|(change, clash)| Part { rows: delta::rows(&before, &after, &change), change, clash, fate: Fate::Waits, drawn: LINES }).collect();
        let open = vec![Default::default(); parts.len() + 1];
        Changes { locale, name: None, was: None, tongue, before, after, begins, parts, open, way: Way::Under, prose: false, reviews: false, folds: false, folded: false, wide: 0.0, here: None, many: PARTS, more: false, kept: Kept::Quiet }
    }

    pub fn named(mut self, name: &str) -> Changes {
        self.name = Some(name.into());
        self
    }

    /// It was called otherwise before.
    pub fn renamed(mut self, was: &str) -> Changes {
        self.was = Some(was.into());
        self
    }

    /// Every change is taken or left.
    pub fn reviewed(mut self) -> Changes {
        self.reviews = true;
        self
    }

    /// One of many files on a screen: as high as it is, and it can be folded.
    pub fn one_of_many(mut self, folded: bool) -> Changes {
        (self.folds, self.folded) = (true, folded);
        self
    }

    /// A text people read: in its own letters, with words crossed out and added.
    pub fn prose(mut self) -> Changes {
        (self.prose, self.way) = (true, Way::Within);
        self
    }

    pub fn way(mut self, way: Way) -> Changes {
        self.way = way;
        self
    }

    pub fn is_done(&self) -> bool {
        self.parts.iter().all(|part| part.fate != Fate::Waits)
    }

    pub fn fates(&self) -> impl Iterator<Item = Fate> + '_ {
        self.parts.iter().map(|part| part.fate)
    }

    /// Lines that came and lines that went.
    pub fn counts(&self) -> (usize, usize) {
        self.parts.iter().fold((0, 0), |(come, gone), part| (come + part.change.new.len(), gone + part.change.old.len()))
    }

    /// The text with what was taken; what still waits is as it was.
    pub fn result(&self) -> String {
        let mut all: Vec<&str> = Vec::new();
        let mut at = 0;
        for part in &self.parts {
            all.extend(self.before[at..part.change.old.start].iter().map(String::as_str));
            if part.fate != Fate::Taken {
                all.extend(self.before[part.change.old.clone()].iter().map(String::as_str));
            }
            if matches!(part.fate, Fate::Taken | Fate::Both) {
                all.extend(self.after[part.change.new.clone()].iter().map(String::as_str));
            }
            at = part.change.old.end;
        }
        all.extend(self.before[at..].iter().map(String::as_str));
        all.join("\n")
    }

    /// Lines of the first text between the changes, before the change `nth`.
    fn gap(&self, nth: usize) -> Range<usize> {
        let from = nth.checked_sub(1).map_or(0, |nth| self.parts[nth].change.old.end);
        from..self.parts.get(nth).map_or(self.before.len(), |part| part.change.old.start)
    }

    /// What of a gap nobody opened yet. So little that a button would take its place
    /// is shown anyway.
    fn hidden(&self, nth: usize) -> Range<usize> {
        let gap = self.gap(nth);
        let (above, under) = (self.open[nth].0.iter().sum::<usize>(), self.open[nth].1.iter().sum::<usize>());
        let first = (gap.start + if nth == 0 { above } else { above + AROUND }).min(gap.end);
        let last = gap.end.saturating_sub(if nth == self.parts.len() { under } else { under + AROUND }).max(first);
        first..last
    }

    fn decided(&mut self, nth: usize, fate: Fate, cx: &mut Cx<ChangesMsg>) {
        let Some(part) = self.parts.get_mut(nth) else { return };
        part.fate = fate;
        self.kept = if self.fates().any(|fate| fate != Fate::Waits) { Kept::Changed } else { Kept::Quiet };
        cx.emit("decided", vec![("change".into(), Value::Number(nth as f64)), ("fate".into(), Value::Text(fate.name().into()))]);
    }
}

impl Control for Changes {
    type Msg = ChangesMsg;

    fn view(&self) -> crate::Node<ChangesMsg> {
        self.draw()
    }

    fn update(&mut self, message: ChangesMsg, cx: &mut Cx<ChangesMsg>) {
        match message {
            ChangesMsg::Way(way) => {
                self.way = way;
                self.more = false;
            }
            ChangesMsg::Sized(wide) => {
                cx.draw = (self.wide < WIDE) != (wide < WIDE);
                self.wide = wide;
            }
            ChangesMsg::Decide(nth, fate) => {
                self.decided(nth, fate, cx);
                self.here = Some(nth);
                // The button that was pressed is gone; another one is in its place.
                cx.effects.push(crate::Effect::Focus { key: format!("does-{nth}").into(), select: false });
            }
            ChangesMsg::Rest(fate) => {
                self.more = false;
                for nth in 0..self.parts.len() {
                    if self.parts[nth].fate == Fate::Waits && !self.parts[nth].clash {
                        self.decided(nth, fate, cx);
                    }
                }
                if let Some(nth) = self.parts.iter().position(|part| part.fate == Fate::Waits) {
                    self.here = Some(nth);
                    cx.effects.push(crate::Effect::Reveal(format!("part-{nth}").into()));
                }
            }
            ChangesMsg::Next { back } => {
                let many = self.parts.len();
                if many == 0 {
                    cx.draw = false;
                    return;
                }
                let next = match (self.here, back) {
                    (None, false) => 0,
                    (None, true) => many - 1,
                    (Some(here), false) => (here + 1) % many,
                    (Some(here), true) => (here + many - 1) % many,
                };
                self.here = Some(next);
                self.many = self.many.max(next + 1);
                cx.effects.push(crate::Effect::Reveal(format!("part-{next}").into()));
            }
            ChangesMsg::Open(nth, end) => {
                let hidden = self.hidden(nth).len();
                let (above, under) = &mut self.open[nth];
                match end {
                    End::Above => above.push(MORE.min(hidden)),
                    End::Under => under.push(MORE.min(hidden)),
                    End::All => above.push(hidden),
                }
            }
            ChangesMsg::Lines(nth) => self.parts[nth].drawn += LINES,
            ChangesMsg::Parts => self.many += PARTS,
            ChangesMsg::More => self.more = !self.more,
            ChangesMsg::Shut => self.more = false,
            ChangesMsg::Fold => self.folded = !self.folded,
            ChangesMsg::CopyResult => {
                self.more = false;
                cx.effects.push(crate::Effect::Copy(self.result()));
                cx.say(crate::Say::good(self.locale.t("note.copied")));
            }
            ChangesMsg::Save => {
                self.kept = Kept::Saving;
                cx.emit("save", vec![("text".into(), Value::Text(self.result().into()))]);
            }
            ChangesMsg::Saved(answer) => {
                if self.kept == Kept::Saving {
                    self.kept = answer.map_or_else(Kept::Failed, |()| Kept::Saved);
                }
            }
        }
    }
}
