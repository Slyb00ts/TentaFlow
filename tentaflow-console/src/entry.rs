// =============================================================================
// File: tentaflow-console/src/entry.rs
// Purpose: Who is at the program. It takes up the session that is kept, or asks
//          for the name and the password, for a new password when the old one was
//          only lent, and for the code from a phone. The owner puts its screens
//          behind it and gets `in` when somebody is let in (`me` says who),
//          `back` when it is known again that they still are, and with what
//          rights, `out` when the session is over, and `language`.
// =============================================================================

use std::rc::Rc;

use tentaflow_protocol::message_body::{AuthLoginRequest, AuthLoginResponse, AuthMeResponse, ProtocolErrorCode, SecondFactorSetup};
use tentaflow_view::login::{Asks, Login, LoginMsg};
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node, Str, Task};

use crate::asks::{ChangePassword, Me, Reads, Said, SignedIn};
use crate::link::{Ended, News, Refusal, Server};
use crate::place::Sound;
use crate::words::refused;

/// Under this name it is kept, for all windows, how many minutes nobody was at
/// the program when the session was ended for that; until somebody signs in.
pub const IDLE_END: &str = "tentaflow_idle_end";
const RESUME_AGAIN_MS: u32 = 2_000;

#[derive(Clone, Debug)]
pub enum EntryMsg {
    Login(LoginMsg),
    /// A name with a password, or with a code too, was answered.
    Answered(Result<SignedIn, Refusal>),
    /// The new password was not taken.
    Unchanged(Refusal),
    Who(Result<AuthMeResponse, Refusal>),
    Resume,
    News(News),
    /// The server says something by itself.
    Unasked(Said),
}

pub struct Entry {
    server: Server,
    locale: Locale,
    login: Nested<Login>,
    me: Option<Rc<AuthMeResponse>>,
    /// Who signs in now. The password is needed again with the code.
    name: String,
    password: String,
    /// Let in already, only looking at the codes to keep.
    granted: Option<AuthLoginResponse>,
    /// A session that was here when the program began: nobody is at the door.
    resumes: bool,
    /// The line was gone, and what changed meanwhile was told to nobody.
    missed: bool,
    /// After how many minutes without anybody the server ends a session.
    idle: usize,
    work: Option<Task>,
    listens: Option<[Task; 2]>,
}

impl Entry {
    pub fn new(server: Server, logo: &str, locale: Locale) -> Entry {
        let resumes = server.has_session();
        let login = Login::new(logo, server.place().random() as u64, locale.clone());
        let login = Nested::new("login", if resumes { login.away() } else { login });
        Entry { server, locale, login, me: None, name: String::new(), password: String::new(), granted: None, resumes, missed: false, idle: 0, work: None, listens: None }
    }

    /// Who was let in.
    pub fn me(&self) -> Option<&Rc<AuthMeResponse>> {
        self.me.as_ref()
    }

    /// Nothing of the door is on the screen any more.
    pub fn is_away(&self) -> bool {
        self.login.is_away()
    }

    /// Takes up the session that is kept, or waits at the door. Said once, when
    /// the screen is there.
    pub fn begin(&mut self, cx: &mut Cx<EntryMsg>) {
        let mut news = self.server.news();
        let mut unasked = self.server.unasked();
        self.listens = Some([
            cx.run(|tell| async move {
                while let Ok(news) = news.recv().await {
                    tell.say(EntryMsg::News(news));
                }
            }),
            cx.run(|tell| async move {
                while let Ok(said) = unasked.recv().await {
                    tell.say(EntryMsg::Unasked(said));
                }
            }),
        ]);
        match self.resumes {
            true => self.who(cx),
            false => self.stands(cx),
        }
    }

    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale.clone();
        self.login.speaks(locale);
    }

    /// Signs out. The server has been told by whoever asked for it.
    pub fn leave(&mut self, cx: &mut Cx<EntryMsg>) {
        self.server.end_session();
        self.out(cx);
    }

    /// The session ends, because nobody is here.
    pub fn leaves_idle(&mut self, cx: &mut Cx<EntryMsg>) {
        self.remembers_idle();
        self.leave(cx);
    }

    /// So many minutes the server waits for somebody.
    pub fn idle(&mut self, minutes: usize) {
        self.idle = minutes;
    }

    /// The door says why the person is at it, in every window.
    fn remembers_idle(&self) {
        if self.idle > 0 {
            self.server.place().keep(IDLE_END, &self.idle.to_string());
        }
    }

    fn out(&mut self, cx: &mut Cx<EntryMsg>) {
        (self.me, self.granted, self.resumes, self.missed, self.work) = (None, None, false, false, None);
        self.stands(cx);
        cx.emit("out", Vec::new());
    }

    /// Somebody stands at the door.
    fn stands(&mut self, cx: &mut Cx<EntryMsg>) {
        self.password.clear();
        let minutes: usize = self.server.place().kept(IDLE_END).and_then(|says| says.parse().ok()).unwrap_or(0);
        let why = match minutes {
            0 => String::new(),
            minutes => self.locale.with("entry.idle", &[&self.locale.count("entry.idle.n", minutes)]),
        };
        self.change(cx, |login, cx| login.comes(&why, cx));
    }

    fn change(&mut self, cx: &mut Cx<EntryMsg>, does: impl FnOnce(&mut Login, &mut Cx<LoginMsg>)) {
        let told = self.login.change(cx, EntryMsg::Login, does);
        debug_assert!(told.is_empty(), "the door says nothing by itself");
    }

    fn who(&mut self, cx: &mut Cx<EntryMsg>) {
        let answer = self.server.ask(Me);
        self.work = Some(cx.ask(async move { EntryMsg::Who(answer.await) }));
    }

    /// Who it is was known before, and may be something else now.
    fn knows(&mut self, me: AuthMeResponse, cx: &mut Cx<EntryMsg>) {
        self.missed = false;
        let Some(was) = self.me.replace(Rc::new(me)) else { return };
        let same = self.me.as_ref().is_some_and(|me| (me.user_id, &me.role, &me.ready_role, &me.org_id) == (was.user_id, &was.role, &was.ready_role, &was.org_id));
        cx.draw = false;
        // Another role or another organization is another program.
        cx.emit(if same { "back" } else { "in" }, Vec::new());
    }

    fn signs_in(&mut self, code: Option<String>, cx: &mut Cx<EntryMsg>) {
        let answer = self.server.ask(AuthLoginRequest { username: self.name.clone(), password: self.password.clone(), code });
        self.work = Some(cx.ask(async move { EntryMsg::Answered(answer.await) }));
    }

    /// The session has begun; who it is comes from the server.
    fn granted(&mut self, granted: AuthLoginResponse, cx: &mut Cx<EntryMsg>) {
        self.password.clear();
        self.server.place().forget(IDLE_END);
        self.server.begin_session(&granted.jwt);
        self.who(cx);
    }

    fn refuse(&mut self, why: &str, cx: &mut Cx<EntryMsg>) {
        self.server.place().sounds(Sound::Refused);
        self.change(cx, |login, cx| login.refuse(why, cx));
    }

    /// Why the name and the password were not taken.
    fn refusal(&self, why: &Refusal, changes: bool) -> String {
        let key = match why.reason() {
            "wrong_code" => "entry.code.wrong",
            "used_code" => "entry.code.used",
            "too_many_codes" => "entry.code.many",
            "setup_over" => "entry.code.over",
            _ if why.is(ProtocolErrorCode::RateLimited) => "entry.many",
            _ if !why.is(ProtocolErrorCode::AuthRequired) => return refused(&self.locale, why),
            _ if why.says.contains("disabled") => "entry.off",
            _ if changes => "entry.wrong.now",
            _ => "entry.wrong",
        };
        self.locale.t(key).into()
    }

    fn asks_code(&mut self, setup: Option<SecondFactorSetup>, cx: &mut Cx<EntryMsg>) {
        // Asked again with a new phone: the picture was on the screen for too long.
        let again = setup.is_some() && self.login.wants_code();
        let asks = match setup {
            Some(setup) => Asks::Phone { address: setup.address.into(), secret: setup.secret.into() },
            None => Asks::Code,
        };
        let over = again.then(|| self.locale.t("entry.code.over"));
        self.change(cx, |login, cx| {
            login.asks(asks, cx);
            if let Some(over) = over {
                login.refuse(over, cx);
            }
        });
    }

    fn told(&mut self, name: &str, data: &[(Str, tentaflow_view::data::Value)], cx: &mut Cx<EntryMsg>) {
        match name {
            "enter" => {
                (self.name, self.password) = (data.text("name").into(), data.text("password").into());
                self.signs_in(None, cx);
            }
            "change" => {
                self.password = data.text("new").into();
                let changed = self.server.ask(ChangePassword { current_password: data.text("now").into(), new_password: self.password.clone() });
                let (server, name, password) = (self.server.clone(), self.name.clone(), self.password.clone());
                self.work = Some(cx.ask(async move {
                    if let Err(why) = changed.await {
                        return EntryMsg::Unchanged(why);
                    }
                    // The session was good for one thing only. With the new
                    // password the person signs in like anybody.
                    server.end_session();
                    EntryMsg::Answered(server.ask(AuthLoginRequest { username: name, password, code: None }).await)
                }));
            }
            "code" => self.signs_in(Some(data.text("code").into()), cx),
            "kept" => {
                if let Some(granted) = self.granted.take() {
                    self.granted(granted, cx);
                }
            }
            "back" => {
                (self.work, self.granted) = (None, None);
                self.password.clear();
                if self.server.has_session() {
                    self.server.end_session();
                }
            }
            "language" => cx.emit("language", data.to_vec()),
            _ => {}
        }
    }

    /// The screens of the program stand behind the door.
    pub fn before<M: 'static>(&self, wrap: impl Fn(EntryMsg) -> M + 'static, screen: Node<M>) -> Node<M> {
        self.login.before(move |message| wrap(EntryMsg::Login(message)), screen)
    }
}

impl Control for Entry {
    type Msg = EntryMsg;

    fn view(&self) -> Node<EntryMsg> {
        self.login.view(EntryMsg::Login)
    }

    fn update(&mut self, message: EntryMsg, cx: &mut Cx<EntryMsg>) {
        match message {
            EntryMsg::Login(message) => {
                for (name, data) in self.login.update(message, cx, EntryMsg::Login) {
                    self.told(name, &data, cx);
                }
            }
            EntryMsg::Answered(Ok(SignedIn::Code(setup))) => self.asks_code(setup, cx),
            EntryMsg::Answered(Ok(SignedIn::In(granted))) => match granted.recovery_codes.is_empty() {
                true => self.granted(granted, cx),
                false => {
                    let codes = granted.recovery_codes.iter().map(|code| code.as_str().into()).collect();
                    self.granted = Some(granted);
                    self.change(cx, |login, cx| login.asks(Asks::Keep(codes), cx));
                }
            },
            EntryMsg::Answered(Err(why)) => {
                let why = self.refusal(&why, false);
                self.refuse(&why, cx);
            }
            EntryMsg::Unchanged(why) => {
                let why = self.refusal(&why, true);
                self.refuse(&why, cx);
            }
            EntryMsg::Who(Ok(me)) if me.must_change_password => {
                if self.me.is_some() {
                    self.out(cx);
                }
                self.name = me.username;
                self.resumes = false;
                self.change(cx, |login, cx| {
                    if !login.is_here() {
                        login.comes("", cx);
                    }
                    login.asks(Asks::Change, cx);
                });
            }
            EntryMsg::Who(Ok(me)) if self.me.is_some() => self.knows(me, cx),
            EntryMsg::Who(Ok(me)) => {
                self.me = Some(Rc::new(me));
                if self.login.is_here() {
                    self.server.place().sounds(Sound::In);
                    self.change(cx, |login, cx| login.let_in(cx));
                }
                self.resumes = false;
                cx.emit("in", Vec::new());
            }
            EntryMsg::Who(Err(why)) => {
                // These speak of the account itself; anything else says nothing
                // about the session, only that nobody answered.
                let ends = [ProtocolErrorCode::AuthRequired, ProtocolErrorCode::PolicyDenied, ProtocolErrorCode::NotFound].iter().any(|code| why.is(*code));
                if ends {
                    match self.me.is_some() {
                        true => self.leave(cx),
                        false => {
                            self.server.end_session();
                            self.resumes = false;
                            self.stands(cx);
                        }
                    }
                } else if self.server.has_session() {
                    cx.after(RESUME_AGAIN_MS, EntryMsg::Resume);
                }
            }
            EntryMsg::Resume => {
                if (self.me.is_none() || self.missed) && self.server.has_session() {
                    self.who(cx);
                }
            }
            EntryMsg::News(News::Ended(how)) => {
                // The server ended it before this window did, as when the
                // computer slept.
                if how == Ended::Idle {
                    self.remembers_idle();
                }
                let here = self.server.has_session();
                self.out(cx);
                // Somebody else signed in in another window, and this one follows.
                if here {
                    self.resumes = true;
                    self.who(cx);
                }
            }
            EntryMsg::News(News::Away { .. }) => {
                self.missed = self.me.is_some();
                cx.draw = false;
            }
            EntryMsg::News(News::Here) if self.missed => {
                self.who(cx);
                cx.draw = false;
            }
            EntryMsg::News(_) => cx.draw = false,
            EntryMsg::Unasked(said) => {
                cx.draw = false;
                if self.me.is_some() && said.is("AuthMeResponseBody") {
                    if let Some(me) = AuthMeResponse::reads(said) {
                        self.knows(me, cx);
                    }
                }
            }
        }
    }
}
