// =============================================================================
// File: tentaflow-view-web/src/drafts/assets/about.rs
// Purpose: What is known about the chosen file or place: whether personal data
//          is there, who said so, its versions and who used it.
// =============================================================================

use tentaflow_view::cards::{history, Past};
use tentaflow_view::chart::shares::Shares;
use tentaflow_view::data::{Field, FieldKind, Tone};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, bars, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Nested, Node, Str};

use super::super::MINUTE;
use super::data::{kind_of, reason, state_of, File, Said, PROGRAM};
use super::{over, place, Assets, AssetsMsg, Chosen, Compared};

fn link(says: impl Into<Str>, sends: AssetsMsg) -> Node<AssetsMsg> {
    Button::new(says).small().weight(Weight::Quiet).sends(sends)
}

fn state(id: &str) -> Node<AssetsMsg> {
    let (says, tone, _) = state_of(id);
    parts::state(tone, says.into())
}

/// The way to where the thing itself is, in the words of that place.
fn way(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "project" | "projects" => ("Otwórz projekt", "projekty"),
        "project_file" | "project_attachment" | "s3_object" => ("Otwórz plik", if kind == "s3_object" { "s3" } else { "projekty" }),
        "project_url" => ("Otwórz stronę", "projekty"),
        "bucket" | "folder" => ("Otwórz w Magazynie danych", "s3"),
        "learning" => ("Otwórz w ML Studio", "ml-studio"),
        "ml_dataset" => ("Otwórz zbiór", "ml-studio"),
        "speech_sample" => ("Odsłuchaj", "ml-studio"),
        "topic" | "bus_records" => ("Otwórz topik", "tentabus"),
        _ => return None,
    })
}

/// What a place holds, where the name does not say it.
fn place_says(id: u64) -> &'static str {
    match id {
        1 => "Pliki, załączniki i strony internetowe z projektów.",
        2 => "Pliki ze wszystkich bucketów.",
        3 => "Zbiory i nagrania, na których uczą się modele.",
        4 => "To, co trafiło do modelu z rozmów i z API.",
        41 => "Nazwy pliku tu nie ma, bo sama może być daną osobową. Treść ma tylko autor rozmowy.",
        42 => "Treść nie jest zapisywana. Zostaje jej rodzaj, liczba i ocena.",
        5 | 51 | 52 => "Wiadomości, które przepływy podały modelowi.",
        6 | 61 => "Treści wysłane do usług podłączonych w Ustawieniach.",
        _ => "",
    }
}

impl Assets {
    pub fn about(&self) -> Option<Window<AssetsMsg>> {
        match self.chosen? {
            Chosen::Place(id) => self.about_place(id),
            Chosen::File(id) => self.file(id).map(|file| self.about_file(file)),
        }
    }

    fn when(&self, ago: i64) -> String {
        self.locale.when(self.now - ago * MINUTE, true)
    }

    /// How the data of a place spreads: it has personal data, it has none, nobody knows.
    pub fn spread(&self, id: u64) -> Nested<Shares> {
        let many = |is: Option<bool>| self.within(id).filter(|file| state_of(file.state()).2 == is).count() as f64;
        let parts = [("yes", "Są", many(Some(true))), ("no", "Nie ma", many(Some(false))), ("ask", "Jeszcze nie wiadomo", many(None))];
        let measure = Field::new("many", "Pozycje", FieldKind::Number { decimals: 0, unit: "".into() });
        Nested::new("spread", Shares::new(measure, parts.iter().map(|(id, name, many)| (Str::from(*id), Str::from(*name), *many)).collect(), self.locale.clone()))
    }

    fn about_place(&self, id: u64) -> Option<Window<AssetsMsg>> {
        let (own, l) = (place(id)?, &self.locale);
        let (kind, glyph) = kind_of(own.kind);
        let inside = self.within(id);
        let many = |is: fn(&File) -> bool| inside.clone().filter(|file| is(file)).count();
        let all = inside.clone().count();
        let (asks, waits) = (many(File::asks), many(|file| file.state() == "pending"));
        let mut rows = Vec::new();
        if own.under != 0 && place(own.under).is_none_or(|above| above.kind != own.kind) {
            rows.push(("Rodzaj".into(), text("", kind)));
        }
        if let Some(above) = place(own.under) {
            rows.push(("Należy do".into(), link(above.name, AssetsMsg::To(above.id))));
        }
        if !own.owner.is_empty() {
            rows.push(("Opiekun".into(), link(own.owner, AssetsMsg::Go("users"))));
        }
        rows.push(("Zawiera".into(), text("", l.count_of("pozycję|pozycje|pozycji", all))));
        if waits > 0 {
            rows.push(("Czeka na odczyt".into(), text("", waits.to_string())));
        }
        let ask = (asks > 0).then(|| parts::note(Tone::Warn, format!("Do sprawdzenia: {asks}").into(), "Program nie mógł sam ocenić, czy są w nich dane osobowe.".into(), Some(Button::new("Pokaż").small().sends(AssetsMsg::Asks(id)))));
        let mut found: Vec<(&str, usize)> = Vec::new();
        for name in inside.filter(|file| file.personal()).filter_map(|file| file.versions[0].said.iter().find(|said| !said.found.is_empty())).flat_map(|said| said.found.iter()) {
            match found.iter_mut().find(|own| own.0 == *name) {
                Some(own) => own.1 += 1,
                None => found.push((name, 1)),
            }
        }
        found.sort_by(|a, b| b.1.cmp(&a.1));
        let most = found.first().map_or(1, |own| own.1);
        let kinds = (!found.is_empty()).then(|| {
            parts::card("Jakie dane osobowe".into(), None).child(bars(found.into_iter().map(|(name, many)| (Str::from(name), many.to_string().into(), many as f64 / most as f64))))
        });
        let says = place_says(id);
        Some(
            Window::new("place", own.name)
                .icon(glyph)
                .maybe((!says.is_empty()).then(|| text("tv-hint", says)))
                .maybe(ask)
                .child(parts::facts(rows))
                .maybe(self.shares.as_ref().filter(|_| all > 1).map(|shares| parts::card("Czy są dane osobowe".into(), None).child(shares.view(AssetsMsg::Shares))))
                .maybe(kinds)
                .foot(way(own.kind).filter(|_| own.under != 0).map(|(says, to)| Button::new(says).after("external-link").sends(AssetsMsg::Go(to)))),
        )
    }

    /// What a person has to know first about this version, and what to do about it.
    fn first(&self, file: &File, said: Option<&Said>) -> Option<Node<AssetsMsg>> {
        if let Some(ago) = file.gone {
            return Some(parts::noted(Some("trash"), Tone::Info, format!("Usunięto {}", self.when(ago)).into(), "Zostają tylko oceny i historia.".into(), None));
        }
        if self.version > 0 {
            let says = if said.is_some() { "" } else { "Nie oceniono jej, gdy była obecna. Starszych program już nie czyta." };
            return Some(parts::noted(Some("history"), Tone::Info, "To starsza wersja".into(), says.into(), Some(Button::new("Pokaż obecną").small().sends(AssetsMsg::Version(0)))));
        }
        if self.overtaken {
            return Some(parts::note(Tone::Warn, "Ocena zmieniła się w międzyczasie".into(), "Program odczytał plik jeszcze raz. Sprawdź nowy wynik i zapisz swoją ocenę.".into(), None));
        }
        let Some(said) = said else {
            return Some(parts::noted(Some("clock"), Tone::Info, "Czeka na odczyt".into(), "Program sprawdzi go sam, zwykle w kilka minut.".into(), None));
        };
        if !file.asks() {
            return None;
        }
        let (title, says) = reason(&said.reason)?;
        let does = if said.state == "failed" {
            Some(Button::new("Odczytaj jeszcze raz").small().sends(AssetsMsg::Again))
        } else {
            way(file.kind).filter(|_| !file.closed).map(|(says, to)| Button::new(says).small().sends(AssetsMsg::Go(to)))
        };
        Some(parts::note(Tone::Warn, title.into(), says.into(), does))
    }

    fn about_file(&self, file: &File) -> Window<AssetsMsg> {
        let l = &self.locale;
        let (kind, glyph) = kind_of(file.kind);
        let version = file.versions.get(self.version).unwrap_or(&file.versions[0]);
        let said = version.said.first();
        let mut rows: Vec<(Str, Node<AssetsMsg>)> = Vec::new();
        if let Some(said) = said {
            rows.push(("Dane osobowe".into(), state(said.state)));
            let found = version.said.iter().find(|own| !own.found.is_empty()).map_or(&[][..], |own| &own.found);
            if !found.is_empty() {
                let label = if said.state == "excluded" { "Wykluczono" } else { "Co wykryto" };
                rows.push((label.into(), boxed("tv-about__value").all(found.iter().map(|name| parts::tag(Tone::Plain, (*name).into())))));
            }
            rows.push(("Kto ocenił".into(), if said.who == PROGRAM { text("", format!("{PROGRAM}, {}", self.when(said.ago))) } else { boxed("tv-about__value").child(link(said.who, AssetsMsg::Go("users"))).child(text("", self.when(said.ago))) }));
        }
        rows.push(("Rodzaj".into(), text("", kind)));
        if !version.holds.is_empty() {
            rows.push(("Zawiera".into(), text("", version.holds)));
        }
        let path: Vec<&str> = over(file.place).map(|own| own.name).collect();
        rows.push(("Gdzie jest".into(), link(path.into_iter().rev().collect::<Vec<_>>().join(" \u{203a} "), AssetsMsg::To(file.place))));
        if !file.owner.is_empty() {
            rows.push(("Opiekun".into(), link(file.owner, AssetsMsg::Go("users"))));
        }
        let (all, at) = (file.versions.len(), self.version);
        rows.push(("Wersja".into(), text("", if all > 1 { format!("{} z {all}, {}", all - at, self.when(version.ago)) } else { format!("jedyna, {}", self.when(version.ago)) })));
        let judging = self.judging.as_ref().map(|form| parts::card("Twoja ocena".into(), None).child(form.view(None).map(AssetsMsg::Judged)).key("judging"));
        let nobody = (file.asks() && !self.judges && at == 0).then(|| text("tv-hint", "Ocenę może zapisać osoba z prawem „Weryfikacja” do Katalogu danych."));
        // One word of the program is already above; more of them are a history.
        let past: Vec<Past> = version
            .said
            .iter()
            .enumerate()
            .map(|(at, said)| {
                let (says, tone, _) = state_of(said.state);
                let why = reason(&said.reason).map_or(said.reason.clone(), |(title, _)| title.into());
                Past::new(at.to_string(), tone, says, self.now - said.ago * MINUTE, said.who).says(why)
            })
            .collect();
        let past = (past.len() > 1 || past.first().is_some_and(|own| &*own.who != PROGRAM)).then(|| parts::part("Oceny", "", history(l, &past)));
        let versions = (all > 1).then(|| {
            parts::part(
                "Wersje",
                "",
                things(
                    "Wersje",
                    file.versions.iter().enumerate().map(|(own, version)| {
                        let name = if own == 0 { format!("Wersja {all}, obecna") } else { format!("Wersja {}", all - own) };
                        let judged = version.said.first().map_or_else(|| parts::state(Tone::Plain, "bez oceny".into()), |said| state(said.state));
                        Thing::new(own.to_string(), parts::tile(if own == at { "eye" } else { "layers" }, if own == at { Tone::Accent } else { Tone::Plain }, ""), name, self.when(version.ago)).state(judged).opens(AssetsMsg::Version(own))
                    }),
                ),
            )
        });
        let used = (!file.uses().is_empty()).then(|| {
            let list = things("Gdzie tego użyto", file.uses().iter().enumerate().map(|(at, (glyph, name, says))| Thing::new(at.to_string(), parts::tile(glyph, if *glyph == "alert" { Tone::Warn } else { Tone::Data(2) }, ""), *name, *says).opens(AssetsMsg::Go("governance"))));
            let every = (file.id == 101).then(|| Button::new("Wszystkie zadania AI: 14").after("chevron-right").small().sends(AssetsMsg::Go("governance")));
            parts::part("Gdzie tego użyto", "", boxed("tv-stack").child(list).maybe(every.map(|own| parts::line([own]))))
        });
        let closed = file.closed.then(|| text("tv-hint", "Nie masz dostępu do samego pliku. O dostęp poproś opiekuna."));
        let compares = file.kind == "chat_file" && at == 0;
        let open = way(file.kind).filter(|_| !file.closed && file.gone.is_none()).map(|(says, to)| Button::new(if at > 0 { "Otwórz tę wersję" } else { says }).after("external-link").sends(AssetsMsg::Go(to)));
        let changes = self.judges && at == 0 && file.gone.is_none() && said.is_some();
        let change = (changes && self.judging.is_none()).then(|| Button::new("Zmień ocenę").icon("edit").sends(AssetsMsg::Judge));
        let foot: Vec<Node<AssetsMsg>> = match &self.judging {
            Some(_) if file.asks() => {
                let more = self.next(file.id).is_some();
                let save = Button::new("Zapisz").weight(if more { Weight::Plain } else { Weight::Main }).sends(AssetsMsg::Save(false));
                std::iter::once(save).chain(more.then(|| Button::new("Zapisz i następny").after("chevron-right").weight(Weight::Main).sends(AssetsMsg::Save(true)))).collect()
            }
            Some(_) => vec![Button::new("Anuluj").weight(Weight::Quiet).sends(AssetsMsg::Leave), Button::new("Zapisz").weight(Weight::Main).sends(AssetsMsg::Save(false))],
            None => {
                let compare = compares.then(|| Button::new("Porównaj z plikiem").icon("file").sends(AssetsMsg::Compare));
                compare.into_iter().chain(open).collect()
            }
        };
        Window::new("file", file.name.clone())
            .icon(glyph)
            .maybe(self.first(file, said))
            .child(parts::facts(rows))
            .maybe(closed)
            .maybe(nobody)
            .maybe(judging)
            .maybe(past)
            .maybe(versions)
            .maybe(used)
            .child(self.technical_of(file))
            .apart(change)
            .foot(foot)
    }

    /// Identifiers, for whoever looks for them.
    fn technical_of(&self, file: &File) -> Node<AssetsMsg> {
        let mono = |says: String| text("tv-mono", says);
        let rows = [
            ("Zasób", format!("a-{:04}-58e1", file.id)),
            ("Wersja", format!("v-{:04}-{:02}", file.id, file.versions.len() - self.version)),
            ("Skrót treści", "sha256 9f2c 41ab 77d0 …".to_owned()),
            ("Sprawdził", "tentaflow-pii 2.4, zasady 2026-11".to_owned()),
        ];
        parts::fold("Dane techniczne".into(), "".into(), self.technical, AssetsMsg::Technical, parts::facts(rows.map(|(name, says)| (Str::from(name), mono(says)))))
    }

    /// Whether a file from this computer is the one that was given in a talk.
    pub fn compares(&self) -> Option<Node<AssetsMsg>> {
        let (form, compared) = self.comparing.as_ref()?;
        let says = match compared {
            Compared::Not => None,
            Compared::Same => Some(parts::note(Tone::Good, "To ten sam plik".into(), "Treść jest identyczna. Nazwa nie ma znaczenia.".into(), None)),
            Compared::Other => Some(parts::note(Tone::Warn, "To inny plik".into(), "Wystarczy różnica w jednym znaku, także niewidocznym.".into(), None)),
        };
        Some(
            Window::new("compare", "Porównaj z plikiem")
                .icon("file")
                .size(Size::Small)
                .child(form.view(None).map(AssetsMsg::Comparing))
                .maybe(says)
                .foot([Button::new("Zamknij").sends(AssetsMsg::Close)])
                .node(&self.locale, AssetsMsg::Close),
        )
    }
}
