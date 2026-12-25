// =============================================================================
// File: tentaflow-view/src/run.rs
// Purpose: What a control is, and what it may ask of the place it lives in.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use crate::data::Value;
use crate::node::{Key, Look, Node, Str};
use crate::toasts::Say;

pub trait Control {
    type Msg: 'static;

    fn view(&self) -> Node<Self::Msg>;
    fn update(&mut self, message: Self::Msg, cx: &mut Cx<Self::Msg>);
}

pub enum Effect<M> {
    /// Puts the keyboard into the node with this key; `select` marks its text.
    Focus { key: Key, select: bool },
    /// Moves what the node shows. `None` leaves that direction alone.
    Scroll { key: Key, x: Option<f64>, y: Option<f64> },
    /// Brings the node into sight, if some of it is not.
    Reveal(Key),
    /// What scrolls begins with this one now.
    Begin { list: Key, with: Key },
    /// Tells the owner of the control that something happened.
    Emit { name: &'static str, data: Vec<(Str, Value)> },
    /// The message comes back after this time.
    After { ms: u32, message: M },
    Copy(String),
    /// A file for the person to keep.
    Save { name: String, text: String },
    /// What was marked, for the clipboard: as it is, for other programs, and with
    /// all of its structure for this one.
    Clip { text: String, html: String, marks: String },
    /// Short news for the person, wherever the place around shows it.
    Say(Say<M>),
    /// Nobody will ask for the file with this ticket again.
    Forget(u32),
    /// Opens the window for files of the node with this key (`On::Files`).
    Choose(Key),
    /// Something that takes time; see `Cx::run`.
    Work(Work<M>),
}

/// Work that takes time: a question to the server, an answer that comes in
/// pieces, a microphone.
pub struct Work<M> {
    begin: Box<dyn FnOnce(Tell<M>) -> Pin<Box<dyn Future<Output = ()>>>>,
    life: Rc<Life>,
}

/// How the work says what came of it. The screen may be gone by then: what is
/// told after the end of the work goes nowhere.
pub struct Tell<M>(Rc<dyn Fn(M)>);

impl<M> Clone for Tell<M> {
    fn clone(&self) -> Self {
        Tell(self.0.clone())
    }
}

impl<M: 'static> Tell<M> {
    pub fn say(&self, message: M) {
        (self.0)(message);
    }

    pub fn map<I: 'static>(self, wrap: impl Fn(I) -> M + 'static) -> Tell<I> {
        Tell(Rc::new(move |message| (self.0)(wrap(message))))
    }
}

#[derive(Default)]
struct Life {
    over: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

/// Work that goes on. Whoever began it holds this: when it is dropped, with the
/// screen or for something newer, the work ends where it is.
#[must_use = "the work ends when this is dropped; `keep` lets it go to its own end"]
pub struct Task {
    life: Option<Rc<Life>>,
}

impl Task {
    /// Nobody will stop it.
    pub fn keep(mut self) {
        self.life = None;
    }

    pub fn is_over(&self) -> bool {
        self.life.as_ref().is_some_and(|life| life.over.get())
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        let Some(life) = self.life.take() else { return };
        life.over.set(true);
        // Whoever runs the work looks at it once more, and lets go of what it holds.
        let waker = life.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<M: 'static> Work<M> {
    /// For the surface: the work, to be run where the surface runs such things.
    pub fn begin(self, tell: impl Fn(M) + 'static) -> impl Future<Output = ()> {
        let life = self.life.clone();
        let tell = Tell(Rc::new(move |message| {
            if !life.over.get() {
                tell(message);
            }
        }));
        Running { work: Some((self.begin)(tell)), life: self.life }
    }

    pub fn map<T: 'static>(self, wrap: impl Fn(M) -> T + 'static) -> Work<T> {
        let begin = self.begin;
        Work { begin: Box::new(move |tell| begin(tell.map(wrap))), life: self.life }
    }
}

struct Running {
    work: Option<Pin<Box<dyn Future<Output = ()>>>>,
    life: Rc<Life>,
}

impl Future for Running {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if !self.life.over.get() {
            *self.life.waker.borrow_mut() = Some(cx.waker().clone());
            if self.work.as_mut().is_some_and(|work| work.as_mut().poll(cx).is_pending()) && !self.life.over.get() {
                return Poll::Pending;
            }
        }
        self.work = None;
        self.life.over.set(true);
        Poll::Ready(())
    }
}

/// A control that lives inside another one, under a name of its own.
#[derive(Clone)]
///
/// It is read and changed as if it were the control. Until something changes it,
/// it is not drawn again.
pub struct Nested<C: Control> {
    control: C,
    name: &'static str,
    look: Look<C::Msg>,
}

impl<C: Control> Deref for Nested<C> {
    type Target = C;

    fn deref(&self) -> &C {
        &self.control
    }
}

impl<C: Control> DerefMut for Nested<C> {
    fn deref_mut(&mut self) -> &mut C {
        self.look.touch();
        &mut self.control
    }
}

/// What a control told its owner: the name and the data.
pub type Told = (&'static str, Vec<(Str, Value)>);

/// Reads the data of what was told: `data.text("id")`. What is not there is
/// empty, because the one who tells and the one who reads are one program.
pub trait Given {
    fn given(&self, name: &str) -> &Value;

    fn text(&self, name: &str) -> &str {
        self.given(name).text().unwrap_or("")
    }

    fn number(&self, name: &str) -> f64 {
        self.given(name).number().unwrap_or(0.0)
    }

    fn is(&self, name: &str) -> bool {
        matches!(self.given(name), Value::Bool(true))
    }
}

impl Given for [(Str, Value)] {
    fn given(&self, name: &str) -> &Value {
        self.iter().find(|(own, _)| &**own == name).map_or(&Value::Missing, |(_, value)| value)
    }
}

impl<C: Control> Nested<C> {
    pub fn new(name: &'static str, control: C) -> Nested<C> {
        Nested { control, name, look: Look::default() }
    }

    /// The same control made into another one.
    pub fn with(self, change: impl FnOnce(C) -> C) -> Nested<C> {
        Nested::new(self.name, change(self.control))
    }

    pub fn view<M: 'static>(&self, wrap: impl Fn(C::Msg) -> M + 'static) -> Node<M> {
        self.look.of((), || self.control.view().named(self.name).still()).map(wrap)
    }

    /// What of it stands around something else, which the owner puts in.
    pub fn shell<M: 'static>(&self, shell: impl FnOnce(&C) -> Node<C::Msg>, wrap: impl Fn(C::Msg) -> M + 'static) -> Node<M> {
        self.look.of((), || shell(&self.control).named(self.name).each_still()).map(wrap)
    }

    /// What the control tells comes back here: its owner is the control around it.
    pub fn update<M: 'static>(&mut self, message: C::Msg, cx: &mut Cx<M>, wrap: impl Fn(C::Msg) -> M + 'static) -> Vec<Told> {
        self.change(cx, wrap, |control, cx| control.update(message, cx))
    }

    /// The same for something the owner does with the control itself.
    pub fn change<M: 'static>(&mut self, cx: &mut Cx<M>, wrap: impl Fn(C::Msg) -> M + 'static, does: impl FnOnce(&mut C, &mut Cx<C::Msg>)) -> Vec<Told> {
        let mut told = Vec::new();
        let before = cx.effects.len();
        cx.inside(wrap, |cx| {
            does(&mut self.control, cx);
            if cx.draw {
                self.look.touch();
            }
        });
        for effect in cx.effects.split_off(before) {
            let named = |key| match key {
                Key::Name(own) => Key::Name(format!("{}/{own}", self.name).into()),
                at => at,
            };
            cx.effects.push(match effect {
                Effect::Focus { key, select } => Effect::Focus { key: named(key), select },
                Effect::Scroll { key, x, y } => Effect::Scroll { key: named(key), x, y },
                Effect::Reveal(key) => Effect::Reveal(named(key)),
                Effect::Choose(key) => Effect::Choose(named(key)),
                Effect::Begin { list, with } => Effect::Begin { list: named(list), with: named(with) },
                Effect::Emit { name, data } => {
                    told.push((name, data));
                    continue;
                }
                other => other,
            });
        }
        told
    }
}

/// Collects what an `update` asks for; the surface carries it out after drawing.
pub struct Cx<M> {
    pub effects: Vec<Effect<M>>,
    /// Set to false by an update that changed nothing a person can see.
    pub draw: bool,
    /// Whether one of the controls inside has something new to show.
    inner: Option<bool>,
}

impl<M> Default for Cx<M> {
    fn default() -> Self {
        Cx {
            effects: Vec::new(),
            draw: true,
            inner: None,
        }
    }
}

impl<M: 'static> Cx<M> {
    pub fn focus(&mut self, key: impl Into<Key>) {
        self.effects.push(Effect::Focus {
            key: key.into(),
            select: false,
        });
    }

    /// Runs an update of a control that lives inside this one; what it asks for
    /// is asked for here, its messages wrapped.
    pub fn inside<I: 'static>(&mut self, wrap: impl Fn(I) -> M + 'static, update: impl FnOnce(&mut Cx<I>)) {
        let wrap = Rc::new(wrap);
        let mut inner = Cx::default();
        update(&mut inner);
        self.effects.extend(inner.effects.into_iter().map(|effect| match effect {
            Effect::Focus { key, select } => Effect::Focus { key, select },
            Effect::Scroll { key, x, y } => Effect::Scroll { key, x, y },
            Effect::Reveal(key) => Effect::Reveal(key),
            Effect::Choose(key) => Effect::Choose(key),
            Effect::Begin { list, with } => Effect::Begin { list, with },
            Effect::Emit { name, data } => Effect::Emit { name, data },
            Effect::After { ms, message } => Effect::After { ms, message: wrap(message) },
            Effect::Copy(text) => Effect::Copy(text),
            Effect::Save { name, text } => Effect::Save { name, text },
            Effect::Clip { text, html, marks } => Effect::Clip { text, html, marks },
            Effect::Say(say) => Effect::Say(say.map(&*wrap)),
            Effect::Work(work) => {
                let wrap = wrap.clone();
                Effect::Work(work.map(move |message| wrap(message)))
            }
            Effect::Forget(ticket) => Effect::Forget(ticket),
        }));
        self.draw = *self.inner.insert(inner.draw || self.inner == Some(true));
    }

    pub fn emit(&mut self, name: &'static str, data: Vec<(Str, Value)>) {
        self.effects.push(Effect::Emit { name, data });
    }

    /// Takes out what the controls inside told; whoever holds them answers it.
    pub fn told(&mut self) -> Vec<Told> {
        let mut told = Vec::new();
        for effect in std::mem::take(&mut self.effects) {
            match effect {
                Effect::Emit { name, data } => told.push((name, data)),
                other => self.effects.push(other),
            }
        }
        told
    }

    pub fn say(&mut self, say: Say<M>) {
        self.effects.push(Effect::Say(say));
    }

    pub fn after(&mut self, ms: u32, message: M) {
        self.effects.push(Effect::After { ms, message });
    }

    /// Begins something that takes time. It says what comes of it as often as it
    /// likes, and goes on as long as somebody holds the task:
    ///
    /// ```ignore
    /// self.answer = Some(cx.run(|tell| async move {
    ///     let mut answer = server.ask(question).await;
    ///     while let Some(piece) = answer.next().await {
    ///         tell.say(ChatMsg::Piece(piece));
    ///     }
    /// }));
    /// ```
    pub fn run<F: Future<Output = ()> + 'static>(&mut self, work: impl FnOnce(Tell<M>) -> F + 'static) -> Task {
        let life = Rc::new(Life::default());
        self.effects.push(Effect::Work(Work { begin: Box::new(move |tell| Box::pin(work(tell))), life: life.clone() }));
        Task { life: Some(life) }
    }

    /// The same for a question with one answer.
    pub fn ask(&mut self, question: impl Future<Output = M> + 'static) -> Task {
        self.run(|tell| async move { tell.say(question.await) })
    }
}
