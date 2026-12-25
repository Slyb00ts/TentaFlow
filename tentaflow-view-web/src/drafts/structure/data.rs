// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/data.rs
// Purpose: A hospital nobody works in: its units, who has which post, who is
//          away; and the two pictures of it the chart draws.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::org::{Post, Team};
use tentaflow_view::{Locale, Str};

/// Id, the one above, what it is, name.
const UNITS: [(&str, &str, &str, &str); 15] = [
    ("szp", "", "Szpital", "Szpital"),
    ("med", "szp", "Pion", "Pion medyczny"),
    ("rad", "med", "Zakład", "Zakład Radiologii"),
    ("tk", "rad", "Pracownia", "Pracownia TK"),
    ("mr", "rad", "Pracownia", "Pracownia MR"),
    ("pat", "med", "Zakład", "Zakład Patomorfologii"),
    ("sor", "med", "Oddział", "Szpitalny Oddział Ratunkowy"),
    ("chi", "med", "Oddział", "Oddział Chirurgii"),
    ("pie", "szp", "Pion", "Pion pielęgniarski"),
    ("psor", "pie", "Zespół", "Pielęgniarki SOR"),
    ("pchi", "pie", "Zespół", "Pielęgniarki chirurgii"),
    ("adm", "szp", "Pion", "Pion administracyjny"),
    ("it", "adm", "Dział", "Dział Informatyki"),
    ("zak", "adm", "Dział", "Zakupy"),
    ("rej", "adm", "Dział", "Rejestracja"),
];

/// Unit, name of the post, who has it, role, what they are in the unit.
const SEATS: [(&str, &str, &str, &str, Is); 48] = [
    ("szp", "Dyrektor szpitala", "Halina Wrzos", "Dyrektor", Is::Lead),
    ("szp", "Sekretariat dyrekcji", "Renata Pióro", "Asystent", Is::Help),
    ("szp", "Inspektor ochrony danych", "Ewa Wójcik", "Specjalista", Is::Help),
    ("med", "Dyrektor medyczny", "Adam Górski", "Dyrektor", Is::Lead),
    ("rad", "Kierownik zakładu", "Tomasz Zieliński", "Kierownik", Is::Lead),
    ("rad", "Lekarz opisujący", "Jan Wójcik", "Lekarz", Is::Member),
    ("rad", "Lekarz opisujący", "Weronika Pająk", "Lekarz", Is::Member),
    ("rad", "Koordynator badań", "Olga Mazur", "Specjalista", Is::Member),
    ("tk", "Kierownik pracowni", "Anna Kowalska", "Kierownik", Is::Lead),
    ("tk", "Zastępca kierownika", "Marek Nowak", "Technik", Is::Deputy),
    ("tk", "Starszy technik", "Ewa Lis", "Technik", Is::Member),
    ("tk", "Technik", "Paweł Sroka", "Technik", Is::Member),
    ("tk", "Technik", "", "Technik", Is::Member),
    ("mr", "Kierownik pracowni", "Karol Bednarz", "Kierownik", Is::Lead),
    ("mr", "Technik", "Iga Wolska", "Technik", Is::Member),
    ("mr", "Technik", "Michał Rudzki", "Technik", Is::Member),
    ("pat", "Kierownik zakładu", "Dorota Jarząb", "Kierownik", Is::Lead),
    ("pat", "Patomorfolog", "Stefan Kruk", "Lekarz", Is::Deputy),
    ("pat", "Rezydentka", "Julia Sowa", "Lekarz", Is::Member),
    ("pat", "Technik", "Hanna Mech", "Technik", Is::Member),
    ("pat", "Technik", "Filip Rosa", "Technik", Is::Member),
    ("sor", "Lekarz kierujący oddziałem", "Jan Dzięcioł", "Kierownik", Is::Lead),
    ("sor", "Lekarz", "Monika Szpak", "Lekarz", Is::Deputy),
    ("sor", "Lekarz", "Robert Czajka", "Lekarz", Is::Member),
    ("sor", "Lekarz", "", "Lekarz", Is::Member),
    ("sor", "Ratownik", "Kamil Wydra", "Ratownik", Is::Member),
    ("chi", "Ordynator", "Beata Sarna", "Kierownik", Is::Lead),
    ("chi", "Chirurg", "Igor Borsuk", "Lekarz", Is::Member),
    ("chi", "Rezydentka", "Lena Kuna", "Lekarz", Is::Member),
    ("pie", "Naczelna pielęgniarka", "Bożena Klon", "Dyrektor", Is::Lead),
    ("psor", "Pielęgniarka oddziałowa", "Katarzyna Mazur", "Kierownik", Is::Lead),
    ("psor", "Pielęgniarka", "Teresa Głóg", "Pielęgniarka", Is::Member),
    ("psor", "Pielęgniarz", "Adrian Wiąz", "Pielęgniarka", Is::Member),
    ("psor", "Pielęgniarka", "Zuzanna Topola", "Pielęgniarka", Is::Member),
    ("pchi", "Pielęgniarka oddziałowa", "Wanda Cis", "Kierownik", Is::Lead),
    ("pchi", "Pielęgniarka", "Marta Olcha", "Pielęgniarka", Is::Member),
    ("pchi", "Pielęgniarka", "Irena Buk", "Pielęgniarka", Is::Member),
    ("adm", "Dyrektor administracyjny", "Paweł Jawor", "Dyrektor", Is::Lead),
    ("it", "Kierownik działu", "Tomasz Lis", "Kierownik", Is::Lead),
    ("it", "Administrator sieci", "Daniel Sosna", "Specjalista", Is::Member),
    ("it", "Administrator serwerów", "Łukasz Grab", "Specjalista", Is::Member),
    ("it", "Wsparcie użytkowników", "Nina Jodła", "Specjalista", Is::Member),
    ("zak", "Kierownik działu", "", "Kierownik", Is::Lead),
    ("zak", "Specjalista do spraw zakupów", "Piotr Nowicki", "Specjalista", Is::Member),
    ("rej", "Kierownik rejestracji", "Zofia Baran", "Kierownik", Is::Lead),
    ("rej", "Rejestratorka", "Elżbieta Lipa", "Rejestrator", Is::Member),
    ("rej", "Rejestratorka", "Kinga Wrona", "Rejestrator", Is::Member),
    ("rej", "Rejestrator", "Oskar Dąb", "Rejestrator", Is::Member),
];

/// Without a post yet, though they have an account.
pub const WITHOUT: [(&str, &str); 2] = [("Natalia Żuk", "konto od wczoraj"), ("Szymon Bąk", "konto od 14 grudnia")];

/// Who, the first and the last day from today, what for, who stands in.
pub const AWAY: [(&str, i64, i64, &str, &str); 9] = [
    ("Weronika Pająk", -4, 2, "leave", "Jan Wójcik"),
    ("Iga Wolska", -1, 0, "training", ""),
    ("Tomasz Zieliński", 1, 6, "leave", "Jan Wójcik"),
    ("Anna Kowalska", 4, 12, "leave", "Marek Nowak"),
    ("Kamil Wydra", -8, 6, "other", ""),
    ("Dorota Jarząb", 11, 17, "leave", "Stefan Kruk"),
    ("Tomasz Lis", 13, 14, "training", "Łukasz Grab"),
    ("Zofia Baran", -2, 5, "leave", ""),
    ("Marek Nowak", 19, 26, "leave", "Ewa Lis"),
];
pub const KINDS: [(&str, &str, Tone); 3] = [("leave", "Urlop", Tone::Data(1)), ("training", "Szkolenie", Tone::Data(2)), ("other", "Inny powód", Tone::Data(5))];

/// Name, what it leads to when rights are given, whether it leads others.
pub const ROLES: [(&str, &str, bool); 9] = [
    ("Dyrektor", "cała organizacja", true),
    ("Kierownik", "swój dział", true),
    ("Lekarz", "swój zespół", false),
    ("Pielęgniarka", "swój zespół", false),
    ("Ratownik", "swój zespół", false),
    ("Technik", "tylko swoje", false),
    ("Specjalista", "tylko swoje", false),
    ("Rejestrator", "tylko swoje", false),
    ("Asystent", "przydzielone sprawy", false),
];
/// From the widest to the narrowest, with a picture.
pub const SORTS: [(&str, &str); 7] = [("Szpital", "building"), ("Pion", "layers"), ("Zakład", "cluster"), ("Oddział", "home"), ("Dział", "briefcase"), ("Pracownia", "flask"), ("Zespół", "users")];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Is {
    Lead,
    /// Stands in for the lead.
    Deputy,
    Member,
    /// Beside the line that leads down.
    Help,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub id: Str,
    pub over: Option<Str>,
    pub sort: Str,
    pub name: Str,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub id: Str,
    pub unit: Str,
    pub title: Str,
    /// Empty: nobody has it.
    pub who: Str,
    pub role: Str,
    pub is: Is,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Firm {
    pub units: Vec<Unit>,
    pub seats: Vec<Seat>,
}

impl Firm {
    pub fn new() -> Firm {
        Firm {
            units: UNITS.map(|(id, over, sort, name)| Unit { id: id.into(), over: (!over.is_empty()).then(|| over.into()), sort: sort.into(), name: name.into(), changed: false }).into(),
            seats: SEATS.iter().enumerate().map(|(at, (unit, title, who, role, is))| Seat { id: format!("p{at}").into(), unit: (*unit).into(), title: (*title).into(), who: (*who).into(), role: (*role).into(), is: *is, changed: false }).collect(),
        }
    }

    /// What the plan and the draft on the pictures change.
    pub fn planned() -> Firm {
        let mut firm = Firm::new();
        firm.units.push(Unit { id: "bad".into(), over: Some("med".into()), sort: "Zespół".into(), name: "Zespół Badań Klinicznych".into(), changed: true });
        firm.seats.push(Seat { id: "n1".into(), unit: "bad".into(), title: "Kierownik zespołu".into(), who: "Olga Mazur".into(), role: "Kierownik".into(), is: Is::Lead, changed: true });
        firm.seats.push(Seat { id: "n2".into(), unit: "bad".into(), title: "Koordynator badań".into(), who: "".into(), role: "Specjalista".into(), is: Is::Member, changed: true });
        firm.seats.retain(|seat| &*seat.title != "Koordynator badań" || seat.changed);
        for seat in &mut firm.seats {
            if &*seat.unit == "zak" && seat.is == Is::Lead {
                (seat.who, seat.changed) = ("Natalia Żuk".into(), true);
            }
        }
        for unit in &mut firm.units {
            unit.changed |= matches!(&*unit.id, "zak" | "rad");
        }
        firm
    }

    pub fn unit(&self, id: &str) -> Option<&Unit> {
        self.units.iter().find(|unit| *unit.id == *id)
    }

    pub fn seat(&self, id: &str) -> Option<&Seat> {
        self.seats.iter().find(|seat| *seat.id == *id)
    }

    pub fn of_person(&self, who: &str) -> Option<&Seat> {
        self.seats.iter().find(|seat| *seat.who == *who)
    }

    pub fn within(&self, unit: &str) -> impl Iterator<Item = &Seat> + '_ {
        let unit: Str = unit.into();
        self.seats.iter().filter(move |seat| seat.unit == unit)
    }

    pub fn lead(&self, unit: &str) -> Option<&Seat> {
        self.within(unit).find(|seat| seat.is == Is::Lead)
    }

    /// This one and every one above it.
    fn up(&self, unit: &str) -> impl Iterator<Item = &Unit> + '_ {
        std::iter::successors(self.unit(unit), |own| self.unit(own.over.as_deref()?)).take(self.units.len())
    }

    /// The seat this one answers to: who leads the unit, or the one above.
    pub fn boss(&self, seat: &Seat) -> Option<&Seat> {
        let from = usize::from(seat.is == Is::Lead);
        self.up(&seat.unit).skip(from).find_map(|unit| self.lead(&unit.id))
    }

    /// Everybody in the unit and further down, and the posts nobody has.
    pub fn many(&self, unit: &str) -> (usize, usize) {
        let mut all = (0, 0);
        for seat in self.seats.iter().filter(|seat| self.up(&seat.unit).any(|own| *own.id == *unit)) {
            if seat.who.is_empty() { all.1 += 1 } else { all.0 += 1 }
        }
        all
    }

    /// The widest unit under the whole hospital this one is in; it gives the colour.
    pub fn branch(&self, unit: &str) -> Str {
        let all: Vec<&Unit> = self.up(unit).collect();
        all.iter().rev().nth(1).or(all.last()).map_or("".into(), |unit| unit.name.clone())
    }

    pub fn as_units(&self) -> Vec<Post> {
        self.units
            .iter()
            .map(|unit| {
                let lead = self.lead(&unit.id);
                let own = || self.within(&unit.id).filter(|seat| seat.is != Is::Lead);
                let team = Team {
                    lead: (lead.map_or("".into(), |seat| seat.who.clone()), lead.map_or("".into(), |seat| seat.title.clone())),
                    faces: own().filter(|seat| !seat.who.is_empty()).map(|seat| seat.who.clone()).collect(),
                    vacant: self.within(&unit.id).filter(|seat| seat.who.is_empty()).count(),
                };
                Post::new(unit.id.clone(), unit.over.as_deref(), unit.name.clone(), unit.sort.clone(), self.branch(&unit.id)).people(self.many(&unit.id).0).team(team).changed(unit.changed)
            })
            .collect()
    }

    pub fn as_people(&self, locale: &Locale, today: i64) -> Vec<Post> {
        self.seats
            .iter()
            .map(|seat| {
                let post = Post::new(seat.id.clone(), self.boss(seat).map(|boss| &*boss.id), seat.who.clone(), seat.title.clone(), self.branch(&seat.unit)).changed(seat.changed);
                let post = if seat.is == Is::Help { post.helps() } else { post };
                match away(&seat.who, today) {
                    Some(last) => post.mark(Tone::Warn, format!("nie ma do {}", locale.short_day(last))),
                    None => post,
                }
            })
            .collect()
    }
}

pub fn glyph(sort: &str) -> &'static str {
    SORTS.iter().find(|(name, _)| *name == sort).map_or("sitemap", |(_, glyph)| glyph)
}

/// The last day somebody who is away today is away.
pub fn away(who: &str, today: i64) -> Option<i64> {
    AWAY.iter().find(|(own, first, last, ..)| !who.is_empty() && *own == who && *first <= 0 && *last >= 0).map(|(_, _, last, ..)| today + last)
}
