// =============================================================================
// File: tentaflow-console/src/home.rs
// Purpose: The first screen: a greeting and every application of the person.
// =============================================================================

use std::rc::Rc;

use tentaflow_protocol::message_body::AuthMeResponse;
use tentaflow_view::apps::{Apps, AppsMsg};
use tentaflow_view::data::Value;
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node};

use crate::around::Asked;
use crate::asks::{AppList, Apps as WhichApps, Tasks};
use crate::link::Server;
use crate::menu::Menu;
use crate::screen::{Of, Screen};

#[derive(Clone)]
pub enum HomeMsg {
    Apps(AppsMsg),
    /// `None` when the server did not say.
    Given(Option<AppList>),
    Waits(u32),
}

pub struct Home {
    server: Server,
    locale: Locale,
    menu: Menu,
    apps: Nested<Apps>,
    asked: Asked,
}

impl Home {
    pub fn new(of: Of, logo: &str) -> Home {
        let own = of.me.display_name.split_whitespace().next().unwrap_or(&of.me.username);
        let apps = Apps::new(logo, own, Vec::new(), of.locale.clone());
        Home { apps: Nested::new("apps", apps), menu: Menu::new(of.me, None), asked: Asked::default(), server: of.server, locale: of.locale }
    }

    fn asks(&mut self, cx: &mut Cx<HomeMsg>) {
        cx.draw = false;
        self.asked.ask("apps", &self.server, WhichApps, cx, |own| Some(HomeMsg::Given(own)));
        self.asked.ask("waits", &self.server, Tasks::mine(), cx, |own| Some(HomeMsg::Waits(own?.total)));
    }

    fn fills(&mut self) {
        let parts = self.menu.applications(&self.locale);
        self.apps.fills(parts);
    }
}

impl Control for Home {
    type Msg = HomeMsg;

    fn view(&self) -> Node<HomeMsg> {
        self.apps.view(HomeMsg::Apps)
    }

    fn update(&mut self, message: HomeMsg, cx: &mut Cx<HomeMsg>) {
        match message {
            HomeMsg::Apps(message) => {
                for (_, data) in self.apps.update(message, cx, HomeMsg::Apps) {
                    cx.emit("go", vec![("address".into(), Value::Text(data.text("id").into()))]);
                }
            }
            HomeMsg::Given(own) => {
                if let Some(own) = own {
                    self.menu.apps(own.apps);
                }
                self.fills();
            }
            HomeMsg::Waits(many) => {
                cx.draw = self.menu.count("my-work", many);
                if cx.draw && self.apps.is_filled() {
                    self.fills();
                }
            }
        }
    }
}

impl Screen for Home {
    fn begin(&mut self, cx: &mut Cx<HomeMsg>) {
        self.asks(cx);
    }

    fn speaks(&mut self, locale: Locale, _: &mut Cx<HomeMsg>) {
        self.apps.speaks(locale.clone());
        self.locale = locale;
        self.fills();
    }

    fn back(&mut self, cx: &mut Cx<HomeMsg>) {
        self.asks(cx);
    }

    fn seen(&mut self, is_seen: bool, cx: &mut Cx<HomeMsg>) {
        cx.draw = false;
        if is_seen {
            self.asks(cx);
        }
    }

    fn is(&mut self, me: &Rc<AuthMeResponse>, cx: &mut Cx<HomeMsg>) {
        self.menu.is(me.clone());
        self.asks(cx);
    }
}
