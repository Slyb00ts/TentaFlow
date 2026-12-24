// =============================================================================
// File: tentaflow-view/src/wizard.rs
// Purpose: A new thing made in steps. The steps share one form over the fields of
//          a source; the last one shows everything again and saves it.
// =============================================================================

use std::rc::Rc;

use crate::data::{Answer, Change, Id, Reply, Source, Ticket, Value};
use crate::form::{Form, FormMsg};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};
use crate::windows::{Size, Window};
use crate::Tone;

#[derive(Clone, Debug)]
pub struct Step {
    /// One word over the line of steps.
    pub label: Str,
    /// The question of the step.
    pub title: Str,
    pub about: Str,
    pub fields: Rc<[Str]>,
    /// Name of a place the owner fills in under the fields.
    pub slot: Option<Str>,
}

impl Step {
    pub fn new(label: &str, title: &str, fields: &[&str]) -> Step {
        Step { label: label.into(), title: title.into(), about: "".into(), fields: fields.iter().map(|field| Str::from(*field)).collect(), slot: None }
    }

    pub fn about(mut self, about: &str) -> Step {
        self.about = about.into();
        self
    }

    pub fn slot(mut self, slot: &str) -> Step {
        self.slot = Some(slot.into());
        self
    }
}

#[derive(Clone, Debug)]
pub enum WizardMsg {
    Form(FormMsg),
    Next,
    /// To a step that was already seen.
    To(usize),
    Close,
    Data(Ticket, Answer),
}

pub struct Wizard {
    source: Rc<dyn Source>,
    locale: Locale,
    title: Str,
    icon: Option<&'static str>,
    /// What the last button does: `Utwórz`.
    does: Str,
    steps: Vec<Step>,
    at: usize,
    /// The last move went back, so the step comes from the other side.
    back: bool,
    form: Form,
    parent: Option<Id>,
    waits: Option<Ticket>,
    refused: Option<Str>,
    windowed: bool,
    over: bool,
}

impl Wizard {
    pub fn new(source: Rc<dyn Source>, title: &str, does: &str, steps: Vec<Step>, locale: Locale) -> Wizard {
        let form = Form::new("wizard", source.fields(), locale.clone());
        Wizard {
            source,
            locale,
            title: title.into(),
            icon: None,
            does: does.into(),
            steps,
            at: 0,
            back: false,
            form,
            parent: None,
            waits: None,
            refused: None,
            windowed: true,
            over: false,
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Wizard {
        self.icon = Some(icon);
        self
    }

    /// Stands on the screen instead of over it.
    pub fn on_page(mut self) -> Wizard {
        self.windowed = false;
        self
    }

    pub fn under(mut self, parent: Id) -> Wizard {
        self.parent = Some(parent);
        self
    }

    pub fn with(mut self, field: &str, value: Value) -> Wizard {
        self.form = self.form.with(field, value);
        self
    }

    pub fn at_step(mut self, at: usize) -> Wizard {
        self.at = at.min(self.steps.len() - 1);
        self
    }

    /// Closed or done; the owner takes it off the screen.
    pub fn is_over(&self) -> bool {
        self.over
    }

    fn is_last(&self) -> bool {
        self.at + 1 == self.steps.len()
    }

    /// The first of the wanted fields, to type right away.
    fn begin(&self, cx: &mut Cx<WizardMsg>) {
        if let Some(field) = self.steps[self.at].fields.first() {
            cx.focus(self.form.key(field));
        }
    }

    fn next(&mut self, cx: &mut Cx<WizardMsg>) {
        self.refused = None;
        let fields = self.steps[self.at].fields.clone();
        if self.form.read(Some(&fields), cx).is_none() {
            return;
        }
        if !self.is_last() {
            self.at += 1;
            self.back = false;
            self.begin(cx);
            cx.emit("step", vec![("at".into(), Value::Number(self.at as f64))]);
            return;
        }
        let all: Vec<Str> = self.steps.iter().flat_map(|step| step.fields.iter().cloned()).collect();
        let Some(values) = self.form.read(Some(&all), cx) else { return };
        let ticket = Ticket(self.waits.map_or(1, |ticket| ticket.0 + 1));
        match self.source.apply(&Change::Add { parent: self.parent.clone(), values }, ticket) {
            Reply::Now(Ok(rows)) => self.saved(rows.first().map(|row| row.id.clone()), cx),
            Reply::Now(Err(says)) => self.refused = Some(self.locale.refused(None, &says)),
            Reply::Later => self.waits = Some(ticket),
        }
    }

    fn saved(&mut self, id: Option<Id>, cx: &mut Cx<WizardMsg>) {
        self.waits = None;
        self.over = true;
        cx.emit("done", vec![("id".into(), id.map_or(Value::Missing, |id| Value::Text(id.to_string().into())))]);
    }

    fn line(&self) -> Node<WizardMsg> {
        let many = self.steps.len();
        let steps = self.steps.iter().enumerate().map(|(at, step)| {
            let class = match at.cmp(&self.at) {
                std::cmp::Ordering::Less => "tv-step is-done",
                std::cmp::Ordering::Equal => "tv-step is-now",
                std::cmp::Ordering::Greater => "tv-step",
            };
            let sign = if at < self.at { boxed("tv-step__sign").child(icon("check")) } else { text("tv-step__sign", (at + 1).to_string()) };
            let node = Node::new(Kind::Button, class).attr_if(at == self.at, "aria-current", "step").child(sign).child(text("tv-step__label", step.label.clone()));
            // Only what was filled in can be gone back to.
            if at < self.at && self.waits.is_none() { node.sends(On::Press, WizardMsg::To(at)) } else { node.attr("tabindex", "-1") }
        });
        boxed("tv-steps")
            .child(text("tv-steps__says", self.locale.with("step", &[&(self.at + 1).to_string(), &many.to_string()])))
            .all(steps)
    }

    fn body(&self) -> Node<WizardMsg> {
        let step = &self.steps[self.at];
        let mut body = boxed(if self.back { "tv-wizard__step is-back" } else { "tv-wizard__step" })
            .key(self.at as u64)
            .child(text("tv-wizard__title", step.title.clone()))
            .maybe((!step.about.is_empty()).then(|| text("tv-wizard__about", step.about.clone())));
        if step.fields.is_empty() && self.is_last() {
            body = body.child(self.form.summary(None).map(WizardMsg::Form));
        } else {
            body = body.child(self.form.view(Some(&step.fields)).map(WizardMsg::Form));
        }
        body.maybe(step.slot.clone().map(|slot| Node::new(Kind::Host, "tv-wizard__own").attr("slot", slot)))
            .maybe(self.refused.clone().map(|says| parts::note(Tone::Bad, says, "".into(), None)))
    }

    fn foot(&self) -> [Node<WizardMsg>; 3] {
        let t = |key| self.locale.t(key);
        let waits = self.waits.is_some();
        let next = if self.is_last() {
            Button::new(self.does.clone()).busy(waits)
        } else {
            Button::new(t("next")).after("chevron-right")
        };
        [
            if self.windowed { Button::new(t("cancel")).weight(Weight::Quiet).sends(WizardMsg::Close) } else { boxed("") },
            boxed("tv-space").maybe((self.at > 0).then(|| Button::new(t("back")).icon("chevron-left").off(waits).sends(WizardMsg::To(self.at - 1)))),
            next.weight(Weight::Main).sends(WizardMsg::Next),
        ]
    }
}

impl Control for Wizard {
    type Msg = WizardMsg;

    fn view(&self) -> Node<WizardMsg> {
        if self.over {
            return boxed("");
        }
        if self.windowed {
            return Window::new("wizard", self.title.clone())
                .icon(self.icon.unwrap_or("plus"))
                .size(Size::Plain)
                .child(self.line())
                .child(self.body())
                .foot(self.foot())
                .keeps(self.form.touched())
                .enter(WizardMsg::Next)
                .node(&self.locale, WizardMsg::Close);
        }
        boxed("tv-wizard is-page").child(self.line()).child(self.body()).child(boxed("tv-window__foot").all(self.foot()))
    }

    fn update(&mut self, message: WizardMsg, cx: &mut Cx<WizardMsg>) {
        match message {
            WizardMsg::Form(message) => cx.inside(WizardMsg::Form, |cx| self.form.update(message, cx)),
            WizardMsg::Next if self.waits.is_none() => self.next(cx),
            WizardMsg::To(at) if at < self.at && self.waits.is_none() => {
                self.at = at;
                self.back = true;
                self.refused = None;
                self.begin(cx);
            }
            WizardMsg::Close => {
                self.over = true;
                cx.emit("close", Vec::new());
            }
            WizardMsg::Data(ticket, answer) if self.waits == Some(ticket) => match answer {
                Answer::Saved(rows) => self.saved(rows.first().map(|row| row.id.clone()), cx),
                Answer::Refused(says) => {
                    self.waits = None;
                    self.refused = Some(self.locale.refused(None, &says));
                }
                _ => {}
            },
            _ => cx.draw = false,
        }
    }
}
