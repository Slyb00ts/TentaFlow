// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/details.rs
// Purpose: All that is known about one person or one unit, beside the screen it
//          was opened from.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Locale, Node, Str};

use super::data::{away, glyph, Firm, Is, AWAY, KINDS};
use super::{Open, StructureMsg};

fn close() -> StructureMsg {
    StructureMsg::Open(Open::Nothing)
}

/// Another person or unit, one press away.
fn go<S: Into<Str>>(says: S, open: Open) -> Node<StructureMsg> {
    Button::new(says).small().weight(Weight::Quiet).sends(StructureMsg::Open(open))
}

pub fn seat(firm: &Firm, id: &str, today: i64, l: &Locale) -> Option<Node<StructureMsg>> {
    let seat = firm.seat(id)?;
    let unit = firm.unit(&seat.unit)?;
    let boss = firm.boss(seat);
    let nobody = seat.who.is_empty();
    let below = firm.seats.iter().filter(|other| firm.boss(other).is_some_and(|boss| boss.id == seat.id)).count();
    let mut rows = vec![("Jednostka".into(), go(unit.name.clone(), Open::Unit(unit.id.clone())))];
    if let Some(boss) = boss {
        rows.push(("Przełożony".into(), go(if boss.who.is_empty() { "Wakat".into() } else { boss.who.clone() }, Open::Seat(boss.id.clone()))));
    }
    if below > 0 {
        rows.push(("Podwładni".into(), text("", l.count_of("osoba|osoby|osób", below))));
    }
    rows.push(("Rola".into(), text("", seat.role.clone())));
    rows.push(("Etat".into(), text("", "cały")));
    if &*seat.who == "Anna Kowalska" {
        rows.push(("Pracuje też z".into(), text("", "Olga Mazur, koordynator badań")));
    }
    let picture = if nobody { parts::tile("person", Tone::Plain, "") } else { parts::sized(parts::face(&seat.who), 46) };
    let state = if nobody { Some(parts::state(Tone::Warn, "nikt go nie ma".into())) } else { away(&seat.who, today).map(|last| parts::state(Tone::Warn, format!("nie ma do {}", l.short_day(last)).into())) };
    let window = Window::new("seat", if nobody { "Wakat" } else { "Osoba" }).icon("person").size(Size::Side).child(parts::hero(picture, if nobody { "Wakat".into() } else { seat.who.clone() }, seat.title.clone(), state)).child(parts::facts(rows));
    if nobody {
        let edit = StructureMsg::Change(None);
        return Some(window.child(text("tv-hint", "Dopóki nikogo tu nie ma, sprawy idą poziom wyżej.")).foot([Button::new("Przypisz osobę").icon("user-plus").weight(Weight::Main).sends(edit)]).node(l, close()));
    }
    let days = AWAY.iter().filter(|(who, ..)| *who == &*seat.who).map(|(_, first, last, kind, deputy)| {
        let kind = KINDS.iter().find(|(id, ..)| id == kind).map_or("", |(_, name, _)| name);
        let says = if deputy.is_empty() { "Bez zastępcy".to_owned() } else { format!("Zastępuje {deputy}") };
        Thing::new(first.to_string(), parts::tile("calendar", Tone::Accent, ""), format!("{} · {kind}", l.days_short(today + first, today + last)), says)
    });
    let deputy = (seat.is == Is::Lead).then(|| firm.within(&unit.id).find(|other| other.is == Is::Deputy)).flatten();
    let stands = deputy.map(|deputy| Thing::new("deputy", parts::sized(parts::face(&deputy.who), 30), deputy.who.clone(), "Zastępuje zawsze, gdy tej osoby nie ma").opens(StructureMsg::Open(Open::Seat(deputy.id.clone()))));
    let all: Vec<Thing<StructureMsg>> = days.chain(stands).collect();
    let was = [("od 1 marca 2024", seat.title.clone(), unit.name.clone()), ("2019 do 2024", "Starszy technik".into(), "Zakład Radiologii".into())];
    Some(
        window
            .maybe((!all.is_empty()).then(|| parts::part("Nieobecności i zastępstwa", "", things("Nieobecności i zastępstwa", all))))
            .child(parts::part("Stanowiska", "", things("Stanowiska", was.map(|(when, title, unit)| Thing::new(when, parts::tile("briefcase", Tone::Plain, ""), title, format!("{unit}, {when}"))))))
            .child(parts::line([
                Button::new("Kto widzi te dane").icon("eye").small().sends(StructureMsg::Sees(seat.who.clone())),
                Button::new("Odejście ze szpitala").icon("logout").small().sends(StructureMsg::Leaves(seat.who.clone())),
            ]))
            .foot([Button::new("Zmień").icon("edit").sends(StructureMsg::Change(None)), boxed("tv-space"), Button::new("Dodaj nieobecność").icon("calendar").weight(Weight::Main).sends(StructureMsg::Away(seat.who.clone(), false))])
            .node(l, close()),
    )
}

pub fn unit(firm: &Firm, id: &str, today: i64, l: &Locale) -> Option<Node<StructureMsg>> {
    let unit = firm.unit(id)?;
    let (many, vacant) = firm.many(id);
    let above = unit.over.as_ref().and_then(|over| firm.unit(over));
    let mut rows = Vec::new();
    if let Some(above) = above {
        rows.push(("Należy do".into(), go(above.name.clone(), Open::Unit(above.id.clone()))));
    }
    rows.push(("Osoby".into(), text("", l.count_of("osoba|osoby|osób", many))));
    if vacant > 0 {
        rows.push(("Wakaty".into(), text("", vacant.to_string())));
    }
    rows.push(("Kod".into(), text("", unit.id.to_uppercase())));
    let people = firm.within(id).map(|seat| {
        let nobody = seat.who.is_empty();
        let picture = if nobody { parts::tile("person", Tone::Plain, "") } else { parts::sized(parts::face(&seat.who), 30) };
        let line = Thing::new(seat.id.clone(), picture, if nobody { "Wakat".into() } else { seat.who.clone() }, seat.title.clone()).opens(StructureMsg::Open(Open::Seat(seat.id.clone())));
        match (away(&seat.who, today), seat.is) {
            (Some(last), _) => line.state(parts::state(Tone::Warn, format!("nie ma do {}", l.short_day(last)).into())),
            (_, Is::Lead) => line.state(parts::tag(Tone::Accent, "kieruje".into())),
            (_, Is::Deputy) => line.state(parts::tag(Tone::Plain, "zastępuje".into())),
            _ => line,
        }
    });
    let units: Vec<Thing<StructureMsg>> = firm.units.iter().filter(|other| other.over.as_deref() == Some(id)).map(|other| Thing::new(other.id.clone(), parts::tile(glyph(&other.sort), Tone::Plain, ""), other.name.clone(), l.count_of("osoba|osoby|osób", firm.many(&other.id).0)).opens(StructureMsg::Open(Open::Unit(other.id.clone())))).collect();
    Some(
        Window::new("unit", "Jednostka")
            .icon("sitemap")
            .size(Size::Side)
            .child(parts::hero(parts::tile(glyph(&unit.sort), Tone::Accent, ""), unit.name.clone(), unit.sort.clone(), None))
            .child(parts::facts(rows))
            .child(parts::part("Osoby", "", things("Osoby", people)))
            .maybe((!units.is_empty()).then(|| parts::part("Jednostki poniżej", "", things("Jednostki poniżej", units))))
            .foot([Button::new("Eksport").icon("download").sends(StructureMsg::Export(Some(unit.id.clone()))), boxed("tv-space"), Button::new("Zmień").icon("edit").weight(Weight::Main).sends(StructureMsg::Change(None))])
            .node(l, close()),
    )
}
