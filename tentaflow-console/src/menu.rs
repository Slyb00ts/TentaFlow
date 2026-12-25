// =============================================================================
// File: tentaflow-console/src/menu.rs
// Purpose: What is in the menu of one person: the screens they have a right to,
//          the applications they were given, and how much waits behind each.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tentaflow_protocol::message_body::{AppEntryWire, AppFamily, AppGroup, AuthMeResponse};
use tentaflow_view::frame::{Entry, Family, Part};
use tentaflow_view::{icons, Locale, Str};

/// Whether the person has the right in their organization.
pub fn holds(me: &AuthMeResponse, right: &str) -> bool {
    me.org_id.is_some() && me.org_permissions.iter().any(|own| own == right)
}

/// Who gets to a screen without being an administrator.
#[derive(Clone, Copy)]
enum For {
    /// Nobody else.
    Administrators,
    /// Everybody: the screen itself shows only what the person may see.
    All,
    /// Whoever has the right to read it; the screen then changes nothing.
    Readers(&'static str),
    /// People who build things, and whoever has the right to read it.
    Builders(&'static str),
    /// Whoever has any of these rights, and only they, an administrator too.
    Only(&'static [&'static str]),
}

struct Screen {
    /// Its address, and the word for its name after `nav.`.
    id: &'static str,
    icon: &'static str,
    who: For,
}

const fn screen(id: &'static str, icon: &'static str, who: For) -> Screen {
    Screen { id, icon, who }
}

/// A part of the menu: the word for its name, its picture, and what is in it.
struct Section {
    name: &'static str,
    /// The applications have none: they are always open.
    icon: Option<&'static str>,
    screens: &'static [Screen],
}

const APPS: &str = "menu.apps";

const SECTIONS: [Section; 5] = [
    Section {
        name: APPS,
        icon: None,
        screens: &[
            screen("apps-home", "apps", For::All),
            screen("my-work", "inbox", For::All),
            screen("chat", "chat", For::All),
            screen("translate", "translate", For::All),
        ],
    },
    // What does the work for people.
    Section {
        name: "menu.automation",
        icon: Some("zap"),
        screens: &[
            screen("flows", "workflow", For::All),
            screen("agents", "bot", For::Administrators),
            screen("skills", "sparkle", For::Administrators),
            screen("prompts", "prompt", For::Builders("system.read")),
            screen("rules", "rules", For::Administrators),
            screen("documents", "file-text", For::Administrators),
            screen("scheduler", "clock", For::Readers("system.read")),
        ],
    },
    // What it runs on.
    Section {
        name: "menu.infrastructure",
        icon: Some("layers"),
        screens: &[
            screen("models", "brain", For::Readers("models.registry.read")),
            screen("services", "services", For::Readers("system.read")),
            screen("mesh", "network", For::Readers("system.read")),
            screen("clusters", "cluster", For::Administrators),
            screen("robots", "robot-arm", For::Administrators),
            screen("maps", "map", For::All),
        ],
    },
    // What happened, how much of it and on what data.
    Section {
        name: "menu.oversight",
        icon: Some("eye"),
        screens: &[
            screen("events", "activity", For::All),
            screen("analytics", "trend", For::Administrators),
            screen("profiling-sessions", "gauge", For::Administrators),
            screen("audit", "audit", For::Readers("audit.read")),
            screen("data-protection", "shield", For::Only(&["compliance.jobs.read", "compliance.activities.read", "compliance.breaches.read", "legal.read", "compliance.policy.manage"])),
            screen("data-catalog", "catalog", For::Only(&["compliance.catalog.read"])),
        ],
    },
    // Who is here, what they may, and how the program is set.
    Section {
        name: "menu.administration",
        icon: Some("sliders"),
        screens: &[
            screen("users", "users", For::Readers("iam.read")),
            screen("org-structure", "sitemap", For::All),
            screen("organizations", "building", For::Administrators),
            screen("access-keys", "key", For::Readers("iam.read")),
            screen("addons", "puzzle", For::Administrators),
            screen("settings", "settings", For::Readers("system.read")),
        ],
    },
];

/// Screens one gets to from another one: that other one is where the person is in
/// the menu.
const WITHIN: [(&str, &str); 11] = [
    ("catalog", "services"),
    ("config-import", "settings"),
    ("flow-app", "apps-home"),
    ("flow-builder", "flows"),
    ("image-app", "apps-home"),
    ("meeting-live", "meeting"),
    ("profile-compare", "profiling-sessions"),
    ("profile-permissions", "profiling-sessions"),
    ("profile-report", "profiling-sessions"),
    ("roles-catalog", "org-structure"),
    ("takeout", "settings"),
];

/// Applications that are screens of the program, with what they are about and
/// their place among those of their group.
const OWN: [(&str, &str, Family, i32); 3] = [("my-work", "inbox", Family::Work, 1), ("chat", "chat", Family::Thinking, 2), ("translate", "translate", Family::Thinking, 35)];

const GROUPS: [(AppGroup, &str); 3] = [(AppGroup::Daily, "apps.daily"), (AppGroup::Data, "apps.data"), (AppGroup::Models, "apps.models")];

/// Places of the account, in its own menu.
const ACCOUNT: [(&str, &str); 3] = [("profile", "user"), ("settings-user", "settings"), ("my-accounts", "key")];

/// Under this name it is kept which parts of the menu are closed.
pub const CLOSED: &str = "tentaflow_menu_closed";

pub struct Menu {
    me: Rc<AuthMeResponse>,
    apps: Vec<AppEntryWire>,
    counts: HashMap<&'static str, u32>,
    closed: HashSet<String>,
    /// The part the person came to, open as long as they are in it.
    within: Option<&'static str>,
}

/// One place of the program, to be found by its name.
pub struct Found {
    pub address: Str,
    pub name: Str,
    /// The part it is in.
    pub part: Str,
    pub icon: &'static str,
}

impl Menu {
    /// `closed` is what `Menu::folded` gave another time.
    pub fn new(me: Rc<AuthMeResponse>, closed: Option<&str>) -> Menu {
        let closed = match closed {
            Some(own) => own.split(',').map(str::to_owned).collect(),
            // Few people need the others every day.
            None => SECTIONS.iter().map(|own| own.name.to_owned()).filter(|name| name != APPS).collect(),
        };
        Menu { me, apps: Vec::new(), counts: HashMap::new(), closed, within: None }
    }

    pub fn is(&mut self, me: Rc<AuthMeResponse>) {
        self.me = me;
    }

    fn is_admin(&self) -> bool {
        self.me.role.eq_ignore_ascii_case("admin")
    }

    /// An auditor reads and changes nothing, so no application is open to them.
    fn is_auditor(&self) -> bool {
        self.me.ready_role.as_deref() == Some("auditor")
    }

    fn may(&self, who: For) -> bool {
        let builds = self.me.role.eq_ignore_ascii_case("power_user");
        match who {
            For::Only(rights) => rights.iter().any(|right| holds(&self.me, right)),
            _ if self.is_admin() => true,
            For::Administrators => false,
            For::All => true,
            For::Readers(right) => holds(&self.me, right),
            For::Builders(right) => builds || holds(&self.me, right),
        }
    }

    /// The parts that are not empty for this person, with what they see in them.
    fn sections(&self) -> impl Iterator<Item = (&'static Section, Vec<&'static Screen>)> + '_ {
        SECTIONS
            .iter()
            .filter(|own| own.name != APPS || self.is_admin() || !self.is_auditor())
            .map(|own| (own, own.screens.iter().filter(|screen| self.may(screen.who)).collect::<Vec<_>>()))
            .filter(|(_, screens)| !screens.is_empty())
    }

    /// Whether the screen is in the menu.
    pub fn has(&self, id: &str) -> bool {
        self.sections().any(|(_, screens)| screens.iter().any(|screen| screen.id == id))
    }

    /// Where somebody begins whose address says nothing.
    pub fn first(&self) -> &'static str {
        if self.is_auditor() { "audit" } else { "apps-home" }
    }

    /// The name of what the person is here.
    pub fn role(&self, locale: &Locale) -> String {
        if let Some(own) = self.me.ready_role.as_deref() {
            return locale.find(&format!("role.{own}")).unwrap_or(locale.t("role.user")).into();
        }
        locale.t(if self.me.role.eq_ignore_ascii_case("power_user") { "role.power" } else { "role.user" }).into()
    }

    pub fn apps(&mut self, mut apps: Vec<AppEntryWire>) {
        apps.retain(|app| !app.addon_id.is_empty() && !app.target.is_empty());
        self.apps = apps;
    }

    /// Which entry the address belongs to. An application is there once for every
    /// installation of it: without the name of one, only a single one is certain.
    /// The part with the entry is open from now on.
    pub fn goes(&mut self, address: &str) -> String {
        let (id, query) = address.split_once('?').unwrap_or((address, ""));
        let owner = WITHIN.iter().find(|(own, _)| *own == id).map_or(id, |(_, owner)| owner);
        let named = |name: &str| query.split('&').find_map(|one| one.strip_prefix(name)?.strip_prefix('='));
        let app = |id: &str| {
            let mut all = self.apps.iter().filter(|app| match app.kind.as_str() {
                "native" => app.target == id && named("instance").is_none_or(|own| own == percent(&app.addon_id)),
                _ => id == "addon-app" && named("addonId") == Some(percent(&app.addon_id).as_str()),
            });
            all.next().filter(|_| all.next().is_none()).map(address_of)
        };
        let app = app(id).or_else(|| app(owner));
        self.within = if app.is_some() { Some(APPS) } else { self.sections().find(|(_, screens)| screens.iter().any(|screen| screen.id == owner)).map(|(own, _)| own.name) };
        app.unwrap_or_else(|| owner.into())
    }

    /// Whether it is another number than before.
    pub fn count(&mut self, id: &'static str, many: u32) -> bool {
        self.counts.insert(id, many).unwrap_or(0) != many
    }

    /// Somebody opened or closed the part; what is to be kept is given back.
    pub fn folds(&mut self, at: usize, closed: bool) -> String {
        let name = self.sections().nth(at).map(|(own, _)| own.name);
        if let Some(name) = name {
            if closed {
                self.closed.insert(name.into());
                self.within = self.within.filter(|own| *own != name);
            } else {
                self.closed.remove(name);
            }
        }
        let mut all: Vec<&str> = self.closed.iter().map(String::as_str).collect();
        all.sort_unstable();
        all.join(",")
    }

    pub fn parts(&self, locale: &Locale) -> Vec<Part> {
        let part = |(own, screens): (&'static Section, Vec<&'static Screen>)| {
            let mut entries: Vec<Entry> = screens.iter().map(|own| self.entry(own.id, own.icon, locale)).collect();
            if own.name == APPS {
                entries.extend(self.apps.iter().map(|app| entry_of(app, locale)));
            }
            Part { label: locale.t(own.name).into(), icon: own.icon, entries, closed: self.closed.contains(own.name) && self.within != Some(own.name) }
        };
        self.sections().map(part).collect()
    }

    fn entry(&self, id: &'static str, icon: &'static str, locale: &Locale) -> Entry {
        Entry::new(id, locale.find(&format!("nav.{id}")).unwrap_or_default(), icon).count(self.counts.get(id).copied().unwrap_or(0))
    }

    /// Every place that can be opened now.
    pub fn found(&self, locale: &Locale) -> Vec<Found> {
        let of = |part: Part| part.entries.into_iter().filter(|own| own.off.is_none()).map(move |own| Found { address: own.id, name: own.label, part: part.label.clone(), icon: own.icon });
        self.parts(locale).into_iter().flat_map(of).collect()
    }

    /// The applications by what they are for, each with what it does.
    pub fn applications(&self, locale: &Locale) -> Vec<Part> {
        let of = |(group, name): (AppGroup, &'static str)| {
            let own = OWN.iter().filter(|_| group == AppGroup::Daily).map(|(id, icon, family, order)| (*order, self.entry(id, icon, locale).family(*family).about(locale.find(&format!("apps.{id}.desc")).unwrap_or_default())));
            let given = self.apps.iter().filter(|app| app.group == group).map(|app| (app.sort_order, entry_of(app, locale)));
            let mut all: Vec<(i32, Entry)> = own.chain(given).collect();
            // Those of the same place stay as the server gave them: by name.
            all.sort_by_key(|(order, _)| *order);
            Part::new(locale.t(name), all.into_iter().map(|(_, entry)| entry).collect())
        };
        GROUPS.into_iter().map(of).filter(|part| !part.entries.is_empty()).collect()
    }

    pub fn account(locale: &Locale) -> Vec<Entry> {
        ACCOUNT.iter().map(|(id, icon)| Entry::new(id, locale.find(&format!("nav.{id}")).unwrap_or_default(), icon)).collect()
    }
}

fn entry_of(app: &AppEntryWire, locale: &Locale) -> Entry {
    fn says<'a>(locale: &Locale, key: &Option<String>, own: &'a str) -> &'a str {
        key.as_deref().and_then(|key| locale.find(key)).unwrap_or(own)
    }
    let family = match app.family {
        AppFamily::Work => Family::Work,
        AppFamily::Thinking => Family::Thinking,
        AppFamily::Data => Family::Data,
        AppFamily::Flows => Family::Flows,
    };
    let icon = icons::named(app.icon.trim().trim_start_matches("i-")).unwrap_or("apps");
    let entry = Entry::new(&address_of(app), says(locale, &app.title_key, &app.title), icon).about(says(locale, &app.description_key, &app.description)).family(family);
    if app.enabled { entry } else { entry.off(locale.t("menu.off")) }
}

/// A native application is a screen, and which of its installations it is stands
/// after it; an addon is always shown by the same screen.
fn address_of(app: &AppEntryWire) -> String {
    let own = |says: &str| percent(says);
    match app.kind.as_str() {
        "native" => format!("{}?instance={}", app.target, own(&app.addon_id)),
        _ => {
            let layout = if app.layout == "workspace" { "workspace" } else { "default" };
            format!("addon-app?addonId={}&panelId={}&layout={layout}", own(&app.addon_id), own(&app.target))
        }
    }
}

/// For an address, the way browsers write what comes after its question mark.
pub fn percent(says: &str) -> String {
    let mut out = String::with_capacity(says.len());
    for byte in says.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
