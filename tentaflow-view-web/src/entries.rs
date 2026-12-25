// =============================================================================
// File: tentaflow-view-web/src/entries.rs
// Purpose: The sign-in of the catalogue, with every step it can take. Nobody is
//          signed in here: the page plays the server.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::login::{Asks, Login, LoginMsg};
use tentaflow_view::node::{boxed, text, Place};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node};

/// So long the server thinks.
const THINKS_MS: u32 = 700;
const STEPS: [&str; 5] = ["Hasło", "Zmiana hasła", "Dodanie telefonu", "Kod z telefonu", "Kody zapasowe"];
const CODES: [&str; 8] = ["7K4M-Q2XD", "N9PT-3WHC", "H5RB-8YLF", "2VJG-D6SA", "X8QE-7MTN", "C3KW-5PZR", "9FHD-L4VY", "T6BN-J2GX"];

#[derive(Clone, Debug)]
pub enum EntriesMsg {
    Login(LoginMsg),
    Step(usize),
    Idle,
    /// The answer of the server; `true` lets the person in.
    Answer(u32, bool),
}

pub struct Entries {
    locale: Locale,
    login: Nested<Login>,
    step: usize,
    turn: u32,
}

impl Entries {
    pub fn new(logo: &str, locale: Locale) -> Entries {
        Entries { login: Nested::new("login", Login::new(logo, 53, locale.clone())), locale, step: 0, turn: 0 }
    }

    fn goes(&mut self, step: usize, cx: &mut Cx<EntriesMsg>) {
        self.step = step;
        self.turn += 1;
        self.login.change(cx, EntriesMsg::Login, |login, cx| {
            login.comes("", cx);
            match step {
                1 => login.asks(Asks::Change, cx),
                2 => login.asks(Asks::Phone { address: "otpauth://totp/TentaFlow:anna.kowalska?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=TentaFlow&algorithm=SHA1&digits=6&period=30".into(), secret: "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP".into() }, cx),
                3 => login.asks(Asks::Code, cx),
                4 => login.asks(Asks::Keep(CODES.map(Into::into).to_vec()), cx),
                _ => {}
            }
        });
    }
}

impl Control for Entries {
    type Msg = EntriesMsg;

    fn view(&self) -> Node<EntriesMsg> {
        let steps = parts::switcher("Krok".into(), STEPS.iter().enumerate().map(|(nth, says)| (None, (*says).into(), nth == self.step, EntriesMsg::Step(nth))));
        let behind = parts::nothing("check", "Jesteś w programie".into(), "Tutaj stanie jego pierwszy ekran.".into(), Some(Button::new("Zaloguj się jeszcze raz").sends(EntriesMsg::Step(0))));
        parts::stack([
            text("tv-hint", "To podgląd: nikt się tu nie loguje. Hasło „zle” albo kod „000000” zostaną odrzucone, każde inne wpuszcza."),
            parts::line([steps, Button::new("Wylogowanie po bezczynności").small().sends(EntriesMsg::Idle)]),
            boxed("").place(Place::H(900.0)).child(self.login.before(EntriesMsg::Login, behind)),
            parts::state(Tone::Info, "Kod QR jest prawdziwy: telefon doda z niego próbne konto.".into()),
        ])
    }

    fn update(&mut self, message: EntriesMsg, cx: &mut Cx<EntriesMsg>) {
        let told = match message {
            EntriesMsg::Login(message) => self.login.update(message, cx, EntriesMsg::Login),
            EntriesMsg::Step(step) => {
                self.goes(step, cx);
                Vec::new()
            }
            EntriesMsg::Idle => {
                self.goes(0, cx);
                let why = "Wylogowaliśmy Cię, bo przez 15 minut nikt nic tu nie robił. Zaloguj się ponownie.";
                self.login.change(cx, EntriesMsg::Login, |login, cx| login.comes(why, cx))
            }
            EntriesMsg::Answer(turn, _) if turn != self.turn => return,
            EntriesMsg::Answer(_, true) => self.login.change(cx, EntriesMsg::Login, |login, cx| login.let_in(cx)),
            EntriesMsg::Answer(_, false) => {
                let why = if self.step < 2 { "Zły login albo hasło. Sprawdź je i spróbuj ponownie." } else { "Kod się nie zgadza. Sprawdź, czy telefon pokazuje dobrą godzinę, i wpisz kod jeszcze raz." };
                self.login.change(cx, EntriesMsg::Login, |login, cx| login.refuse(why, cx))
            }
        };
        for (name, data) in told {
            match name {
                "enter" | "change" | "code" => {
                    self.turn += 1;
                    let wrong = [data.text("password"), data.text("now")].contains(&"zle") || data.text("code") == "000000";
                    cx.after(THINKS_MS, EntriesMsg::Answer(self.turn, !wrong));
                }
                "kept" => cx.after(0, EntriesMsg::Answer(self.turn, true)),
                "back" => self.step = 0,
                "language" => {
                    self.locale = self.locale.speaks(data.text("code"));
                    self.login.control.speaks(self.locale.clone());
                }
                _ => {}
            }
        }
    }
}
