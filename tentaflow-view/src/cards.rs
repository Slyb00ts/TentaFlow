// =============================================================================
// File: tentaflow-view/src/cards.rs
// Purpose: What a screen says about a thing before anybody asks: numbers on
//          tiles, what the thing is, what happened to it, what is wrong with it.
// =============================================================================

use crate::chart::small::spark;
use crate::data::{Field, FieldKind, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};

/// The digits of a number that turns to its new value; anything else stands.
/// Places are counted from the end, so a number may grow by a digit.
pub fn rolling<M: 'static>(says: &str) -> Node<M> {
    const DIGITS: &str = "0\n1\n2\n3\n4\n5\n6\n7\n8\n9";
    let many = says.chars().count();
    boxed("tv-roll").attr("role", "img").attr("aria-label", says.to_owned()).all(says.chars().enumerate().map(|(at, sign)| {
        let place = many - at;
        match sign.to_digit(10) {
            Some(digit) => boxed("tv-roll__digit").key(format!("d{place}")).child(text("tv-roll__strip", DIGITS).place(Place::Var("--digit", digit.to_string()))),
            None => text("tv-roll__sign", sign.to_string()).key(format!("s{place}")),
        }
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
}

/// One number of a screen, big, with the sentence that says if it is a good one.
pub struct Figure {
    name: Str,
    /// The value in pieces: a number is big, a word next to it is small.
    pieces: Vec<(bool, String)>,
    glyph: Option<&'static str>,
    says: Str,
    tone: Tone,
    way: Option<Way>,
    line: Vec<Option<f64>>,
    alarm: bool,
}

fn is_number(sign: char) -> bool {
    sign.is_ascii_digit() || matches!(sign, ',' | '.' | '\u{2212}' | '-')
}

/// `1 h 20 min` is four pieces; `7,1 TB z 10` with only the `first` number big is two.
fn pieces(says: &str, first: bool) -> Vec<(bool, String)> {
    let mut all: Vec<(bool, String)> = Vec::new();
    let mut signs = says.chars().peekable();
    while let Some(sign) = signs.next() {
        // A space between digits splits thousands, it does not end the number.
        let digits = |sign: Option<&char>| sign.is_some_and(char::is_ascii_digit);
        let big = (!first || all.len() < 2 && all.first().is_none_or(|piece| piece.0)) && (is_number(sign) || sign == '\u{a0}' && all.last().is_some_and(|piece| piece.0) && digits(signs.peek()));
        match all.last_mut().filter(|piece| piece.0 == big) {
            Some(piece) => piece.1.push(sign),
            None => all.push((big, sign.to_string())),
        }
    }
    for piece in &mut all {
        piece.1 = piece.1.trim_matches([' ', '\u{a0}']).to_owned();
    }
    all.retain(|piece| !piece.1.is_empty());
    all
}

impl Figure {
    /// `says` begins with its number: `7,1 TB z 10`.
    pub fn new(name: impl Into<Str>, says: &str) -> Figure {
        Figure { name: name.into(), pieces: pieces(says, true), glyph: None, says: "".into(), tone: Tone::Plain, way: None, line: Vec::new(), alarm: false }
    }

    /// The number of a field, in its own unit.
    pub fn of(locale: &Locale, field: &Field, value: &Value) -> Figure {
        let says = match (value.number(), &field.kind) {
            (Some(number), FieldKind::Number { unit, .. }) if number.abs() >= 1e6 => format!("{} {}", locale.about(number), if unit.contains('|') { "" } else { unit }),
            _ if value.is_missing() => locale.t("missing").to_owned(),
            _ => locale.show(field, value).to_string(),
        };
        Figure { pieces: pieces(&says, field.kind != FieldKind::Length), ..Figure::new(field.label.clone(), "") }
    }

    pub fn icon(mut self, glyph: &'static str) -> Figure {
        self.glyph = Some(glyph);
        self
    }

    pub fn says(mut self, says: impl Into<Str>) -> Figure {
        self.says = says.into();
        self
    }

    /// How it changed. The tone says if that is good; the arrow only where it went.
    pub fn went(mut self, way: Way, tone: Tone, says: impl Into<Str>) -> Figure {
        self.way = Some(way);
        self.tone = tone;
        self.says(says)
    }

    /// What it was like before, the oldest first.
    pub fn line(mut self, values: Vec<Option<f64>>) -> Figure {
        self.line = values;
        self
    }

    /// Somebody should look at it now.
    pub fn alarm(mut self, alarm: bool) -> Figure {
        self.alarm = alarm;
        self
    }

    fn inside<M: 'static>(self, node: Node<M>) -> Node<M> {
        let tone = if self.alarm { Tone::Bad } else if self.tone == Tone::Plain { Tone::Data(1) } else { self.tone };
        let line = (!self.line.is_empty()).then(|| spark(&self.line, tone, self.name.clone()));
        node.child(
            boxed("tv-figure__head").maybe(self.glyph.map(icon)).child(text("tv-figure__name", self.name)).maybe(self.alarm.then(|| boxed("tv-dot").attr("data-tone", "bad"))),
        )
        .child(
            boxed("tv-figure__row")
                .child(boxed("tv-figure__value").all(self.pieces.into_iter().zip(0u64..).map(|((big, says), at)| if big { boxed("tv-figure__big").key(at).child(rolling(&says)) } else { text("tv-figure__unit", says).key(at) })))
                .maybe(line),
        )
        .maybe((!self.says.is_empty()).then(|| {
            boxed("tv-figure__says").attr("data-tone", self.tone.name()).maybe(self.way.map(|way| icon(if way == Way::Up { "arrow-up" } else { "arrow-down" }))).child(text("", self.says))
        }))
    }

    pub fn node<M: 'static>(self) -> Node<M> {
        self.inside(boxed("tv-figure"))
    }

    /// The tile opens what is behind its number.
    pub fn sends<M: Clone + 'static>(self, message: M) -> Node<M> {
        self.inside(Node::new(Kind::Button, "tv-figure").sends(On::Press, message))
    }
}

/// The numbers of a screen next to each other, two in a line on a phone.
pub fn figures<M: 'static>(all: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-figures").all(all)
}

/// One thing that happened.
#[derive(Clone, Debug)]
pub struct Past {
    pub id: Str,
    pub tone: Tone,
    pub title: Str,
    pub says: Str,
    pub at: i64,
    pub who: Str,
}

impl Past {
    pub fn new(id: impl Into<Str>, tone: Tone, title: impl Into<Str>, at: i64, who: impl Into<Str>) -> Past {
        Past { id: id.into(), tone, title: title.into(), says: "".into(), at, who: who.into() }
    }

    pub fn says(mut self, says: impl Into<Str>) -> Past {
        self.says = says.into();
        self
    }
}

/// What happened to a thing, the newest first.
pub fn history<M: 'static>(locale: &Locale, all: &[Past]) -> Node<M> {
    boxed("tv-history").attr("role", "list").all(all.iter().map(|past| {
        let when = locale.when(past.at, true);
        boxed("tv-past").key(past.id.clone()).attr("role", "listitem").leaves(260).child(
            boxed("tv-past__in").child(boxed("tv-past__line").attr("data-tone", past.tone.name()).child(boxed("tv-dot"))).child(
                boxed("tv-past__words")
                    .child(text("tv-past__title", past.title.clone()))
                    .child(text("tv-past__when", if past.who.is_empty() { when } else { format!("{when} \u{b7} {}", past.who) }).attr("title", locale.time(past.at, true)))
                    .maybe((!past.says.is_empty()).then(|| text("tv-past__says", past.says.clone()))),
            ),
        )
    }))
}

/// Something that is wrong now, until somebody looks at it.
#[derive(Clone, Debug)]
pub struct Alarm {
    pub id: Str,
    pub tone: Tone,
    pub title: Str,
    /// Where it is: a server, a table.
    pub place: Str,
    pub at: i64,
    /// Times it came; more than once is said.
    pub many: usize,
}

impl Alarm {
    pub fn new(id: impl Into<Str>, tone: Tone, title: impl Into<Str>, place: impl Into<Str>, at: i64) -> Alarm {
        Alarm { id: id.into(), tone, title: title.into(), place: place.into(), at, many: 1 }
    }

    pub fn many(mut self, many: usize) -> Alarm {
        self.many = many;
        self
    }
}

/// The alarms, each with the button to what is wrong and one that puts it away.
pub fn alarms<M: Clone + 'static>(locale: &Locale, all: &[Alarm], open: impl Fn(Str) -> M, seen: impl Fn(Str) -> M) -> Node<M> {
    let node = boxed("tv-alarms").attr("role", "list");
    if all.is_empty() {
        return node.child(boxed("tv-alarms__none").key("none").attr("role", "status").child(icon("check-circle")).child(text("", locale.t("alarms.none"))));
    }
    node.all(all.iter().map(|alarm| {
        let mut says = format!("{} \u{b7} {}", alarm.place, locale.when(alarm.at, true));
        if alarm.many > 1 {
            says = format!("{says} \u{b7} {}", locale.count("alarms.times", alarm.many));
        }
        let does = boxed("tv-alarm__does")
            .child(Button::new(locale.t("alarms.open")).small().sends(open(alarm.id.clone())))
            .child(Button::new(locale.t("alarms.seen")).icon("check").bare().small().weight(Weight::Quiet).sends(seen(alarm.id.clone())));
        boxed("tv-alarm").key(alarm.id.clone()).attr("role", "listitem").leaves(260).child(boxed("tv-alarm__in").child(parts::note(alarm.tone, alarm.title.clone(), says.into(), Some(does))))
    }))
}
