// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/sees.rs
// Purpose: Who sees the data of a person, what the person sees of others, and
//          the rule that gives it. Only to look at: it follows from the structure.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::node::text;
use tentaflow_view::parts;
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::Window;
use tentaflow_view::{Control, Cx, Locale, Node, Str};

#[derive(Clone, Debug)]
pub enum SeesMsg {
    Turn(bool),
    Close,
}

pub struct Sees {
    locale: Locale,
    who: Str,
    /// What they see, not who sees them.
    theirs: bool,
}

impl Sees {
    pub fn new(who: &str, locale: Locale) -> Sees {
        Sees { locale, who: who.into(), theirs: false }
    }
}

impl Control for Sees {
    type Msg = SeesMsg;

    fn view(&self) -> Node<SeesMsg> {
        let person = |name: &'static str, why: &'static str, what: &'static str| Thing::new(name, parts::sized(parts::face(name), 30), name, why).state(text("tv-hint", what));
        let area = |name: &'static str, glyph, why: &'static str, what: &'static str, tone| Thing::new(name, parts::tile(glyph, Tone::Plain, ""), name, why).state(parts::state(tone, what.into()));
        let body = if self.theirs {
            things("Co widzi", [
                area("Struktura organizacyjna", "sitemap", "Każdy, kto ma konto", "cała", Tone::Good),
                area("Dni nieobecności", "calendar", "Kieruje Pracownią TK", "4 osoby", Tone::Good),
                area("Czas pracy i użycie programu", "clock", "Kieruje Pracownią TK", "4 osoby", Tone::Good),
                area("Historia stanowisk", "history", "Kieruje Pracownią TK", "4 osoby", Tone::Good),
                area("Dane osób spoza pracowni", "lock", "Nie jest ich przełożoną", "nie widzi", Tone::Plain),
            ])
        } else {
            things("Kto widzi", [
                person("Tomasz Zieliński", "Przełożony", "wszystko"),
                person("Adam Górski", "Przełożony wyżej", "wszystko"),
                person("Halina Wrzos", "Przełożony wyżej", "wszystko"),
                Thing::new("admin", parts::tile("shield", Tone::Accent, ""), "Administratorzy", "2 osoby z prawem do zmiany struktury").state(text("tv-hint", "wszystko")),
                Thing::new("rest", parts::tile("users", Tone::Plain, ""), "Pozostali", "Każdy, kto ma konto").state(text("tv-hint", "tylko to, że kogoś nie ma")),
            ])
        };
        Window::new("sees", self.who.clone())
            .icon("eye")
            .child(parts::switcher("Co pokazać".into(), [(None, "Kto widzi te dane".into(), !self.theirs, SeesMsg::Turn(false)), (None, "Co widzi ta osoba".into(), self.theirs, SeesMsg::Turn(true))]))
            .child(body.key(if self.theirs { "theirs" } else { "own" }))
            .child(text("tv-hint", if self.theirs { "Wynika to z miejsca w strukturze. Żeby to zmienić, zmień przełożonego albo jednostkę." } else { "Chodzi o czas pracy, dni nieobecności i historię stanowisk." }))
            .node(&self.locale, SeesMsg::Close)
    }

    fn update(&mut self, message: SeesMsg, cx: &mut Cx<SeesMsg>) {
        match message {
            SeesMsg::Turn(theirs) => self.theirs = theirs,
            SeesMsg::Close => cx.emit("close", Vec::new()),
        }
    }
}
