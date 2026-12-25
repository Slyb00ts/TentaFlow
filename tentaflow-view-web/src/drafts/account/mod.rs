// =============================================================================
// File: tentaflow-view-web/src/drafts/account/mod.rs
// Purpose: "Moje konto": who the person is, the accounts they work with, the
//          voice they talk to and the days they are away. Today it is spread over
//          three screens.
// =============================================================================

mod away;
mod links;
mod me;
mod voice;

use tentaflow_view::data::Value;
use tentaflow_view::form::Form;
use tentaflow_view::frame::Family;
use tentaflow_view::head::{page, tabs, Head, Tab};
use tentaflow_view::node::boxed;
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use away::{Away, AwayMsg};
use links::{Links, LinksMsg};
use me::{Me, MeMsg};
use voice::{Voice, VoiceMsg};

const NAME: &str = "Anna Kowalska";
const EMAIL: &str = "anna.kowalska@szpital.example";
const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;
/// How long the other end takes to answer, on this page.
const ANSWER_MS: u32 = 900;

/// What a field of a form has now, when it is a text.
fn picked(form: &Form, field: &str) -> Option<Str> {
    match form.field(field).and_then(|field| form.value(field).ok()) {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub enum AccountMsg {
    Tab(Str),
    Me(MeMsg),
    Links(LinksMsg),
    Voice(VoiceMsg),
    Away(AwayMsg),
    Toasts(ToastsMsg),
}

pub struct Mine {
    tab: Str,
    me: Nested<Me>,
    links: Nested<Links>,
    voice: Nested<Voice>,
    away: Nested<Away>,
    toasts: Toasts<AccountMsg>,
}

impl Mine {
    /// `state` names the tab and the rarer states a picture is wanted of:
    /// `links,consent`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Mine {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let tab = ["me", "links", "voice", "away"].into_iter().find(|tab| has(tab)).unwrap_or("me");
        Mine {
            tab: tab.into(),
            me: Nested::new("me", Me::new(locale.clone(), now, &has)),
            links: Nested::new("links", Links::new(locale.clone(), now, &has)),
            voice: Nested::new("voice", Voice::new(locale.clone(), !has("no-studio"))),
            away: Nested::new("away", Away::new(locale.clone(), now, !has("empty"))),
            toasts: Toasts::new(locale),
        }
    }
}

impl Control for Mine {
    type Msg = AccountMsg;

    fn view(&self) -> Node<AccountMsg> {
        let all = [Tab::new("me", "Profil"), Tab::new("links", "Połączone konta"), Tab::new("voice", "Asystent"), Tab::new("away", "Nieobecności")];
        let head = Head::new("Moje konto").icon("user", Family::Work).tabs(tabs("Moje konto", &all, &self.tab, AccountMsg::Tab));
        let body = match &*self.tab {
            "links" => self.links.view(AccountMsg::Links),
            "voice" => self.voice.view(AccountMsg::Voice),
            "away" => self.away.view(AccountMsg::Away),
            _ => self.me.view(AccountMsg::Me),
        };
        boxed("").child(page(head, [body.key(self.tab.clone())])).child(self.toasts.view(AccountMsg::Toasts))
    }

    fn update(&mut self, message: AccountMsg, cx: &mut Cx<AccountMsg>) {
        match message {
            AccountMsg::Tab(tab) => self.tab = tab,
            AccountMsg::Me(message) => drop(self.me.update(message, cx, AccountMsg::Me)),
            AccountMsg::Links(message) => drop(self.links.update(message, cx, AccountMsg::Links)),
            AccountMsg::Voice(message) => drop(self.voice.update(message, cx, AccountMsg::Voice)),
            AccountMsg::Away(message) => drop(self.away.update(message, cx, AccountMsg::Away)),
            AccountMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, AccountMsg::Toasts) {
                    self.update(message, cx);
                }
            }
        }
        self.toasts.gather(cx, AccountMsg::Toasts);
    }
}
