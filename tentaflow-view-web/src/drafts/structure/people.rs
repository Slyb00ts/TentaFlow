// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/people.rs
// Purpose: Everybody as a table: found by any of its columns, and
//          a few moved together.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::grid::{self, Action, Column, Grid, Options, Role, Rows, Select, View};
use tentaflow_view::{Control, Cx, Locale, Nested, Node};

use super::data::{away, Firm, Is, WITHOUT};

#[derive(Clone, Debug)]
pub enum EverybodyMsg {
    Grid(grid::Msg),
}

pub struct Everybody {
    grid: Nested<Grid>,
}

impl Everybody {
    pub fn new(firm: &Firm, today: i64, locale: Locale) -> Everybody {
        let states = [Choice::new("here", "jest", Tone::Good), Choice::new("away", "nie ma", Tone::Warn), Choice::new("without", "bez stanowiska", Tone::Bad)];
        let mut memory = Memory::new(vec![
            Field::new("who", "Osoba", FieldKind::Person),
            Field::new("title", "Stanowisko", FieldKind::Text),
            Field::new("unit", "Jednostka", FieldKind::Text),
            Field::new("boss", "Przełożony", FieldKind::Text),
            Field::new("role", "Rola", FieldKind::Text),
            Field::new("leads", "Kieruje", FieldKind::Bool),
            Field::new("state", "Stan", FieldKind::Choice(states.into())),
        ])
        .read_only();
        let words = |says: &str| if says.is_empty() { Value::Missing } else { Value::Text(says.into()) };
        for seat in firm.seats.iter().filter(|seat| !seat.who.is_empty()) {
            let state = if away(&seat.who, today).is_some() { "away" } else { "here" };
            memory.push(Id::Text(seat.id.clone()), vec![
                words(&seat.who),
                words(&seat.title),
                words(firm.unit(&seat.unit).map_or("", |unit| &unit.name)),
                words(firm.boss(seat).map_or("", |boss| if boss.who.is_empty() { "wakat" } else { &boss.who })),
                words(&seat.role),
                Value::Bool(seat.is == Is::Lead),
                words(state),
            ]);
        }
        for (who, _) in WITHOUT {
            memory.push(Id::Text(who.into()), vec![words(who), Value::Missing, Value::Missing, Value::Missing, Value::Missing, Value::Bool(false), words("without")]);
        }
        let columns = vec![
            Column::new("who", 210.0).grow(1.0).role(Role::Title),
            Column::new("title", 220.0).grow(1.0).role(Role::Note),
            Column::new("unit", 220.0).grow(1.0),
            Column::new("boss", 180.0).aside().role(Role::Extra),
            Column::new("role", 130.0).aside().role(Role::Extra),
            Column::new("leads", 90.0).hidden().role(Role::Extra),
            Column::new("state", 150.0).aside().role(Role::State),
        ];
        let options = Options {
            label: "Osoby".into(),
            on_phone: Some(View::List),
            search: true,
            sort: true,
            filter: true,
            resize: true,
            choose: true,
            select: Select::Many,
            noun: Some("osoba|osoby|osób".into()),
            actions: vec![Action::new("move", "Przenieś", "move").on(Rows::Any), Action::new("role", "Zmień rolę", "tag").on(Rows::Any), Action::new("close", "Zamknij stanowiska", "x").danger().on(Rows::Any)],
            ..Options::default()
        };
        Everybody { grid: Nested::new("everybody", Grid::new(Rc::new(memory), columns, options, locale)) }
    }

    /// The one that is told about beside.
    pub fn stands(&mut self, id: Option<&str>) {
        self.grid.stands(id.map(|id| Id::Text(id.into())));
    }
}

impl Control for Everybody {
    type Msg = EverybodyMsg;

    fn view(&self) -> Node<EverybodyMsg> {
        self.grid.view(EverybodyMsg::Grid)
    }

    fn update(&mut self, message: EverybodyMsg, cx: &mut Cx<EverybodyMsg>) {
        let EverybodyMsg::Grid(message) = message;
        for (name, data) in self.grid.update(message, cx, EverybodyMsg::Grid) {
            match name {
                "open" => cx.emit("open", data),
                // Moving a few is a change of the structure like any other.
                "act" => cx.emit("change", Vec::new()),
                _ => {}
            }
        }
    }
}
