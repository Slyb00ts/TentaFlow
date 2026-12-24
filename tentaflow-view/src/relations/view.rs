// =============================================================================
// File: tentaflow-view/src/relations/view.rs
// Purpose: The map of relations on the screen: points of one size however near
//          they are, names that do not lie on each other, and the card of what
//          is chosen.
// =============================================================================

use std::fmt::Write;
use std::rc::Rc;

use super::layout::Body;
use super::{Line, Relations, RelationsMsg, Shape, NARROW};
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::plane::{Area, PlaneMsg};

/// Names are cut at this width.
const NAME: f64 = 132.0;
/// A letter of a name is about this wide, and a name this high.
const LETTER: f64 = 6.4;
const HIGH: f64 = 16.0;

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Dim,
    Near,
    Chosen,
}

impl Look {
    fn class(self) -> &'static str {
        match self {
            Look::Plain => "",
            Look::Dim => " is-dim",
            Look::Near => " is-near",
            Look::Chosen => " is-chosen",
        }
    }
}

pub fn key(id: &str) -> Key {
    Key::from(format!("thing-{id}"))
}

/// Where a tie is in the middle of its way.
pub fn middle(a: &Body, b: &Body, bend: f64) -> (f64, f64) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let far = dx.hypot(dy).max(1.0);
    ((a.x + b.x) / 2.0 - dy / far * bend / 2.0, (a.y + b.y) / 2.0 + dx / far * bend / 2.0)
}

impl Relations {
    /// Points grow a little when the map does, in a few steps: between them nothing
    /// of a point changes but its place.
    fn own_size(&self) -> f64 {
        match self.plane.zoom() {
            zoom if zoom < 0.3 => 0.42,
            zoom if zoom < 0.5 => 0.62,
            zoom if zoom < 0.72 => 0.84,
            zoom if zoom < 1.5 => 1.0,
            _ => 1.25,
        }
    }

    fn look(&self, nth: usize, hits: Option<&[usize]>) -> Look {
        if self.chosen == Some(nth) {
            return Look::Chosen;
        }
        let within = self.chosen.is_some() && self.far[nth].is_some_and(|far| self.reach == 0 || far <= self.reach);
        if within || hits.is_some_and(|hits| hits.binary_search(&nth).is_ok()) {
            Look::Near
        } else if self.chosen.is_some() || hits.is_some() {
            Look::Dim
        } else {
            Look::Plain
        }
    }

    fn line_look(&self, own: &Line) -> Look {
        let Some(chosen) = self.chosen else { return if self.find.trim().is_empty() { Look::Plain } else { Look::Dim } };
        let within = |nth: usize| self.far[nth].is_some_and(|far| self.reach == 0 || far <= self.reach);
        if own.from == chosen || own.to == chosen || (self.reach != 1 && within(own.from) && within(own.to)) {
            Look::Near
        } else {
            Look::Dim
        }
    }

    /// Names there is a place for: first of what is chosen, then of what has most ties.
    /// Their places are taken then.
    fn names(&self, drawn: &[usize], looks: &[Look], taken: &mut Vec<Area>) -> Vec<bool> {
        let zoom = self.plane.zoom();
        let own = self.own_size();
        let spot = |nth: usize| {
            let body = &self.bodies[nth];
            let (x, y) = self.plane.over(body.x, body.y);
            (x, y, body.r * own)
        };
        let mut row: Vec<usize> = (0..drawn.len()).collect();
        row.sort_by_key(|at| {
            let first = if self.over == Some(drawn[*at]) || looks[*at] == Look::Chosen { 0 } else if looks[*at] == Look::Near { 1 } else { 2 };
            (first, std::cmp::Reverse(self.near[drawn[*at]].len()), drawn[*at])
        });
        let points: Vec<Area> = drawn
            .iter()
            .map(|nth| {
                let (x, y, r) = spot(*nth);
                Area::new(x - r, y - r, r * 2.0, r * 2.0)
            })
            .collect();
        let mut shows = vec![false; drawn.len()];
        for at in row {
            let nth = drawn[at];
            let always = self.over == Some(nth) || looks[at] == Look::Chosen;
            // What steps back does not take a place from what is looked at.
            if !always && (looks[at] == Look::Dim || (zoom < 0.42 && looks[at] != Look::Near)) {
                continue;
            }
            let (x, y, r) = spot(nth);
            let wide = (self.things[nth].name.chars().count() as f64 * LETTER).min(NAME) + 6.0;
            let place = Area::new(x - wide / 2.0, y + r + 3.0, wide, HIGH);
            let free = !taken.iter().any(|own| own.meets(&place)) && !points.iter().enumerate().any(|(other, own)| other != at && looks[other] != Look::Dim && own.meets(&place));
            if free || always {
                shows[at] = true;
                taken.push(place);
            }
        }
        taken.extend(points.into_iter().zip(looks).filter(|own| *own.1 != Look::Dim).map(|own| own.0));
        shows
    }

    fn line(&self, own: &Line) -> String {
        let (a, b) = (&self.bodies[own.from], &self.bodies[own.to]);
        if own.bend == 0.0 {
            return format!("M{:.1} {:.1}L{:.1} {:.1}", a.x, a.y, b.x, b.y);
        }
        // The curve goes half as far as the point that pulls it.
        let (x, y) = middle(a, b, own.bend * 2.0);
        format!("M{:.1} {:.1}Q{x:.1} {y:.1} {:.1} {:.1}", a.x, a.y, b.x, b.y)
    }

    /// The tip of a tie that leads one way, in the middle of it.
    fn tip(&self, own: &Line) -> String {
        let (a, b) = (&self.bodies[own.from], &self.bodies[own.to]);
        let (x, y) = middle(a, b, own.bend);
        let far = (b.x - a.x).hypot(b.y - a.y).max(1.0);
        let size = 4.5 / self.plane.zoom();
        let (dx, dy) = ((b.x - a.x) / far * size, (b.y - a.y) / far * size);
        format!("M{:.2} {:.2}L{:.2} {:.2}L{:.2} {:.2}Z", x + dx, y + dy, x - dx - dy, y - dy + dx, x - dx + dy, y - dy - dx)
    }

    fn lines(&self, seen: &Area) -> Vec<Node<RelationsMsg>> {
        let live = self.carried.is_some();
        let over = |own: &Line, nth: usize| self.over_tie == Some(nth) || self.over.is_some_and(|over| own.from == over || own.to == over);
        let mut all: Vec<(u8, Node<RelationsMsg>)> = Vec::new();
        for (nth, own) in self.lines.iter().enumerate() {
            let (a, b) = (&self.bodies[own.from], &self.bodies[own.to]);
            let place = Area { x0: a.x.min(b.x) - 1.0, y0: a.y.min(b.y) - 1.0, x1: a.x.max(b.x) + 1.0, y1: a.y.max(b.y) + 1.0 };
            if self.is_off(own.from) || self.is_off(own.to) || !place.meets(seen) {
                continue;
            }
            let tie = &self.ties[own.tie];
            let look = self.line_look(own);
            let over = over(own, nth);
            let state = format!("{}{}", look.class(), if over { " is-over" } else { "" });
            let order = if over { 2 } else { u8::from(look == Look::Near) };
            let path = |class: String, path: String| Node::new(Kind::Path, class).place(Place::Shape { path, seen: !live });
            let ends = (self.things[own.from].id.clone(), self.things[own.to].id.clone());
            let name = format!("{}\u{1}{}\u{1}{}", ends.0, ends.1, tie.says);
            all.push((order, path(format!("tv-ties__line{}{state}", if tie.guessed { " is-guessed" } else { "" }), self.line(own)).key(format!("l{name}{}", own.bend)).place(Place::Var("--w", format!("{:.2}", 1.0 + tie.weight.clamp(0.0, 1.0) * 1.8))).leaves(180)));
            // Something is seen to go along the ties of what is chosen.
            if look == Look::Near && !tie.guessed && self.chosen.is_some_and(|chosen| own.from == chosen || own.to == chosen) {
                all.push((order, path("tv-ties__flow".into(), self.line(own)).key(format!("f{name}{}", own.bend)).leaves(180)));
            }
            if tie.leads {
                all.push((order, path(format!("tv-ties__tip{state}"), self.tip(own)).key(format!("t{name}{}", own.bend)).leaves(180)));
            }
        }
        all.sort_by_key(|own| own.0);
        all.into_iter().map(|own| own.1).collect()
    }

    /// What ties the chosen one, written on the ties that are long enough.
    fn words(&self, taken: &mut Vec<Area>) -> Vec<Node<RelationsMsg>> {
        let zoom = self.plane.zoom();
        let mut all = Vec::new();
        for (nth, own) in self.lines.iter().enumerate() {
            let over = self.over_tie == Some(nth);
            let ours = self.chosen.is_some_and(|chosen| own.from == chosen || own.to == chosen);
            let says = &self.ties[own.tie].says;
            if says.is_empty() || !(over || ours) || self.is_off(own.from) || self.is_off(own.to) {
                continue;
            }
            let (a, b) = (&self.bodies[own.from], &self.bodies[own.to]);
            let wide = says.chars().count() as f64 * 5.6 + 14.0;
            let long = ((b.x - a.x).hypot(b.y - a.y) - a.r - b.r) * zoom;
            let (x, y) = middle(a, b, own.bend);
            let (at, up) = self.plane.over(x, y);
            let place = Area::new(at - wide / 2.0, up - 9.0, wide, 18.0);
            if !over && (long < wide.min(64.0) || taken.iter().any(|other| other.meets(&place))) {
                continue;
            }
            taken.push(place);
            all.push(
                text(if over { "tv-ties__says is-over" } else { "tv-ties__says" }, says.clone())
                    .key(format!("w{nth}"))
                    .place(Place::X(x))
                    .place(Place::Y(y))
                    .place(Place::Scale(1.0 / zoom))
                    .leaves(120),
            );
        }
        all
    }

    fn thing(&self, nth: usize, look: Look, named: bool, first: bool) -> Node<RelationsMsg> {
        let own = &self.things[nth];
        let body = &self.bodies[nth];
        let sort = self.sort_of(nth).map(|at| &self.sorts[at]);
        let ties = self.locale.count("rel.ties", self.near[nth].len());
        let label = match sort {
            Some(sort) => format!("{}, {}, {ties}", own.name, sort.one),
            None => format!("{}, {ties}", own.name),
        };
        let id = own.id.clone();
        let (choose, over, carry) = (id.clone(), id.clone(), id.clone());
        let chosen = self.chosen == Some(nth);
        let class = format!("tv-ties__thing{}{}", look.class(), if self.over == Some(nth) { " is-over" } else { "" });
        let size = body.r * self.own_size();
        Node::new(Kind::Button, class)
            .key(key(&id))
            .attr("aria-label", label)
            .attr("aria-pressed", if chosen { "true" } else { "false" })
            .attr("tabindex", if first { "0" } else { "-1" })
            .attr("data-tone", self.tone(nth).name())
            .place(Place::X(body.x))
            .place(Place::Y(body.y))
            .place(Place::Scale(1.0 / self.plane.zoom()))
            .place(Place::Var("--r", format!("{size:.1}px")))
            .place(Place::Var("--nth", nth.min(60).to_string()))
            .leaves(180)
            .on(On::Press, move |_| Some(if chosen { RelationsMsg::Leave } else { RelationsMsg::Choose(choose.clone()) }))
            .on(On::Hover, move |event| Some(RelationsMsg::Over((event.phase == crate::Phase::Start).then(|| over.clone()))))
            // A finger moves the map; a thing only when it was chosen before.
            .on(On::Drag, move |event| {
                Some(if event.touch && !chosen { RelationsMsg::Plane(PlaneMsg::Drag { phase: event.phase, dx: event.dx, dy: event.dy }) } else { RelationsMsg::Carry { id: carry.clone(), event: Rc::new(event.clone()) } })
            })
            .child(boxed("tv-ties__point").maybe(sort.filter(|_| size >= 10.0).map(|sort| icon(sort.icon))))
            .maybe(named.then(|| text("tv-ties__name", own.name.clone()).key("name").leaves(140)))
    }

    fn outline(&self) -> String {
        let size = 14.0;
        self.bodies.iter().enumerate().filter(|own| !self.is_off(own.0)).fold(String::new(), |mut all, (_, own)| {
            let _ = write!(all, "M{:.0} {:.0}h{size}v{size}h-{size}z", own.x - size / 2.0, own.y - size / 2.0);
            all
        })
    }

    fn head(&self, hits: Option<&[usize]>) -> Node<RelationsMsg> {
        let clear = (!self.find.is_empty()).then(|| RelationsMsg::Find(String::new()));
        let find = parts::Field::new(self.t("rel.find"), self.find.clone()).hint(self.t("rel.find")).icon("search").node(Some("find"), |says| RelationsMsg::Find(says.to_owned()), clear).on(On::Key, |event| match event.text.as_str() {
            "Enter" => Some(RelationsMsg::Next { back: event.shift }),
            "Escape" => Some(RelationsMsg::Find(String::new())),
            // Letters belong to the field, not to the map.
            _ => None,
        });
        let count = hits.map(|hits| {
            let at = self.chosen.and_then(|own| hits.iter().position(|hit| *hit == own));
            match at {
                Some(at) => self.locale.with("code.find.of", &[&(at + 1).to_string(), &hits.len().to_string()]),
                None if hits.is_empty() => self.t("code.find.none").into(),
                None => self.locale.count("rel.found", hits.len()),
            }
        });
        let sorts = self.sorts.iter().enumerate().map(|(nth, sort)| {
            let many = (0..self.things.len()).filter(|own| self.sort_of(*own) == Some(nth)).count();
            let off = self.off[nth];
            Node::new(Kind::Button, if off { "tv-legend__one is-off" } else { "tv-legend__one" })
                .key(sort.id.clone())
                .attr("aria-pressed", if off { "false" } else { "true" })
                .attr("data-tone", if nth < 5 { crate::Tone::Data(nth as u8 + 1).name() } else { "plain" })
                .child(boxed("tv-square"))
                .child(text("", sort.name.clone()))
                .child(text("tv-map__many", self.locale.number(many as f64, 0)))
                .sends(On::Press, RelationsMsg::Turn(nth))
        });
        boxed("tv-map__head")
            .child(boxed("tv-map__find").child(find).maybe(count.map(|says| text("tv-map__count", says).key("count").attr("role", "status").leaves(120))))
            .child(boxed("tv-legend").attr("role", "group").attr("aria-label", self.t("rel.sorts")).all(sorts))
            .child(Button::new(self.t("code.more")).icon("more").bare().weight(Weight::Quiet).on(self.more).sends(RelationsMsg::More).key("more").attr("aria-haspopup", "menu"))
    }

    fn menu(&self) -> Option<Node<RelationsMsg>> {
        let way = |glyph: &'static str, key: &'static str, shape: Shape| {
            let on = self.shape == shape;
            parts::item(Some(glyph), self.t(key), if on { "is-on" } else { "" }).attr("role", "menuitemradio").attr("aria-checked", if on { "true" } else { "false" }).maybe(on.then(|| icon("check"))).sends(On::Press, RelationsMsg::Shape(shape))
        };
        self.more.then(|| {
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("over")
                .attr("anchor", "more")
                .attr("side", "end")
                .attr("role", "menu")
                .leaves(120)
                .sends(On::Dismiss, RelationsMsg::Shut)
                .all((self.shape != Shape::Fixed).then(|| [way("share", "rel.free", Shape::Free), way("target", "rel.rings", Shape::Rings), way("sitemap", "rel.layers", Shape::Layers)]).into_iter().flatten())
                .child(parts::item(Some("refresh"), self.t("rel.anew"), "").sends(On::Press, RelationsMsg::Anew))
        })
    }

    /// Everything about the chosen one, with those it is tied with as a list.
    fn card(&self) -> Option<Node<RelationsMsg>> {
        let nth = self.chosen?;
        let own = &self.things[nth];
        let sort = self.sort_of(nth).map(|at| &self.sorts[at]);
        let mut ties: Vec<(usize, Str, bool)> = self.lines.iter().filter(|line| line.from == nth || line.to == nth).map(|line| (line.from + line.to - nth, self.ties[line.tie].says.clone(), self.ties[line.tie].guessed)).collect();
        ties.sort_by_key(|own| (own.2, std::cmp::Reverse(self.near[own.0].len()), own.0));
        let reach = |says: &'static str, reach: usize| (None, self.t(says).into(), self.reach == reach, RelationsMsg::Near(reach));
        let rows = ties.iter().enumerate().map(|(at, (other, says, guessed))| {
            let thing = &self.things[*other];
            let says: Str = if says.is_empty() && *guessed { self.t("rel.guessed").into() } else { says.clone() };
            Node::new(Kind::Button, if self.is_off(*other) { "tv-item is-off" } else { "tv-item" })
                .key(format!("{}-{at}", thing.id))
                .attr("data-tone", self.tone(*other).name())
                .child(boxed("tv-dot"))
                .child(text("tv-item__label", thing.name.clone()))
                .maybe((!says.is_empty()).then(|| text("tv-item__says", says)))
                .sends(On::Press, RelationsMsg::Choose(thing.id.clone()))
        });
        Some(
            boxed("tv-map__card")
                .key("card")
                .attr("role", "complementary")
                .attr("aria-label", own.name.clone())
                .leaves(200)
                .child(
                    boxed("tv-map__top")
                        .child(parts::tile(sort.map_or("link", |sort| sort.icon), self.tone(nth), ""))
                        .child(boxed("tv-map__who").child(text("tv-map__title", own.name.clone()).attr("title", own.name.clone())).maybe(sort.map(|sort| text("tv-map__sort", sort.one.clone()))))
                        .child(Button::new(self.t("toast.close")).icon("close").bare().small().weight(Weight::Quiet).sends(RelationsMsg::Leave)),
                )
                .child(
                    boxed("tv-map__inside")
                        // Another thing begins at the top, and is seen to be another.
                        .key(own.id.clone())
                        .maybe((!own.about.is_empty()).then(|| text("tv-map__about", own.about.clone())))
                        .child(text("tv-map__sum", self.locale.count("rel.ties", self.near[nth].len())))
                        .child(boxed("tv-map__list").all(rows)),
                )
                .child(
                    boxed("tv-map__foot")
                        .child(parts::switcher(self.t("rel.near").into(), [reach("rel.near.one", 1), reach("rel.near.two", 2), reach("rel.near.all", 0)]))
                        .child(Button::new(self.t("rel.open")).small().weight(Weight::Main).sends(RelationsMsg::Open)),
                ),
        )
    }

    pub(super) fn draw(&self) -> Node<RelationsMsg> {
        let found = (!self.find.trim().is_empty()).then(|| self.hits());
        let hits = found.as_deref();
        let seen = self.plane.seen();
        let drawn: Vec<usize> = (0..self.things.len())
            .filter(|own| {
                let body = &self.bodies[*own];
                self.shown && !self.is_off(*own) && (self.chosen == Some(*own) || Area::new(body.x - body.r, body.y - body.r, body.r * 2.0, body.r * 2.0).meets(&seen))
            })
            .collect();
        let looks: Vec<Look> = drawn.iter().map(|own| self.look(*own, hits)).collect();
        let mut taken = Vec::new();
        let names = self.names(&drawn, &looks, &mut taken);
        // The keyboard comes in at one of them and goes on with arrows.
        let first = self.chosen.or_else(|| self.beside(0.0, 0.0));
        let mut inside = Vec::with_capacity(drawn.len() + 32);
        if self.shown {
            let rings = self.rings.iter().filter(|_| self.shape == Shape::Rings).zip(0u64..).map(|(wide, nth)| {
                let path = format!("M-{wide:.0} 0a{wide:.0} {wide:.0} 0 1 0 {0:.0} 0a{wide:.0} {wide:.0} 0 1 0 -{0:.0} 0z", wide * 2.0);
                Node::new(Kind::Path, "tv-ties__ring").key(format!("ring-{nth}")).place(Place::Shape { path: path.into(), seen: false }).leaves(140)
            });
            inside.push(Node::new(Kind::Drawing, "tv-plane__lines").key("lines").place(Place::Var("--zoom", format!("{:.3}", self.plane.zoom()))).attr("aria-hidden", "true").all(rings).all(self.lines(&seen)));
            inside.extend(self.words(&mut taken));
        }
        inside.extend(drawn.iter().zip(looks).zip(names).map(|((own, look), named)| self.thing(*own, look, named, first == Some(*own))));
        let (wide, _) = self.plane.size();
        let class = format!("tv-ties__plane{}{}{}", if self.carried.is_some() { " is-live" } else { "" }, if self.fresh { " is-fresh" } else { "" }, if self.over_tie.is_some() { " is-on-tie" } else { "" });
        let frame = self
            .plane
            .frame(&self.locale, &class, RelationsMsg::Plane, inside, || self.outline())
            .attr("role", "group")
            .attr("aria-label", self.label.clone())
            .on(On::Move, |event| Some(if event.phase == crate::Phase::Cancel { RelationsMsg::Away } else { RelationsMsg::Moved { x: event.in_x, y: event.in_y } }))
            .on(On::Press, |event| event.own.then_some(RelationsMsg::Pressed { x: event.in_x, y: event.in_y }))
            .on(On::Key, |event| {
                Some(match event.text.as_str() {
                    "ArrowLeft" => RelationsMsg::Step { x: -1.0, y: 0.0 },
                    "ArrowRight" => RelationsMsg::Step { x: 1.0, y: 0.0 },
                    "ArrowUp" => RelationsMsg::Step { x: 0.0, y: -1.0 },
                    "ArrowDown" => RelationsMsg::Step { x: 0.0, y: 1.0 },
                    "+" | "=" => RelationsMsg::Plane(PlaneMsg::Nearer(true)),
                    "-" => RelationsMsg::Plane(PlaneMsg::Nearer(false)),
                    "0" => RelationsMsg::Plane(PlaneMsg::Fit),
                    "Escape" => RelationsMsg::Leave,
                    _ => return None,
                })
            });
        let empty = self.things.is_empty();
        let lays = !self.shown && !empty;
        boxed(if wide > 0.0 && wide < NARROW { "tv-map is-narrow" } else { "tv-map" })
            .key("ties")
            .child(self.head(hits))
            .child(
                boxed("tv-map__body")
                    .child(frame)
                    .maybe(lays.then(|| boxed("tv-map__waits").key("waits").attr("role", "status").leaves(160).child(parts::spinner()).child(text("", self.locale.count("rel.lays", self.things.len())))))
                    .maybe(empty.then(|| boxed("tv-map__empty").key("empty").leaves(160).child(parts::nothing("share", self.t("rel.nothing").into(), Str::default(), None))))
                    .maybe((self.cut > 0).then(|| text("tv-map__cut", self.locale.with("rel.cut", &[&self.locale.number(self.things.len() as f64, 0), &self.locale.number((self.things.len() + self.cut) as f64, 0)]))))
                    .maybe(self.card()),
            )
            .maybe(self.menu())
    }
}
