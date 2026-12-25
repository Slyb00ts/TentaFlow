// =============================================================================
// File: tentaflow-view/src/org/view.rs
// Purpose: The chart on the screen: cards on their lines, or the same as a list,
//          and the card of the chosen one with what can be done.
// =============================================================================

use std::fmt::Write;
use std::rc::Rc;

use super::{vacant, Act, Org, OrgMsg, Post, Team, HIGH, WIDE};
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::plane::PlaneMsg;
use crate::windows::menu;

/// How much of the button that folds a branch lies on its card.
const TURN: f64 = 5.0;

pub fn key(id: &str) -> Key {
    Key::from(format!("post-{id}"))
}

impl Org {
    fn face(&self, own: usize) -> Node<OrgMsg> {
        let post = &self.posts[own];
        let face = if post.people.is_some() {
            boxed("tv-face").attr("aria-hidden", "true").child(icon("users"))
        } else if post.name.is_empty() {
            boxed("tv-face is-nobody").attr("aria-hidden", "true").child(icon("person"))
        } else {
            parts::face(&post.name)
        };
        // Everybody of one unit has one colour.
        parts::sized(face.attr("data-tone", self.tone(own).name()), 30)
    }

    fn said(&self, own: usize) -> String {
        let post = &self.posts[own];
        let mut says = format!("{}, {}", self.name(own), post.role);
        if let Some(team) = &post.team {
            let _ = write!(says, ", {}", self.lead(team));
        }
        for part in [&post.unit].into_iter().chain(post.marks.iter().map(|own| &own.1)).filter(|part| !part.is_empty()) {
            let _ = write!(says, ", {part}");
        }
        says
    }

    fn sum(&self, own: usize) -> String {
        self.locale.with("org.below", &[&self.under[own].len().to_string(), &self.below[own].to_string()])
    }

    fn marks(&self, own: usize) -> Option<Node<OrgMsg>> {
        let marks = &self.posts[own].marks;
        (!marks.is_empty()).then(|| boxed("tv-org__marks").all(marks.iter().take(2).map(|(tone, says)| text("tv-org__mark", says.clone()).attr("data-tone", tone.name()).attr("title", says.clone()))))
    }

    fn state(&self, own: usize, hits: &[usize], path: &[usize]) -> String {
        let mut class = String::new();
        let mut is = |when: bool, name: &str| {
            if when {
                class.push_str(name);
            }
        };
        is(self.chosen == Some(own), " is-chosen");
        is(path.contains(&own), " is-path");
        is(self.posts[own].name.is_empty() && self.posts[own].people.is_none(), " is-vacant");
        is(self.posts[own].changed, " is-changed");
        is(self.posts[own].helps, " is-help");
        is(hits.contains(&own), " is-found");
        is(!self.find.trim().is_empty() && !hits.contains(&own), " is-dim");
        is(self.hand.as_ref().is_some_and(|hand| hand.own == own) || self.moves == Some(own), " is-moved");
        if let Some((_, may)) = self.target.as_ref().filter(|target| target.0 == own) {
            is(may.is_ok(), " is-good");
            is(may.is_err(), " is-bad");
        }
        if let Some(moved) = self.moves.filter(|moved| *moved != own) {
            let may = self.may(moved, own).is_ok();
            is(may, " is-open");
            is(!may, " is-closed");
        }
        class
    }

    /// What every card can do, on the drawing and in the list.
    fn acts(&self, node: Node<OrgMsg>, own: usize) -> Node<OrgMsg> {
        let id = self.posts[own].id.clone();
        let (choose, over, drag) = (id.clone(), id.clone(), id.clone());
        let node = node
            .key(key(&id))
            .attr("role", "treeitem")
            .attr("aria-label", self.said(own))
            .attr("aria-level", (self.way_up(own).len() + 1).to_string())
            .attr("aria-selected", if self.chosen == Some(own) { "true" } else { "false" })
            .attr("tabindex", if self.chosen.map_or(self.over[own].is_none(), |chosen| chosen == own) { "0" } else { "-1" })
            .on(On::Press, move |_| Some(OrgMsg::Choose(choose.clone())))
            .sends(On::Double, OrgMsg::Open);
        let node = if self.under[own].is_empty() { node } else { node.attr("aria-expanded", if self.is_shut(own) { "false" } else { "true" }) };
        if !self.changes {
            return node;
        }
        node.attr("lifts", "").on(On::Drag, move |event| Some(OrgMsg::Drag { id: drag.clone(), event: Rc::new(event.clone()) })).on(On::Over, move |event| Some(OrgMsg::Over((event.phase != Phase::Cancel).then(|| over.clone()))))
    }

    fn inner(&self, own: usize) -> [Node<OrgMsg>; 2] {
        let post = &self.posts[own];
        let role: Str = match post.people {
            Some(many) => format!("{} · {}", post.role, self.locale.count("org.people", many)).into(),
            None => post.role.clone(),
        };
        [self.face(own), boxed("tv-org__who").child(text("tv-org__name", self.name(own))).child(text("tv-org__role", role))]
    }

    fn lead(&self, team: &Team) -> Str {
        if team.lead.0.is_empty() { self.t("org.nobody").into() } else { team.lead.0.clone() }
    }

    /// Who leads a unit and who else is in it.
    fn members(&self, team: &Team) -> [Option<Node<OrgMsg>>; 2] {
        /// Faces side by side; the rest is a number.
        const FACES: usize = 6;
        let nobody = || parts::sized(boxed("tv-face is-nobody").attr("aria-hidden", "true").child(icon("person")), 20);
        let lead = if team.lead.0.is_empty() { nobody() } else { parts::face(&team.lead.0) };
        let shown = team.faces.len().min(FACES);
        let rest = team.faces.len() - shown;
        let faces = team.has_faces().then(|| {
            boxed("tv-org__faces")
                .all(team.faces.iter().take(shown).map(|name| parts::sized(parts::face(name), 20).attr("title", name.clone())))
                .all((0..team.empty().min(FACES - shown.min(FACES - 1))).map(|_| nobody()))
                .maybe((rest > 0).then(|| text("tv-org__rest", format!("+{rest}"))))
        });
        let who = boxed("tv-org__who").child(text(if team.lead.0.is_empty() { "tv-org__boss is-nobody" } else { "tv-org__boss" }, self.lead(team))).child(text("tv-org__role", team.lead.1.clone()));
        [Some(boxed("tv-org__lead").child(parts::sized(lead, 26)).child(who)), faces]
    }

    /// A unit: what it is, its name and its people.
    fn unit(&self, own: usize, post: &Post, team: &Team) -> Node<OrgMsg> {
        let many = post.people.unwrap_or(0);
        boxed("tv-org__team")
            .child(
                boxed("tv-org__kind")
                    .attr("data-tone", self.tone(own).name())
                    .child(text("tv-org__sort", post.role.clone()))
                    .child(icon("users"))
                    .child(text("", self.locale.number(many as f64, 0)))
                    .maybe((team.vacant > 0).then(|| text("tv-org__gap", self.locale.count("org.vacant", team.vacant)))),
            )
            .child(text("tv-org__name", post.name.clone()))
            .all(self.members(team).into_iter().flatten())
    }

    fn inside(&self, own: usize) -> Vec<Node<OrgMsg>> {
        match self.team(own) {
            Some(team) => vec![self.unit(own, &self.posts[own], team)],
            None => self.inner(own).into(),
        }
    }

    fn card(&self, own: usize, hits: &[usize], path: &[usize]) -> Option<Node<OrgMsg>> {
        let (x, y) = self.laid.places[own]?;
        let from = self.over[own].and_then(|over| self.laid.places[over]).unwrap_or((x, y));
        let node = Node::new(Kind::Button, format!("tv-org__card{}", self.state(own, hits, path)))
            .place(Place::X(x - WIDE / 2.0))
            .place(Place::Y(y))
            .place(Place::W(WIDE))
            .place(Place::H(self.high_of(own)))
            // It comes out of whoever stands above it.
            .place(Place::Var("--fx", format!("{:.0}px", from.0 - x)))
            .place(Place::Var("--fy", format!("{:.0}px", from.1 - y)))
            .leaves(180)
            .all(self.inside(own))
            .maybe(self.marks(own));
        let node = self.acts(node, own);
        // Without changes a hand on a card moves the whole chart.
        Some(if self.changes { node } else { node.on(On::Drag, |event| Some(OrgMsg::Plane(PlaneMsg::Drag { phase: event.phase, dx: event.dx, dy: event.dy }))) })
    }

    /// What is looked for lies in a branch that is folded.
    fn holds(&self, own: usize, hits: &[usize]) -> bool {
        self.is_shut(own) && hits.iter().any(|hit| self.way_up(*hit).contains(&own))
    }

    fn turner(&self, own: usize, hits: &[usize]) -> Option<Node<OrgMsg>> {
        let (x, y) = self.laid.places[own].filter(|_| !self.under[own].is_empty())?;
        let shut = self.is_shut(own);
        let many = self.locale.number(self.below[own] as f64, 0);
        // A column hangs on a line at the left; the button sits on it.
        let line = self.under[own].iter().find_map(|one| self.laid.ways[*one]).map_or(x, |way| way[0].0);
        Some(
            Node::new(Kind::Button, format!("tv-org__turn{}{}", if shut { " is-shut" } else { "" }, if self.holds(own, hits) { " is-found" } else { "" }))
                .key(format!("turn-{}", self.posts[own].id))
                .attr("aria-label", format!("{}: {}", self.t(if shut { "org.unfold" } else { "org.fold" }), self.name(own)))
                .attr("tabindex", "-1")
                .place(Place::X(line))
                .place(Place::Y(y + self.high_of(own) - TURN))
                .leaves(120)
                .child(boxed("tv-org__sign").child(icon("chevron-down")).child(text("", many)))
                .sends(On::Press, OrgMsg::Turn(self.posts[own].id.clone())),
        )
    }

    fn chart(&self, hits: &[usize]) -> Node<OrgMsg> {
        let seen = self.plane.seen();
        let path: Vec<usize> = self.chosen.map(|own| self.way_up(own)).unwrap_or_default();
        let row = self.in_order(true);
        let mut lines: Vec<(bool, Node<OrgMsg>)> = Vec::new();
        let mut inside = Vec::new();
        let mut turners = Vec::new();
        for own in row {
            let near = self.area(own).is_some_and(|area| area.grown(40.0).meets(&seen));
            let above = self.over[own].and_then(|over| self.area(over));
            // A line goes on beyond the window, between two cards nobody sees.
            if let Some((area, over)) = self.area(own).zip(above) {
                if area.join(over).meets(&seen) {
                    let ours = path.contains(&own) || self.chosen == Some(own);
                    if let Some(path) = self.laid.way(own) {
                        lines.push((ours, Node::new(Kind::Path, if ours { "tv-org__line is-path" } else { "tv-org__line" }).key(self.posts[own].id.clone()).place(Place::Shape { path, seen: true }).leaves(140)));
                    }
                }
            }
            if near {
                inside.extend(self.card(own, hits, &path));
                turners.extend(self.turner(own, hits));
            }
        }
        lines.sort_by_key(|own| own.0);
        let mut all = vec![Node::new(Kind::Drawing, "tv-plane__lines").key("lines").attr("aria-hidden", "true").all(lines.into_iter().map(|own| own.1))];
        all.extend(inside);
        all.extend(turners);
        let zoom = self.plane.zoom();
        let class = format!("tv-org__plane{}{}", if zoom < 0.5 { " is-far" } else { "" }, if self.hand.is_some() { " is-carrying" } else { "" });
        let outline = || {
            (0..self.posts.len()).filter_map(|own| self.area(own)).fold(String::new(), |mut all, own| {
                let _ = write!(all, "M{:.0} {:.0}h{WIDE}v{HIGH}h-{WIDE}z", own.x0, own.y0);
                all
            })
        };
        self.plane
            .frame(&self.locale, &class, OrgMsg::Plane, all, outline)
            .attr("role", "tree")
            .attr("aria-label", self.label.clone())
            .on(On::Press, |event| event.own.then_some(OrgMsg::Leave))
            .on(On::Over, |event| (event.phase == Phase::Cancel).then_some(OrgMsg::Over(None)))
            .on(On::Key, |event| {
                Some(match event.text.as_str() {
                    "ArrowLeft" => OrgMsg::Step { x: -1, y: 0 },
                    "ArrowRight" => OrgMsg::Step { x: 1, y: 0 },
                    "ArrowUp" => OrgMsg::Step { x: 0, y: -1 },
                    "ArrowDown" => OrgMsg::Step { x: 0, y: 1 },
                    "+" | "=" => OrgMsg::Plane(PlaneMsg::Nearer(true)),
                    "-" => OrgMsg::Plane(PlaneMsg::Nearer(false)),
                    "0" => OrgMsg::Plane(PlaneMsg::Fit),
                    "Escape" => OrgMsg::Leave,
                    _ => return None,
                })
            })
    }

    fn rows(&self, hits: &[usize]) -> Node<OrgMsg> {
        let path: Vec<usize> = self.chosen.map(|own| self.way_up(own)).unwrap_or_default();
        // What is folded or put away by the search still shows whom it belongs to.
        let row = self.in_order(true).into_iter().map(|own| {
            let deep = self.way_up(own).len();
            let shut = self.is_shut(own);
            let turn = if self.under[own].is_empty() {
                boxed("tv-org__fold is-none")
            } else {
                Node::new(Kind::Button, format!("tv-org__fold{}{}", if shut { " is-shut" } else { "" }, if self.holds(own, hits) { " is-found" } else { "" }))
                    .attr("aria-label", format!("{}: {}", self.t(if shut { "org.unfold" } else { "org.fold" }), self.name(own)))
                    .attr("tabindex", "-1")
                    .child(icon("chevron-down"))
                    .sends(On::Press, OrgMsg::Turn(self.posts[own].id.clone()))
            };
            let many = (self.below[own] > 0).then(|| text("tv-org__below", self.locale.number(self.below[own] as f64, 0)).attr("title", self.sum(own)));
            let card = Node::new(Kind::Button, format!("tv-org__row{}", self.state(own, hits, &path))).all(self.inner(own)).maybe(self.marks(own)).maybe(many);
            boxed("tv-org__one")
                .key(self.posts[own].id.clone())
                .place(Place::Var("--deep", deep.min(9).to_string()))
                .leaves(180)
                .child(boxed("tv-org__in").child(turn).child(self.acts(card, own)))
                .maybe((self.chosen == Some(own) && self.moves.is_none() && !self.quiet).then(|| self.under_row(own)))
        });
        boxed("tv-org__list").key("rows").attr("role", "tree").attr("aria-label", self.label.clone()).on(On::Resize, |event| Some(OrgMsg::Plane(PlaneMsg::Sized(event.width, event.height)))).all(row).on(On::Key, |event| {
            Some(match event.text.as_str() {
                "ArrowLeft" => OrgMsg::Step { x: -1, y: 0 },
                "ArrowRight" => OrgMsg::Step { x: 1, y: 0 },
                "ArrowUp" => OrgMsg::Step { x: 0, y: -1 },
                "ArrowDown" => OrgMsg::Step { x: 0, y: 1 },
                "Escape" => OrgMsg::Leave,
                _ => return None,
            })
        })
    }

    fn does(&self) -> Vec<Node<OrgMsg>> {
        let can = self.doable();
        let first = can.first().map(|(act, message)| Button::new(act.label.clone()).icon(act.icon).small().sends(message.clone()));
        let more = (can.len() > 1).then(|| Button::new(self.t("code.more")).icon("more").bare().small().weight(Weight::Quiet).on(self.acts).sends(OrgMsg::Acts).key("acts").attr("aria-haspopup", "menu"));
        let open = Button::new(self.t("rel.open")).small().weight(Weight::Main).sends(OrgMsg::Open);
        first.into_iter().chain(more).chain([open]).collect()
    }

    /// What can be done with the chosen one besides opening it.
    fn doable(&self) -> Vec<(Act, OrgMsg)> {
        let own = self.can.as_ref().zip(self.chosen()).map(|(can, own)| can(own)).unwrap_or_default();
        let moves = self.changes.then(|| (Act::new("", self.t("org.move"), "move"), OrgMsg::Moves));
        own.into_iter().map(|act| (act.clone(), OrgMsg::Act(act.id))).chain(moves).collect()
    }

    /// In the list what can be done unfolds under the chosen one.
    fn under_row(&self, own: usize) -> Node<OrgMsg> {
        let unit = &self.posts[own].unit;
        boxed("tv-org__more").key("more-of").leaves(180).child(boxed("tv-org__more-in").maybe((!unit.is_empty()).then(|| text("tv-org__unit", unit.clone()))).child(boxed("tv-space")).all(self.does()))
    }

    fn chosen_card(&self) -> Option<Node<OrgMsg>> {
        let own = self.chosen?;
        let post = &self.posts[own];
        let go = |own: usize, says: Str| {
            Node::new(Kind::Button, "tv-item").key(self.posts[own].id.clone()).child(parts::sized(self.face(own), 22)).child(text("tv-item__label", self.name(own))).maybe((!says.is_empty()).then(|| text("tv-item__says", says))).sends(On::Press, OrgMsg::Choose(self.posts[own].id.clone()))
        };
        let above = self.over[own].map(|over| [text("tv-map__sum", self.t(if post.people.is_some() { "org.part" } else { "org.above" })), go(over, self.posts[over].role.clone())]);
        let below = &self.under[own];
        Some(
            boxed("tv-map__card")
                .key("card")
                .attr("role", "complementary")
                .attr("aria-label", self.name(own))
                .leaves(200)
                .child(
                    boxed("tv-map__top")
                        .child(self.face(own))
                        .child(boxed("tv-map__who").child(text("tv-map__title", self.name(own)).attr("title", self.name(own))).child(text("tv-map__sort", post.role.clone())))
                        .child(Button::new(self.t("toast.close")).icon("close").bare().small().weight(Weight::Quiet).sends(OrgMsg::Leave)),
                )
                .child(
                    boxed("tv-map__inside")
                        .key(post.id.clone())
                        .maybe((!post.marks.is_empty()).then(|| boxed("tv-map__about").all(post.marks.iter().map(|(tone, says)| parts::state(*tone, says.clone())))))
                        .maybe((!post.unit.is_empty() && post.people.is_none()).then(|| text("tv-map__about", post.unit.clone())))
                        .maybe(post.team.as_ref().map(|team| boxed("tv-map__about").all(self.members(team).into_iter().flatten())))
                        .child(
                            boxed("tv-map__list")
                                .all(above.into_iter().flatten())
                                .maybe((!below.is_empty()).then(|| text("tv-map__sum", self.sum(own))))
                                .all(below.iter().map(|one| go(*one, self.posts[*one].role.clone()))),
                        ),
                )
                .child(boxed("tv-map__foot").all(self.does())),
        )
    }

    fn head(&self, hits: &[usize]) -> Node<OrgMsg> {
        let clear = (!self.find.is_empty()).then(|| OrgMsg::Find(String::new()));
        let find = parts::Field::new(self.t("org.find"), self.find.clone()).hint(self.t("org.find")).icon("search").node(Some("find"), |says| OrgMsg::Find(says.to_owned()), clear).on(On::Key, |event| match event.text.as_str() {
            "Enter" => Some(OrgMsg::Next { back: event.shift }),
            "Escape" => Some(OrgMsg::Find(String::new())),
            _ => None,
        });
        let count = (!self.find.trim().is_empty()).then(|| match self.chosen.and_then(|own| hits.iter().position(|hit| *hit == own)) {
            Some(at) => self.locale.with("code.find.of", &[&(at + 1).to_string(), &hits.len().to_string()]),
            None if hits.is_empty() => self.t("code.find.none").into(),
            None => self.locale.count("rel.found", hits.len()),
        });
        let nobody: usize = self.posts.iter().map(vacant).sum();
        let alone = self.posts.iter().filter(|own| !own.name.is_empty() && own.people.is_none()).count();
        // A unit counts everybody further down, so only the highest one does.
        let teams: usize = (0..self.posts.len()).filter(|own| !self.way_up(*own).iter().any(|over| self.posts[*over].people.is_some())).filter_map(|own| self.posts[own].people).sum();
        let turns = (!self.turns.0.is_empty()).then(|| parts::switcher(self.label.clone(), self.turns.0.iter().enumerate().map(|(at, (id, says))| (None, says.clone(), at == self.turns.1, OrgMsg::Other(id.clone())))));
        let list = self.is_list();
        boxed("tv-map__head")
            .maybe(turns)
            .child(boxed("tv-map__find").child(find).maybe(count.map(|says| text("tv-map__count", says).key("count").attr("role", "status").leaves(120))))
            .child(
                boxed("tv-org__sum")
                    .child(text("", self.locale.count("org.people", alone + teams)))
                    .maybe((nobody > 0).then(|| {
                        let word = self.t("org.nobody");
                        let on = self.find == word;
                        Button::new(self.locale.count("org.vacant", nobody)).small().weight(Weight::Quiet).on(on).sends(OrgMsg::Find(if on { String::new() } else { word.into() }))
                    })),
            )
            .child(parts::switcher(self.t("plane.tools").into(), [(Some("sitemap"), self.t("org.chart").into(), !list, OrgMsg::List(false)), (Some("list"), self.t("org.list").into(), list, OrgMsg::List(true))]))
            .child(Button::new(self.t("code.more")).icon("more").bare().weight(Weight::Quiet).on(self.more).sends(OrgMsg::More).key("more").attr("aria-haspopup", "menu"))
    }

    fn menu(&self) -> Option<Node<OrgMsg>> {
        if self.acts {
            return Some(menu("acts", self.t("code.more"), OrgMsg::Shut).all(self.doable().into_iter().skip(1).map(|(act, message)| parts::item(Some(act.icon), act.label, "").sends(On::Press, message))));
        }
        self.more.then(|| {
            let brief = self.posts.iter().any(|own| own.team.is_some()).then(|| parts::item(Some(if self.brief { "check" } else { "list" }), self.t("org.brief"), if self.brief { "is-on" } else { "" }).sends(On::Press, OrgMsg::Brief));
            menu("more", self.t("code.more"), OrgMsg::Shut)
                .maybe(brief)
                .child(parts::item(Some("maximize"), self.t("code.unfold.all"), "").sends(On::Press, OrgMsg::TurnAll(false)))
                .child(parts::item(Some("collapse"), self.t("code.fold.all"), "").sends(On::Press, OrgMsg::TurnAll(true)))
        })
    }

    pub(super) fn draw(&self) -> Node<OrgMsg> {
        let hits = self.hits();
        let list = self.is_list();
        let asks = self.moves.map(|own| {
            boxed("tv-org__asks")
                .key("asks")
                .attr("role", "status")
                .leaves(180)
                .child(icon("move"))
                .child(text("tv-org__what", self.locale.with("org.where", &[&self.name(own)])))
                .child(Button::new(self.t("cancel")).small().sends(OrgMsg::Stays))
        });
        let ghost = self.hand.as_ref().map(|hand| {
            let why = self.target.as_ref().and_then(|own| own.1.as_ref().err()).cloned();
            Node::new(Kind::Float, "tv-carried")
                .key("carried")
                .place(Place::X(hand.x))
                .place(Place::Y(hand.y))
                .place(Place::W(WIDE))
                .child(boxed("tv-org__card is-carried").all(self.inner(hand.own)))
                .maybe(why.map(|why| text("tv-org__why", why).key("why").leaves(100)))
        });
        boxed(if self.is_narrow() { "tv-map is-narrow" } else { "tv-map" })
            .key("org")
            .child(self.head(&hits))
            .maybe(asks)
            .child(
                boxed("tv-map__body")
                    .child(if list { self.rows(&hits) } else { self.chart(&hits) })
                    .maybe(self.posts.is_empty().then(|| boxed("tv-map__empty").key("empty").leaves(160).child(parts::nothing("sitemap", self.t("org.nothing").into(), Str::default(), None))))
                    .maybe((!list && !self.quiet).then(|| self.chosen_card()).flatten()),
            )
            .maybe(self.menu())
            .maybe(ghost)
    }
}
