// =============================================================================
// File: tentaflow-console/src/menu.rs
// Purpose: What is in the menu of one person: the screens they have a right to,
//          the applications they were given, and how much waits behind each.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tentaflow_protocol::message_body::{AppEntryWire, AuthMeResponse};
use tentaflow_view::frame::{Entry, Part};
use tentaflow_view::{icons, Locale};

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

/// The word for the name of the part, and what is in it.
type Section = (&'static str, &'static [Screen]);

const APPS: &str = "menu.apps";
const MANAGEMENT: &str = "menu.management";

const SECTIONS: [Section; 5] = [
    (APPS, &[
        screen("apps-home", "apps", For::All),
        screen("my-work", "inbox", For::All),
        screen("chat", "chat", For::All),
        screen("translate", "globe", For::All),
    ]),
    ("menu.core", &[
        screen("mesh", "network", For::Readers("system.read")),
        screen("clusters", "cluster", For::Administrators),
    ]),
    ("menu.workflows", &[
        screen("flows", "workflow", For::All),
        screen("prompts", "prompt", For::Builders("system.read")),
        screen("scheduler", "clock", For::Readers("system.read")),
        screen("rules", "rules", For::Administrators),
        screen("documents", "file-text", For::Administrators),
    ]),
    ("menu.agents", &[
        screen("agents", "brain", For::Administrators),
        screen("skills", "sparkle", For::Administrators),
        screen("robots", "cpu", For::Administrators),
        screen("maps", "pin", For::All),
    ]),
    (MANAGEMENT, &[
        screen("services", "services", For::Readers("system.read")),
        screen("models", "model", For::Readers("models.registry.read")),
        screen("catalog", "catalog", For::Administrators),
        screen("settings", "settings", For::Readers("system.read")),
        screen("addons", "puzzle", For::Administrators),
        screen("users", "users", For::Readers("iam.read")),
        screen("organizations", "globe", For::Administrators),
        screen("access-keys", "key", For::Readers("iam.read")),
        screen("audit", "audit", For::Readers("audit.read")),
        screen("data-protection", "shield", For::Only(&["compliance.jobs.read", "compliance.activities.read", "compliance.breaches.read", "legal.read", "compliance.policy.manage"])),
        screen("data-catalog", "database", For::Only(&["compliance.catalog.read"])),
        screen("events", "clock-glance", For::All),
        screen("org-structure", "sitemap", For::All),
        screen("analytics", "trend", For::Administrators),
        screen("profiling-sessions", "trend", For::Administrators),
    ]),
];

/// Places of the account, in its own menu.
const ACCOUNT: [(&str, &str); 3] = [("profile", "user"), ("settings-user", "settings"), ("my-accounts", "key")];

/// Under this name it is kept which parts of the menu are closed.
pub const CLOSED: &str = "tentaflow_menu_closed";

pub struct Menu {
    me: Rc<AuthMeResponse>,
    apps: Vec<AppEntryWire>,
    counts: HashMap<&'static str, u32>,
    closed: HashSet<String>,
}

impl Menu {
    /// `closed` is what `Menu::folded` gave another time.
    pub fn new(me: Rc<AuthMeResponse>, closed: Option<&str>) -> Menu {
        // The longest part, which few people need every day, begins closed.
        let closed = closed.unwrap_or(MANAGEMENT).split(',').filter(|own| !own.is_empty()).map(str::to_owned).collect();
        Menu { me, apps: Vec::new(), counts: HashMap::new(), closed }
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
    fn sections(&self) -> impl Iterator<Item = (&'static str, Vec<&'static Screen>)> + '_ {
        SECTIONS
            .iter()
            .filter(|(name, _)| *name != APPS || self.is_admin() || !self.is_auditor())
            .map(|(name, screens)| (*name, screens.iter().filter(|screen| self.may(screen.who)).collect::<Vec<_>>()))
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
        apps.sort_by_key(|app| (app.sort_order, app.title.to_lowercase()));
        self.apps = apps;
    }

    pub fn count(&mut self, id: &'static str, many: u32) {
        self.counts.insert(id, many);
    }

    /// Somebody opened or closed the part; what is to be kept is given back.
    pub fn folds(&mut self, at: usize, closed: bool) -> String {
        let name = self.sections().nth(at).map(|(name, _)| name);
        if let Some(name) = name {
            if closed {
                self.closed.insert(name.into());
            } else {
                self.closed.remove(name);
            }
        }
        let mut all: Vec<&str> = self.closed.iter().map(String::as_str).collect();
        all.sort_unstable();
        all.join(",")
    }

    pub fn parts(&self, locale: &Locale) -> Vec<Part> {
        let named = |id: &str| locale.find(&format!("nav.{id}")).unwrap_or_default();
        let part = |(name, screens): (&'static str, Vec<&'static Screen>)| {
            let mut entries: Vec<Entry> = screens.iter().map(|own| Entry::new(own.id, named(own.id), own.icon).count(self.counts.get(own.id).copied().unwrap_or(0))).collect();
            if name == APPS {
                entries.extend(self.apps.iter().map(|app| entry_of(app, locale)));
            }
            let part = Part::new(locale.t(name), entries);
            if self.closed.contains(name) { part.closed() } else { part }
        };
        self.sections().map(part).collect()
    }

    pub fn account(locale: &Locale) -> Vec<Entry> {
        ACCOUNT.iter().map(|(id, icon)| Entry::new(id, locale.find(&format!("nav.{id}")).unwrap_or_default(), icon)).collect()
    }
}

fn entry_of(app: &AppEntryWire, locale: &Locale) -> Entry {
    let title = app.title_key.as_deref().and_then(|key| locale.find(key)).unwrap_or(&app.title);
    let icon = icons::named(app.icon.trim().trim_start_matches("i-")).unwrap_or("apps");
    let entry = Entry::new(&address_of(app), title, icon);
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
