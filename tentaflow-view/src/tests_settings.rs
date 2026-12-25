// =============================================================================
// File: tentaflow-view/src/tests_settings.rs
// Purpose: A screen of settings through what stands on it: the list of sections,
//          looking for a setting, and what was changed and not saved.
// =============================================================================

use crate::data::{Field, FieldKind, Tone, Value};
use crate::form::{Form, FormMsg};
use crate::head::Head;
use crate::node::boxed;
use crate::paper::Desk;
use crate::run::{Control, Cx, Nested};
use crate::settings::{saves, Section, Sections, SectionsMsg};
use crate::{Locale, Node, Str};

#[derive(Clone, Debug)]
enum Msg {
    Sections(SectionsMsg),
    Form(FormMsg),
    Drop,
    Save,
}

struct Screen {
    locale: Locale,
    sections: Nested<Sections>,
    now: Form,
    saved: Form,
    /// What the list told, with the setting when one was looked for.
    told: Vec<String>,
}

fn screen(id: Option<&str>) -> Desk<Screen> {
    let locale = Locale::new("pl");
    let fields = vec![Field::new("idle", "Wyloguj po bezczynności", FieldKind::Number { decimals: 0, unit: "min".into() }).about("Rozmowa się nie liczy."), Field::new("code", "Kod z telefonu", FieldKind::Bool)];
    let form = Form::new("signin", fields.into(), locale.clone()).with("idle", Value::Number(30.0)).with("code", Value::Bool(false));
    let mut systems = Section::new("systems", "Systemy zewnętrzne", "link");
    (systems.tone, systems.says) = (Tone::Bad, "1 z 5 nie odpowiada".into());
    let groups = vec![
        ("Dostęp".into(), vec![Section::new("signin", "Logowanie", "lock").about("Na wszystkich serwerach").holds([("idle".into(), "Wyloguj po bezczynności".into()), ("code".into(), "Kod z telefonu".into())])]),
        ("Połączenia".into(), vec![systems]),
    ];
    let list = Sections::new(groups, locale.clone());
    Desk::new(Screen { sections: Nested::new("sections", if let Some(id) = id { list.at(id) } else { list }), now: form.clone(), saved: form, told: Vec::new(), locale })
}

impl Screen {
    fn changed(&self) -> Vec<Str> {
        self.now.changes(&self.saved).map(|field| field.label.clone()).collect()
    }
}

impl Control for Screen {
    type Msg = Msg;

    fn view(&self) -> Node<Msg> {
        let form = self.now.lines(None).map(Msg::Form);
        self.sections.page(Msg::Sections, Head::new("Ustawienia"), [boxed("inside").child(form)], saves(&self.locale, &self.changed(), None, false, Msg::Drop, Msg::Save))
    }

    fn update(&mut self, message: Msg, cx: &mut Cx<Msg>) {
        match message {
            Msg::Sections(message) => {
                for (name, data) in self.sections.update(message, cx, Msg::Sections) {
                    self.told.push(std::iter::once(name).chain(data.iter().filter_map(|(_, value)| value.text())).collect::<Vec<_>>().join(" "));
                }
            }
            Msg::Form(message) => cx.inside(Msg::Form, |cx| self.now.update(message, cx)),
            Msg::Drop => self.now = self.saved.clone(),
            Msg::Save => self.saved = self.now.clone(),
        }
        let changed = !self.changed().is_empty();
        if let Some(section) = self.sections.section("signin") {
            section.changed = changed;
        }
    }
}

fn idle(form: &Form) -> Option<Value> {
    form.value(form.field("idle")?).ok()
}

#[test]
fn the_list_says_how_every_section_is_and_one_stands_beside_it() {
    let mut desk = screen(None);
    assert_eq!(desk.words("tv-set__name"), ["Logowanie", "Systemy zewnętrzne"]);
    assert_eq!(desk.words("tv-set__says"), ["1 z 5 nie odpowiada"]);
    // Nothing was opened: a phone shows the list, a computer the first one too.
    assert!(!desk.paper.has(desk.paper.having("tv-set")[0], "is-chosen"));
    assert_eq!(desk.words("tv-set__title"), ["Logowanie"]);
    desk.press(desk.paper.having("tv-set__one")[1]);
    assert_eq!(desk.words("tv-set__title"), ["Systemy zewnętrzne"]);
    assert!(desk.paper.has(desk.paper.having("tv-set")[0], "is-chosen"));
    assert_eq!(desk.control.told, ["go systems"]);
    desk.send(Msg::Sections(SectionsMsg::Back));
    assert!(!desk.paper.has(desk.paper.having("tv-set")[0], "is-chosen"));
}

#[test]
fn a_setting_is_found_by_its_name_without_accents() {
    let mut desk = screen(Some("systems"));
    desk.send(Msg::Sections(SectionsMsg::Search("bezczynnosci".into())));
    assert_eq!(desk.words("tv-set__name"), ["Wyloguj po bezczynności"]);
    assert_eq!(desk.words("tv-set__says"), ["Logowanie"]);
    desk.press(desk.paper.having("tv-set__one")[0]);
    assert_eq!((desk.control.told.as_slice(), desk.words("tv-set__title")), (["go signin idle".to_owned()].as_slice(), vec!["Logowanie".to_owned()]));
    assert_eq!(desk.words("tv-set__name").len(), 2);
    desk.send(Msg::Sections(SectionsMsg::Search("xyz".into())));
    assert_eq!((desk.words("tv-set__name").len(), desk.words("tv-set__none").len()), (0, 1));
}

#[test]
fn a_page_inside_a_section_leads_back_to_it() {
    let mut desk = screen(Some("systems"));
    desk.change(|screen| screen.sections.section("systems").unwrap().deeper = Some("Laboratorium".into()));
    assert_eq!((desk.words("tv-set__title"), desk.words("tv-hint")[0].as_str()), (vec!["Laboratorium".to_owned()], "Systemy zewnętrzne"));
    let head = desk.paper.having("is-deeper")[0];
    let back = desk.paper.inside(head).into_iter().find(|id| desk.paper.has(*id, "tv-btn")).unwrap();
    desk.press(back);
    assert_eq!(desk.control.told, ["up systems"]);
}

#[test]
fn one_bar_holds_every_change_until_it_is_saved_or_dropped() {
    let mut desk = screen(None);
    assert_eq!((desk.paper.having("tv-saves").len(), desk.paper.having("tv-set__dot").len()), (0, 0));
    desk.send(Msg::Form(FormMsg::Put { field: "code".into(), value: Value::Bool(true) }));
    assert_eq!((desk.words("tv-saves__title"), desk.words("tv-saves__says")), (vec!["1 niezapisana zmiana".to_owned()], vec!["Kod z telefonu".to_owned()]));
    assert_eq!(desk.paper.having("tv-set__dot").len(), 1);
    // Set back by hand it is not a change any more.
    desk.send(Msg::Form(FormMsg::Put { field: "code".into(), value: Value::Bool(false) }));
    assert_eq!(desk.control.changed().len(), 0);
    desk.send(Msg::Form(FormMsg::Type { field: "idle".into(), text: "15".into() }));
    desk.send(Msg::Form(FormMsg::Put { field: "code".into(), value: Value::Bool(true) }));
    assert_eq!(desk.words("tv-saves__title"), ["2 niezapisane zmiany"]);
    desk.send(Msg::Drop);
    assert_eq!((desk.control.changed().len(), idle(&desk.control.now)), (0, Some(Value::Number(30.0))));
    desk.send(Msg::Form(FormMsg::Type { field: "idle".into(), text: "15".into() }));
    desk.send(Msg::Save);
    assert_eq!((desk.control.changed().len(), idle(&desk.control.saved)), (0, Some(Value::Number(15.0))));
}
