// =============================================================================
// File: tentaflow-view/src/login.rs
// Purpose: The way into the program: the name and the password, a new password,
//          the code from a phone, adding that phone, the codes for a rainy day.
//          Behind it stands the face; whoever is let in goes through its eye.
//          The owner gets `enter`, `change`, `code`, `kept`, `back` and
//          `language`, and answers with `asks`, `refuse` or `let_in`.
// =============================================================================

use std::rc::Rc;

use crate::data::Value;
use crate::face::{Face, LEAVES_MS};
use crate::locale::{Locale, LANGUAGES};
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::qr;
use crate::run::{Control, Cx, Effect, Nested};
use crate::scene::Shown;

/// A new password is at least so long.
const SHORTEST: usize = 8;

/// What the person is asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Asks {
    /// The name and the password.
    #[default]
    Enter,
    /// A password of their own, instead of the one they were given.
    Change,
    /// To put the account into a phone, and the first code from it. `address` is
    /// what the phone reads from the picture, `secret` what a person can type.
    Phone { address: Str, secret: Str },
    /// The code from the phone.
    Code,
    /// To keep these; they are shown once.
    Keep(Vec<Str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goes {
    Here,
    /// Through the eye.
    In,
    Away,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoginField {
    Name,
    Password,
    New,
    Again,
    Code,
}

impl LoginField {
    fn key(self) -> &'static str {
        match self {
            LoginField::Name => "name",
            LoginField::Password => "password",
            LoginField::New => "new",
            LoginField::Again => "again",
            LoginField::Code => "code",
        }
    }
}

#[derive(Clone, Debug)]
pub enum LoginMsg {
    Type(LoginField, String),
    Send,
    Back,
    Pick(bool),
    Speak(Str),
    /// The key of the phone as letters, where the camera does not work.
    ByHand(bool),
    Copy,
    Save,
    Kept,
    Gone(u32),
}

/// How an account gets into a phone. `turn` shows the letters for a person whose
/// camera does not work.
pub fn by_phone<M: Clone + 'static>(locale: &Locale, address: &str, secret: &str, by_hand: bool, turn: impl Fn(bool) -> M) -> Node<M> {
    let t = |key| locale.t(key);
    let picture = qr::picture(address, t("login.phone.picture"));
    // Without a picture the letters are all there is.
    let open = by_hand || picture.is_none();
    let letters: Vec<char> = secret.chars().collect();
    let letters: Vec<String> = letters.chunks(4).map(|part| part.iter().collect()).collect();
    let by_hand = boxed(if open { "tv-login__hand is-open" } else { "tv-login__hand" })
        .child(
            Node::new(Kind::Button, "tv-login__fold")
                .attr("aria-expanded", if open { "true" } else { "false" })
                .child(icon("chevron-right"))
                .child(text("", t("login.phone.hand")))
                .sends(On::Press, turn(!open)),
        )
        .maybe(open.then(|| text("tv-login__secret", letters.join(" "))));
    let step = |nth: &str, says: &'static str| boxed("tv-login__step").attr("role", "listitem").child(text("tv-login__nth", nth)).child(text("", t(says)));
    boxed("tv-login__steps")
        .attr("role", "list")
        .child(step("1.", "login.phone.app"))
        .child(step("2.", "login.phone.scan").child(boxed("tv-login__scan").maybe(picture).child(by_hand)))
        .child(step("3.", "login.phone.code"))
}

/// The codes for a day without the phone, and the two ways to keep them.
pub fn spare_codes<M: Clone + 'static>(locale: &Locale, codes: &[Str], save: M, copy: M) -> Node<M> {
    boxed("tv-login__keep")
        .child(boxed("tv-login__codes").attr("role", "list").all(codes.iter().map(|code| text("", code.clone()).attr("role", "listitem"))))
        .child(
            boxed("tv-login__does")
                .child(Button::new(locale.t("login.keep.save")).icon("download").sends(save))
                .child(Button::new(locale.t("copy")).icon("copy").weight(Weight::Quiet).sends(copy)),
        )
}

pub fn keep_codes<M: 'static>(locale: &Locale, codes: &[Str], as_file: bool, cx: &mut Cx<M>) {
    let list = codes.join("\n");
    if as_file {
        cx.effects.push(Effect::Save { name: locale.t("login.keep.file").into(), text: format!("{}\n\n{list}\n", locale.t("login.keep.head")) });
    } else {
        cx.effects.push(Effect::Copy(list));
        cx.say(crate::Say::good(locale.t("copied.it")));
    }
}

pub struct Login {
    locale: Locale,
    logo: Str,
    asks: Asks,
    typed: [String; 5],
    /// Somebody at the other end thinks about it.
    waits: bool,
    wrong: Option<LoginField>,
    /// Why they were not let in.
    trouble: Option<Str>,
    /// Why somebody who did not sign out is here again.
    why: Option<Str>,
    picks: bool,
    by_hand: bool,
    goes: Goes,
    turn: u32,
    face: Rc<Face>,
}

impl Login {
    pub fn new(logo: &str, seed: u64, locale: Locale) -> Login {
        Login { locale, logo: logo.into(), asks: Asks::Enter, typed: Default::default(), waits: false, wrong: None, trouble: None, why: None, picks: false, by_hand: false, goes: Goes::Here, turn: 0, face: Face::new(seed) }
    }

    /// Nobody has to sign in now.
    pub fn away(mut self) -> Login {
        self.goes = Goes::Away;
        self
    }

    pub fn is_here(&self) -> bool {
        self.goes == Goes::Here
    }

    pub fn is_away(&self) -> bool {
        self.goes == Goes::Away
    }

    /// A code from the phone is what it waits for.
    pub fn wants_code(&self) -> bool {
        self.is_here() && self.fields() == [LoginField::Code]
    }

    /// The same screen in another language.
    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// Somebody has to sign in from the beginning. `why` is said to a person who
    /// did not go away by himself; it may be empty.
    pub fn comes(&mut self, why: &str, cx: &mut Cx<LoginMsg>) {
        self.face.comes_back();
        self.goes = Goes::Here;
        self.typed = Default::default();
        self.asks(Asks::Enter, cx);
        self.why = (!why.is_empty()).then(|| why.into());
    }

    /// The next thing that is wanted.
    pub fn asks(&mut self, asks: Asks, cx: &mut Cx<LoginMsg>) {
        self.asks = asks;
        (self.waits, self.by_hand) = (false, false);
        (self.wrong, self.trouble, self.why) = (None, None, None);
        // What was typed for the step before is of no use here.
        for field in [LoginField::New, LoginField::Again, LoginField::Code] {
            self.typed[field as usize].clear();
        }
        if self.asks == Asks::Change {
            self.typed[LoginField::Password as usize].clear();
        }
        if let Some(first) = self.fields().first() {
            cx.focus(first.key());
        }
    }

    /// They are not let in, and this is why.
    pub fn refuse(&mut self, why: &str, cx: &mut Cx<LoginMsg>) {
        (self.waits, self.trouble, self.why) = (false, Some(why.into()), None);
        self.face.shakes();
        // A code works once or not at all; a password can be mended.
        if self.fields().last() == Some(&LoginField::Code) {
            self.typed[LoginField::Code as usize].clear();
            cx.focus(LoginField::Code.key());
        }
    }

    /// They are in: through the eye, and what is behind comes nearer.
    pub fn let_in(&mut self, cx: &mut Cx<LoginMsg>) {
        self.goes = Goes::In;
        self.face.leaves();
        self.typed = Default::default();
        self.turn += 1;
        cx.after(LEAVES_MS, LoginMsg::Gone(self.turn));
    }

    fn fields(&self) -> &'static [LoginField] {
        match self.asks {
            Asks::Enter => &[LoginField::Name, LoginField::Password],
            Asks::Change => &[LoginField::Password, LoginField::New, LoginField::Again],
            Asks::Phone { .. } | Asks::Code => &[LoginField::Code],
            Asks::Keep(_) => &[],
        }
    }

    fn says(&self, field: LoginField) -> &str {
        &self.typed[field as usize]
    }

    fn send(&mut self, cx: &mut Cx<LoginMsg>) {
        if self.waits || self.goes != Goes::Here {
            return;
        }
        self.typed[LoginField::Name as usize] = self.says(LoginField::Name).trim().to_owned();
        self.typed[LoginField::Code as usize] = self.says(LoginField::Code).trim().to_owned();
        if let Some(empty) = self.fields().iter().find(|field| self.says(**field).is_empty()) {
            self.wrong = Some(*empty);
            cx.focus(empty.key());
            return;
        }
        let said = |own: &Login, name: &str, field: LoginField| (Str::from(name), Value::Text(own.says(field).into()));
        match self.asks {
            Asks::Enter => cx.emit("enter", vec![said(self, "name", LoginField::Name), said(self, "password", LoginField::Password)]),
            Asks::Change => {
                let [_, now, new, again, _] = &self.typed;
                if new != again || new == now || new.chars().count() < SHORTEST {
                    self.wrong = Some(if new != again { LoginField::Again } else { LoginField::New });
                    self.trouble = Some(self.locale.t("login.change.wrong").into());
                    return;
                }
                cx.emit("change", vec![said(self, "name", LoginField::Name), said(self, "now", LoginField::Password), said(self, "new", LoginField::New)]);
            }
            Asks::Phone { .. } | Asks::Code => cx.emit("code", vec![said(self, "code", LoginField::Code)]),
            Asks::Keep(_) => return,
        }
        (self.waits, self.wrong, self.trouble) = (true, None, None);
    }

    // ---- view -----------------------------------------------------------------

    fn field(&self, field: LoginField) -> Node<LoginMsg> {
        let changes = self.asks == Asks::Change;
        let (label, fills) = match field {
            LoginField::Name => ("login.name", "username"),
            LoginField::Password if changes => ("login.change.now", "current-password"),
            LoginField::Password => ("login.password", "current-password"),
            LoginField::New => ("login.change.new", "new-password"),
            LoginField::Again => ("login.change.again", "new-password"),
            LoginField::Code => ("login.code", "one-time-code"),
        };
        let label = self.locale.t(label);
        let hidden = matches!(field, LoginField::Password | LoginField::New | LoginField::Again);
        let wrong = self.wrong == Some(field);
        boxed(if wrong { "tv-login__row is-wrong" } else { "tv-login__row" })
            .child(text("tv-login__label", label).attr("aria-hidden", "true"))
            .child(
                Node::new(Kind::Field, "tv-login__input")
                    .key(field.key())
                    .attr("name", field.key())
                    .attr("type", if hidden { "password" } else { "text" })
                    .attr("autocomplete", fills)
                    .attr("autocapitalize", "off")
                    .attr("autocorrect", "off")
                    .attr("aria-label", label)
                    .attr("value", self.says(field))
                    .attr_if(wrong, "aria-invalid", "true")
                    // One presses this many times on a phone; letters come after it.
                    .attr_if(field == LoginField::Code, "inputmode", "text")
                    .on(On::Input, move |event| Some(LoginMsg::Type(field, event.text.clone()))),
            )
            .maybe((field == LoginField::Code && self.asks == Asks::Code).then(|| text("tv-login__hint", self.locale.t("login.code.spare"))))
    }

    fn language(&self) -> Node<LoginMsg> {
        let (_, flag, name) = LANGUAGES.iter().find(|(code, ..)| *code == self.locale.language).unwrap_or(&LANGUAGES[0]);
        Node::new(Kind::Button, "tv-login__input tv-login__lang")
            .key("language")
            .attr("aria-label", format!("{}: {name}", self.locale.t("account.language")))
            .attr("aria-haspopup", "menu")
            .attr("aria-expanded", if self.picks { "true" } else { "false" })
            .child(text("", format!("{flag} {name}")))
            .child(icon("chevron-down"))
            .sends(On::Press, LoginMsg::Pick(!self.picks))
    }

    fn languages(&self) -> Option<Node<LoginMsg>> {
        self.picks.then(|| {
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("languages")
                .leaves(120)
                .attr("anchor", "language")
                .attr("fit", "anchor")
                .attr("role", "menu")
                .attr("aria-label", self.locale.t("account.language"))
                .sends(On::Dismiss, LoginMsg::Pick(false))
                .all(LANGUAGES.iter().map(|(code, flag, name)| {
                    let on = *code == self.locale.language;
                    parts::item(None, format!("{flag} {name}"), if on { "is-on" } else { "" }).key(*code).maybe(on.then(|| icon("check"))).sends(On::Press, LoginMsg::Speak((*code).into()))
                }))
        })
    }

    fn form(&self) -> Node<LoginMsg> {
        let t = |key| self.locale.t(key);
        let does = t(if self.asks == Asks::Change { "login.change" } else { "login.enter" });
        let does = if self.waits { format!("{does}…") } else { does.to_owned() };
        let words = |class: &'static str, key| text(class, t(key));
        let form = Node::new(Kind::Form, "tv-login__form").on(On::Send, |_| Some(LoginMsg::Send));
        let form = match &self.asks {
            Asks::Enter | Asks::Keep(_) => form,
            Asks::Change => form.child(words("tv-login__about", "login.change.about")),
            Asks::Phone { address, secret } => form.child(words("tv-login__title", "login.phone.title")).child(words("tv-login__about", "login.phone.why")).child(by_phone(&self.locale, address, secret, self.by_hand, LoginMsg::ByHand)),
            Asks::Code => form.child(words("tv-login__title", "login.code.title")).child(words("tv-login__about", "login.code.about")),
        };
        form.all(self.fields().iter().map(|field| self.field(*field)))
            .child(Button::new(does).weight(Weight::Main).off(self.waits).submits().key("send"))
            .maybe((self.asks != Asks::Enter).then(|| Button::new(t("login.back")).weight(Weight::Quiet).sends(LoginMsg::Back).key("back")))
            .maybe(self.trouble.as_ref().map(|says| text("tv-login__trouble", says.clone()).attr("role", "alert")))
            .maybe(self.why.as_ref().map(|says| text("tv-login__why", says.clone()).attr("role", "status")))
    }

    fn keep(&self, codes: &[Str]) -> Node<LoginMsg> {
        let t = |key| self.locale.t(key);
        boxed("tv-login__form")
            .child(text("tv-login__title", t("login.keep.title")))
            .child(text("tv-login__about", t("login.keep.about")))
            .child(spare_codes(&self.locale, codes, LoginMsg::Save, LoginMsg::Copy))
            .child(Button::new(t("login.keep.done")).weight(Weight::Main).sends(LoginMsg::Kept))
    }

    fn card(&self) -> Node<LoginMsg> {
        let brand = boxed("tv-login__brand")
            .child(Node::new(Kind::Picture, "tv-login__logo").attr("src", self.logo.clone()).attr("alt", ""))
            .child(text("tv-login__product", "TentaFlow"))
            .child(text("tv-login__tagline", self.locale.t("login.about")));
        let card = boxed("tv-login__card").child(brand);
        match &self.asks {
            Asks::Keep(codes) => card.child(self.keep(codes)),
            // In the middle of signing in nobody changes the language.
            asks => card.maybe(matches!(asks, Asks::Enter | Asks::Change).then(|| self.language())).child(self.form()),
        }
    }

    fn door(&self) -> Node<LoginMsg> {
        let class = match self.goes {
            Goes::Here => "tv-login",
            Goes::In => "tv-login is-open",
            Goes::Away => return boxed("tv-login is-away"),
        };
        boxed(class)
            .child(Node::new(Kind::Scene, "tv-login__face").key("face").attr("aria-hidden", "true").place(Place::Scene(Shown(self.face.clone()))))
            .child(boxed("tv-login__room").key("room").attr_if(self.goes == Goes::In, "inert", "").child(self.card()))
            .maybe(self.languages())
    }

    /// The door, and the place behind it.
    fn wall<M: 'static>(&self, door: Node<M>, screen: Node<M>) -> Node<M> {
        let class = match self.goes {
            Goes::Here => "tv-behind is-shut",
            Goes::In => "tv-behind is-coming",
            Goes::Away => "tv-behind",
        };
        boxed("tv-entry").child(boxed(class).key("behind").attr_if(self.goes != Goes::Away, "inert", "").child(screen)).child(door.key("door"))
    }
}

impl Nested<Login> {
    /// The sign-in before the screen it lets people into. The screen may be there
    /// before anybody is let in; it is seen from the moment they are.
    pub fn before<M: 'static>(&self, wrap: impl Fn(LoginMsg) -> M + 'static, screen: Node<M>) -> Node<M> {
        self.wall(self.shell(Login::door, wrap), screen)
    }
}

impl Control for Login {
    type Msg = LoginMsg;

    /// Without a screen of its own the owner fills the slot `screen`.
    fn view(&self) -> Node<LoginMsg> {
        self.wall(self.door(), Node::new(Kind::Host, "tv-screen").key("screen").attr("slot", "screen"))
    }

    fn update(&mut self, message: LoginMsg, cx: &mut Cx<LoginMsg>) {
        match message {
            LoginMsg::Type(field, says) => {
                self.typed[field as usize] = says;
                if self.wrong == Some(field) {
                    self.wrong = None;
                }
            }
            LoginMsg::Send => self.send(cx),
            LoginMsg::Back => {
                self.comes("", cx);
                cx.emit("back", Vec::new());
            }
            LoginMsg::Pick(open) => self.picks = open,
            LoginMsg::Speak(code) => {
                self.picks = false;
                if *code != *self.locale.language {
                    cx.emit("language", vec![("code".into(), Value::Text(code))]);
                }
            }
            LoginMsg::ByHand(open) => self.by_hand = open,
            LoginMsg::Copy | LoginMsg::Save => {
                if let Asks::Keep(codes) = &self.asks {
                    keep_codes(&self.locale, codes, matches!(message, LoginMsg::Save), cx);
                }
            }
            LoginMsg::Kept => cx.emit("kept", Vec::new()),
            LoginMsg::Gone(turn) => {
                if turn == self.turn && self.goes == Goes::In {
                    self.goes = Goes::Away;
                    self.face.comes_back();
                }
            }
        }
    }
}
