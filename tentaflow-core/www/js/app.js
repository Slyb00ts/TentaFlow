// =============================================================================
// Plik: app.js
// Opis: Punkt wejscia aplikacji. Inicjalizuje codec WASM oraz tlumaczenia,
//       weryfikuje JWT, montuje shell aplikacji (sidebar 260 px zwijany do 56 px + main) z
//       hierarchicznym menu zaleznym od roli (admin/user), dolnym
//       przelacznikiem jezyka oraz paleta polecen (Mod+K) z nawigacja platformy.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { codecReady } from '/js/protocol/codec.js';
import { Router } from '/js/router.js';
// Expose router globally for modules ladowane dynamicznie (profile-report,
// profile-compare, profile-permissions, profiling-sessions) ktore robia
// `window.Router.navigate(...)` zamiast staleego importu - to celowe
// "weak coupling" zeby uniknac cyklicznych importow w drill-down widokach.
if (typeof window !== 'undefined') window.Router = Router;
import { byId, escapeHtml } from '/js/utils.js';
import { I18n, SUPPORTED_LANGS } from '/js/i18n.js';
import '/js/components/index.js';
import '/js/lib/block-zoom.js';
import * as ConnectionOverlay from '/js/modules/connection-overlay.js';
import * as UpdateOverlay from '/js/modules/update-overlay.js';
import * as SystemEvents from '/js/modules/system-events.js';
import { sidebarShell } from '/js/lib/sidebar-shell.js';
import { entryLayout, trackAppList } from '/js/lib/addon-workspace.js';
import { registerPaletteProvider, PLATFORM_SCOPE } from '/js/lib/palette-registry.js';
import { installFoldTable, foldTableInstalled } from '/js/sdk-runtime/collection-query.js';
import { initTransport } from '/js/protocol/api-binary-shim.js';
import { startOver } from '/js/lib/start-over.js';
import { showIdleWarning } from '/js/lib/idle/warning.js';
import { startIdleWatch } from '/js/lib/idle/watch.js';

import LoginScreen from '/js/modules/login.js';
import DashboardScreen from '/js/modules/dashboard.js';
import ServicesScreen from '/js/modules/services.js';
import HubScreen from '/js/modules/hub.js';
import CatalogScreen from '/js/modules/catalog.js';
import MeshScreen from '/js/modules/mesh.js';
import ClustersScreen from '/js/modules/clusters.js';
import FlowsScreen from '/js/modules/flows.js';
import MyWorkScreen from '/js/modules/my-work.js';
import FlowBuilderScreen from '/js/modules/flows-builder.js';
import ChatScreen from '/js/modules/chat.js';
import PromptsScreen from '/js/modules/prompts.js';
import ModelsScreen from '/js/modules/models.js';
import ImageAppScreen from '/js/modules/image-app.js';
import FlowAppScreen from '/js/modules/flow-app.js';
import RulesScreen from '/js/modules/rules.js';
import DocumentsScreen from '/js/modules/documents.js';
import UsersScreen from '/js/modules/users.js';
import AccessKeysScreen from '/js/modules/access-keys.js';
import OrganizationsScreen from '/js/modules/organizations.js';
import ConfigImportScreen from '/js/modules/config-import.js';
import SettingsScreen from '/js/modules/settings.js';
import TakeoutScreen from '/js/modules/takeout.js';
import AuditScreen from '/js/modules/audit.js';
import EventsScreen from '/js/modules/events.js';
import { ProtectionScreen, DataCatalogScreen, availableSections } from '/js/modules/governance/index.js';
import { permission } from '/js/modules/governance/api.js';
import { holds, whileShown } from '/js/lib/session-rights.js';
import { sessionRole } from '/js/lib/ready-roles.js';
import AddonsScreen from '/js/modules/addons.js';
import AddonAppScreen from '/js/modules/addon-app.js';
import MyAccountsScreen from '/js/modules/my-accounts.js';
import AppsHomeScreen from '/js/modules/apps-home.js';
import ProfileScreen from '/js/modules/profile.js';
import SettingsUserScreen from '/js/modules/settings-user.js';
import TranslateScreen from '/js/modules/translate.js';
import MeetingScreen from '/js/modules/meeting.js';
import MeetingLiveScreen from '/js/modules/meeting-live.js';
import ProfileReportView from '/js/modules/profile-report.js';
import ProfileCompareView from '/js/modules/profile-compare.js';
import ProfilePermissionsView from '/js/modules/profile-permissions.js';
import ProfilingSessionsScreen from '/js/modules/profiling-sessions-screen.js';
import LegalScreen from '/js/modules/legal/index.js';
import SchedulerScreen from '/js/modules/scheduler.js';
import AnalyticsScreen from '/js/modules/analytics.js';
import BenchmarkStudioScreen from '/js/modules/benchmark-studio.js';
import TentaNasScreen from '/js/modules/tentanas.js';
import TentaQuantScreen from '/js/modules/tentaquant.js';
import MlStudioScreen from '/js/modules/ml-studio.js';
import RobotsScreen from '/js/modules/robots.js';
import MapsScreen from '/js/modules/maps.js';
import OrgStructureScreen from '/js/modules/org-structure/index.js';
import SkillsScreen from '/js/modules/skills.js';
import AgentsScreen from '/js/modules/agents.js';
import ProjectStudioScreen from '/js/modules/project-studio.js';
import CodeStudioScreen from '/js/modules/code-studio.js';
import TentaBusScreen from '/js/modules/tentabus.js';
import S3Screen from '/js/modules/s3.js';
import TablesScreen from '/js/modules/tables.js';

// Adapter: profile-report eksponuje statyczne `render(container, params)`,
// podczas gdy Router oczekuje `show(params)`. Owijamy je w minimalny screen
// object zeby Router.navigate('profile-report', ...) zadzialalo.
const ProfileReportScreen = {
  async show(params = {}) {
    const main = document.getElementById('main');
    if (!main) return;
    await ProfileReportView.render(main, params);
  },
};

const ProfileCompareScreen = {
  async show(params = {}) {
    const main = document.getElementById('main');
    if (!main) return;
    await ProfileCompareView.render(main, params);
  },
};

const ProfilePermissionsScreen = {
  async show() {
    const main = document.getElementById('main');
    if (!main) return;
    await ProfilePermissionsView.render(main);
  },
};

// Helper: SVG <use> reference do inline sprite.
function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

// A collapsed sidebar shows icons only, so every entry carries its name as a
// tooltip; CSS keeps the bubble hidden while the sidebar is expanded. `fixed`
// because the nav list scrolls and would clip a bubble placed inside it.
function navTip(label, inner) {
  return `<tf-tooltip class="nav-tip" side="right" fixed block text="${escapeHtml(label)}">${inner}</tf-tooltip>`;
}

// Pelny menu admin per mockup #1 - labele zamiast tekstu trzymane jako klucze i18n.
const ADMIN_NAV = [
  {
    headingKey: 'nav.section_core',
    icon: 'core',
    items: [
      { id: 'mesh', labelKey: 'nav.mesh', icon: 'network', reads: 'system.read' },
      { id: 'clusters', labelKey: 'nav.clusters', icon: 'cluster' },
    ],
  },
  {
    headingKey: 'nav.section_workflows',
    icon: 'flow',
    items: [
      { id: 'flows', labelKey: 'nav.flows', icon: 'workflow', userVisible: true },
      { id: 'prompts', labelKey: 'nav.prompts', icon: 'prompt', userVisible: true, requiresPowerUser: true, reads: 'system.read' },
      { id: 'scheduler', labelKey: 'nav.scheduler', icon: 'clock', reads: 'system.read' },
      { id: 'rules', labelKey: 'nav.rules', icon: 'rules' },
      { id: 'documents', labelKey: 'nav.documents', icon: 'file-text' },
    ],
  },
  {
    headingKey: 'nav.section_ai_agents',
    icon: 'brain',
    items: [
      { id: 'agents', labelKey: 'nav.agents', icon: 'brain' },
      { id: 'skills', labelKey: 'nav.skills', icon: 'sparkle' },
      { id: 'robots', labelKey: 'nav.robots', icon: 'cpu' },
      { id: 'maps', labelKey: 'nav.maps', icon: 'pin', userVisible: true },
    ],
  },
  {
    headingKey: 'nav.section_management',
    icon: 'management',
    items: [
      { id: 'services', labelKey: 'nav.services', icon: 'services', reads: 'system.read' },
      { id: 'models', labelKey: 'nav.models', icon: 'model', reads: 'models.registry.read' },
      { id: 'catalog', labelKey: 'nav.catalog', icon: 'catalog' },
      { id: 'settings', labelKey: 'nav.settings', icon: 'settings', reads: 'system.read' },
      { id: 'addons', labelKey: 'nav.addons', icon: 'puzzle' },
      { id: 'users', labelKey: 'nav.users', icon: 'users', reads: 'iam.read' },
      { id: 'organizations', labelKey: 'nav.organizations', icon: 'globe' },
      { id: 'access-keys', labelKey: 'nav.access_keys', icon: 'key', reads: 'iam.read' },
      { id: 'audit', labelKey: 'nav.audit', icon: 'audit', reads: 'audit.read' },
      { id: 'data-protection', labelKey: 'governance.protection', icon: 'shield', userVisible: true, visible: (me) => availableSections(me).length > 0 },
      { id: 'data-catalog', labelKey: 'governance.catalog', icon: 'database', userVisible: true, visible: (me) => permission(me, 'catalog.read') },
      { id: 'events', labelKey: 'nav.events', icon: 'clock-glance', userVisible: true },
      { id: 'org-structure', labelKey: 'nav.org_structure', icon: 'sitemap', userVisible: true },
      { id: 'analytics', labelKey: 'nav.analytics', icon: 'trend' },
      { id: 'profiling-sessions', labelKey: 'nav.profiling_sessions', icon: 'trend' },
    ],
  },
];

// Management entries a plain user may reach. `userVisible` is the per-item
// counterpart of `requiresPowerUser`: the screen behind such an item narrows
// itself to what the caller may see (Zdarzenia answers `scoped_to_self` when the
// caller holds `events.read` but not `events.read_all`), so hiding the entry
// would only hide the user's own data from them. `reads` names the right that lets
// a person who is no administrator read the screen without changing anything.
function userVisibleAdminSections(me) {
  return ADMIN_NAV
    .map((section) => ({ ...section, items: section.items.filter((it) => it.userVisible || (it.reads && holds(me, it.reads))) }))
    .filter((section) => section.items.length > 0);
}

// Apps section shared by every role - always the first block of the sidebar.
// `requiresPowerUser` items are dropped at render time for plain users, mirroring
// the TILES gate in apps-home.js and the backend PowerUser policy.
// Legacy hardcoded nav items - SHRINKS as apps move onto the app-platform
// (plan-01 P2): a migrated app arrives via appsListRequest (sidebar injection)
// and must be removed here. Benchmark Studio already migrated.
const APPS_NAV = {
  headingKey: 'nav.section_apps',
  icon: 'apps',
  items: [
    { id: 'apps-home', labelKey: 'nav.apps_home', icon: 'apps' },
    { id: 'my-work', labelKey: 'bpmn.my_work', icon: 'inbox' },
    { id: 'chat', labelKey: 'nav.chat', icon: 'chat' },
    { id: 'translate', labelKey: 'nav.translate', icon: 'globe' },
  ],
};

// Menu user per mockup #2.
const USER_NAV = [
  APPS_NAV,
  {
    headingKey: 'nav.section_account',
    icon: 'user',
    items: [
      { id: 'profile', labelKey: 'nav.profile', icon: 'user' },
      { id: 'settings-user', labelKey: 'nav.settings_user', icon: 'settings' },
      // "Moje konta" (U01) is a plain user's own screen - it must be reachable
      // from this block, not only by typing its hash.
      { id: 'my-accounts', labelKey: 'nav.my_accounts', icon: 'key' },
    ],
  },
];

// The menu of one person. Admin is a superset of user: apps first, then admin sections, account last.
function menuOf(me, { isAdmin, isPowerUser, isAuditor }) {
  const opens = (it) => !it.requiresPowerUser || isPowerUser || (it.reads && holds(me, it.reads));
  return (isAdmin
    ? [APPS_NAV, ...ADMIN_NAV, ...USER_NAV.slice(1)]
    : [...(isAuditor ? [] : [APPS_NAV]), ...userVisibleAdminSections(me), ...USER_NAV.slice(1)])
    .map((section) => ({ ...section, items: section.items.filter(opens) }));
}

// Refusals that speak about the account itself. Any other failure says nothing about the session.
const SESSION_REFUSED = new Set(['AuthRequired', 'PolicyDenied', 'NotFound']);
const RESUME_RETRY_MS = 2000;
const LOGOUT_NOTICE_MS = 2000;

// Another tab signed out or signed somebody else in.
ApiBinary.onLifecycle((ev) => {
  if (ev.type === 'session-ended') startOver({ keepAddress: ev.info.expired });
});

async function bootstrap() {
  await Promise.all([codecReady, I18n.init()]);

  // Overlay init przed otwarciem WS - zeby wszystkie lifecycle events byly
  // przechwycone od pierwszej chwili.
  ConnectionOverlay.init();
  UpdateOverlay.init();

  // Otworz WS natychmiast (anonymous jesli brak JWT). Serwer akceptuje i
  // pozwala tylko na authLogin + schema + heartbeat przed zalogowaniem.
  const ssoToken = takeSsoTokenFromFragment();
  if (ssoToken) {
    await ApiBinary.setJwt(ssoToken).catch((e) => console.warn('[app] SSO session:', e?.message));
  } else {
    initTransport().catch((e) => console.warn('[app] initTransport:', e?.message));
  }
  SystemEvents.init();

  // A token that can no longer open a socket (expired while the node was
  // unreachable) leaves nothing to retry with: back to the login screen.
  ApiBinary.onLifecycle((ev) => {
    if (ev.type !== 'auth-rejected') return;
    if (Router.current()) startOver({ keepAddress: true });
    else renderLogin();
  });

  if (!(await resumeSession())) {
    // The login screen is there already when the client gave the token up, and a page that starts over has no room
    // for one.
    if (byId('app-root') && !byId('login-form')) renderLogin();
    return;
  }
  renderApp();

  // Protocol handler - gdy aplikacja jest zainstalowana jako PWA i user
  // klika link tentaflow-pair://<hex>?pin=<pin>, przegladarka otwiera nas
  // z /?pair=<encoded-uri>. Parsujemy query i otwieramy pair flow z
  // auto-submitem. Sesja uzytkownika musi byc zalogowana.
  handlePairDeepLink();

}

// Whether the stored session still stands. All tabs share it, so it is ended here only when the node refuses it,
// never because the node did not answer; the client itself gives up a token that opens no connection.
async function resumeSession() {
  while (ApiBinary.hasJwt()) {
    try {
      await ApiBinary.one('authMeRequest');
      return true;
    } catch (err) {
      console.warn('[app] session not resumed:', err.message);
      if (SESSION_REFUSED.has(err.code)) ApiBinary.clearSession();
      else await new Promise((resolve) => { setTimeout(resolve, RESUME_RETRY_MS); });
    }
  }
  return false;
}

let serviceWorkerRegistration = null;

function initializeServiceWorker() {
  if (!ApiBinary.hasJwt() || !('serviceWorker' in navigator) || !window.isSecureContext) return null;
  // Login, password rotation and authenticated startup all enter renderApp.
  // One registration per page also keeps repeated shell renders from starting competing updates.
  if (!serviceWorkerRegistration) {
    serviceWorkerRegistration = navigator.serviceWorker.register('/sw.js', { updateViaCache: 'none' }).catch((e) => {
      console.warn('[app] SW register failed:', e?.message);
      return null;
    });
  }
  return serviceWorkerRegistration;
}

// The SSO callback hands the session over in the URL fragment, which never
// reaches a server, proxy log or Referer header. It is removed from the address
// bar before anything else runs so it does not linger in history either.
function takeSsoTokenFromFragment() {
  const prefix = '#sso_token=';
  if (!window.location.hash.startsWith(prefix)) return null;
  const token = decodeURIComponent(window.location.hash.slice(prefix.length));
  window.history.replaceState({}, '', window.location.pathname + window.location.search);
  return token || null;
}

async function handlePairDeepLink() {
  const params = new URLSearchParams(window.location.search);
  const pairRaw = params.get('pair');
  if (!pairRaw) return;
  if (!ApiBinary.hasJwt()) return; // musi byc zalogowany
  try {
    const qrScanner = await import('/js/modules/qr-scanner.js');
    const parsed = qrScanner.parsePairUri(decodeURIComponent(pairRaw));
    if (!parsed) return;
    // Wywolaj pairing start z kompletem hintow transportowych z QR invite.
    const resp = await ApiBinary.action('meshPairingStartRequest', {
      remoteAddress: parsed.hex,
      pin: parsed.pin || '',
      ...(parsed.publicKey ? { remotePublicKey: parsed.publicKey } : {}),
      ...(parsed.addresses?.length ? { remoteAddresses: parsed.addresses } : {}),
      ...(parsed.relayUrl ? { remoteRelayUrl: parsed.relayUrl } : {}),
      ...(parsed.host ? { remoteHostname: parsed.host } : {}),
    });
    if (resp?.completed) {
      console.info('[pair-deep-link] pairing completed:', parsed.hex);
    } else if (resp?.pin) {
      console.warn('[pair-deep-link] pairing did not auto-complete');
    }
    // Wyczysc query string zeby przy F5 nie robilo sie znowu.
    const url = new URL(window.location.href);
    url.searchParams.delete('pair');
    window.history.replaceState({}, '', url.pathname + url.hash);
  } catch (e) {
    console.warn('[pair-deep-link]', e?.message);
  }
}

function renderLogin() {
  const root = byId('app-root');
  root.innerHTML = LoginScreen.render();
  LoginScreen.mount({ onSuccess: () => renderApp() });
  I18n.applyDataI18n();
}

async function renderApp() {
  // Face-bg chowa się sam po zakończeniu `transitionOut`. Dla przypadku
  // świeżego JWT (bez ekranu logowania) `hide()` i tak nie zostaje wywołany,
  // bo kontener `.face-bg` nie istnieje - `hide()` robi wtedy no-op.
  const root = byId('app-root');
  let me = await ApiBinary.one('authMeRequest').catch(() => null);
  if (me?.mustChangePassword) {
    root.innerHTML = LoginScreen.render({ passwordRotation: true });
    LoginScreen.mount({ onSuccess: () => renderApp(), passwordRotation: true, username: me.username });
    return;
  }
  if (me) initializeServiceWorker();
  const role = (me?.role ?? 'user').toLowerCase();
  // The palette folds item text and the typed query with the spec's table, so
  // "lodz" finds "Łódź" the same way a panel's List search does.
  const wasm = await codecReady;
  if (!foldTableInstalled()) installFoldTable(wasm.foldTable());
  const isAdmin = role === 'admin';
  // Power User to rola posrednia miedzy `user` a `admin` (zob. users.js: role
  // moze byc 'admin' | 'power_user' | 'user'). Admin jest nadzbiorem Power Usera.
  const isPowerUser = isAdmin || role === 'power_user';
  // An auditor reads and changes nothing: the screens leave out what is marked
  // `data-write`, and no application is open to them.
  const isAuditor = me?.readyRole === 'auditor';
  const firstScreen = isAuditor ? 'audit' : 'apps-home';
  document.body.toggleAttribute('data-read-only', isAuditor);
  const initials = (me?.username ?? '?').slice(0, 2).toUpperCase();

  // Palette entries for what the sidebar shows: screens come from the role's
  // filtered nav (painted), apps from the last `appsListRequest` (injected).
  let paletteScreens = [];
  let paletteApps = [];
  let paletteNavItems = [];
  function registerPlatformPalette() {
    paletteNavItems = [...paletteScreens, ...paletteApps];
    registerPaletteProvider(PLATFORM_SCOPE, {
      id: 'navigation',
      label: () => I18n.t('palette.section_navigation'),
      order: 100,
      items: () => paletteNavItems,
      run: (entry) => entry.open(),
    });
  }

  // A deliberate logout first asks about notes not saved yet; the session
  // ends (and the document store is wiped) only after that decision.
  async function logout() {
    const { confirmLogout } = await import('/js/lib/collab/logout-guard.js');
    if (!(await confirmLogout())) return;
    // The server notes the logout in the audit log. A server that does not
    // answer keeps nobody signed in here.
    await ApiBinary.action('iamLogoutRequest', {}, { timeoutMs: LOGOUT_NOTICE_MS }).catch(() => {});
    ApiBinary.clearSession();
    startOver();
  }

  // The same person comes back to the same place, as after a session that ran out.
  if (me) startIdleWatch({
    warn: showIdleWarning,
    leave: (byChoice) => {
      if (byChoice) return logout();
      ApiBinary.clearSession();
      return startOver({ keepAddress: true });
    },
  });

  function paint() {
    const nav = menuOf(me, { isAdmin, isPowerUser, isAuditor });
    const userClass = isAdmin ? 'admin' : isPowerUser ? 'power' : 'user';
    const roleLabel = sessionRole(me);
    const logoutLabel = I18n.t('nav.logout');

    root.innerHTML = `
      <div class="app">
        <header class="mobile-header" id="mobile-header">
          <button class="mobile-menu-btn" id="mobile-menu-btn" aria-label="${escapeHtml(I18n.t('common.menu'))}">
            <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="3" y1="6" x2="21" y2="6"/><line x1="3" y1="12" x2="21" y2="12"/><line x1="3" y1="18" x2="21" y2="18"/></svg>
          </button>
          <div class="mobile-header-logo">
            <img src="/tentaflow.png" alt="" width="24">
            <span>TentaFlow</span>
          </div>
          <div class="env-mobile-badge" id="env-mobile-badge" hidden></div>
        </header>
        <div class="sidebar-backdrop" id="sidebar-backdrop"></div>
        <aside class="sidebar" id="app-sidebar">
          <div class="logo">
            <img class="octo" src="/tentaflow.png" alt="">
            <span class="name">TentaFlow</span>
            <tf-button class="sidebar-toggle" id="sidebar-toggle" variant="ghost" size="sm" icon="chevron-left" aria-controls="app-sidebar"></tf-button>
          </div>
          <div class="sidebar-nav">
            ${nav.map((section) => `
              <div class="nav-section">
                <div class="heading">${sprite(section.icon)}${escapeHtml(I18n.t(section.headingKey))}</div>
                ${section.items.map((it) => navTip(I18n.t(it.labelKey), `
                  <div class="nav-item" data-view="${it.id}">
                    ${sprite(it.icon)}
                    <span>${escapeHtml(I18n.t(it.labelKey))}</span>
                    <span class="nav-count" data-count-for="${it.id}" hidden></span>
                  </div>
                `)).join('')}
              </div>
            `).join('')}
          </div>
          <div class="footer">
            <div class="env-sidebar-badge" id="env-sidebar-badge" hidden></div>
            <div class="lang-switcher" id="lang-switcher">
              <select class="lang-select" id="lang-select" title="${escapeHtml(I18n.t('lang.label'))}">
                ${SUPPORTED_LANGS.map((l) => `
                  <option value="${l.code}" ${l.code === I18n.getLanguage() ? 'selected' : ''}>${l.flag} ${escapeHtml(l.label)}</option>
                `).join('')}
              </select>
            </div>
            ${navTip(`${me?.username ?? 'unknown'} - ${roleLabel}`, `
              <div class="user-chip ${userClass}">
                <div class="avatar">${escapeHtml(initials)}</div>
                <div class="info">
                  <div class="name-t">${escapeHtml(me?.username ?? 'unknown')}</div>
                  <div class="role">${escapeHtml(roleLabel)}</div>
                </div>
              </div>
            `)}
            ${navTip(logoutLabel, `<div class="nav-item logout" id="nav-logout">${sprite('logout')}<span>${escapeHtml(logoutLabel)}</span></div>`)}
          </div>
        </aside>
        <main class="main" id="main"></main>
      </div>
      <tf-command-palette></tf-command-palette>
    `;

    // Applied in the same task as the markup, before the browser paints it, so
    // a stored collapsed state never shows a wide sidebar first.
    sidebarShell.attach(root.querySelector('.app'), byId('sidebar-toggle'), {
      labelFor: (collapsed) => I18n.t(collapsed ? 'nav.sidebar_expand' : 'nav.sidebar_collapse'),
    });
    setupDrawer();

    document.querySelectorAll('.sidebar .nav-item[data-view]').forEach((el) => {
      el.addEventListener('click', async (e) => {
        e.preventDefault();
        const view = el.dataset.view;
        // The highlight is NOT moved up front: `Router.navigate` moves it on the
        // side that knows whether the navigation happened. A screen may refuse
        // to be left (unsaved work), and then the sidebar has to keep naming the
        // view the user is actually on.
        const moved = await Router.navigate(view);
        // Mobile: zamknij drawer po wyborze
        if (moved) closeDrawer();
      });
    });

    byId('nav-logout')?.addEventListener('click', (e) => {
      e.preventDefault();
      logout();
    });

    byId('lang-select')?.addEventListener('change', async (e) => {
      await I18n.setLanguage(e.target.value);
    });

    // Rights change while the page is open, so an entry that needs one is only
    // hidden without it.
    const showPermitted = () => {
      const permitted = (it) => !it.visible || it.visible(me);
      for (const it of nav.flatMap((section) => section.items)) {
        root.querySelector(`.nav-item[data-view="${it.id}"]`).closest('tf-tooltip').toggleAttribute('hidden', !permitted(it));
      }
      paletteScreens = nav.flatMap((section) => section.items.filter(permitted).map((it) => ({
        id: it.id,
        title: I18n.t(it.labelKey),
        subtitle: I18n.t(section.headingKey),
        icon: it.icon,
        open: async () => {
          if (await Router.navigate(it.id)) closeDrawer();
        },
      })));
      registerPlatformPalette();
    };
    showPermitted();
    whileShown(root.querySelector('.app'), me, null, (next) => {
      // Another role is another set of screens; the page starts again with it.
      if (next.role !== me?.role || next.readyRole !== me?.readyRole) startOver();
      me = next;
      showPermitted();
    });
    registerPaletteProvider(PLATFORM_SCOPE, {
      id: 'commands',
      label: () => I18n.t('palette.section_commands'),
      order: 110,
      items: () => [
        { id: 'toggle-sidebar', title: I18n.t('palette.cmd_toggle_sidebar'), icon: 'collapse', open: () => sidebarShell.toggle() },
        ...SUPPORTED_LANGS
          .filter((l) => l.code !== I18n.getLanguage())
          .map((l) => ({
            id: `language-${l.code}`,
            title: I18n.t('palette.cmd_language', { lang: l.label }),
            icon: 'globe',
            open: () => I18n.setLanguage(l.code),
          })),
        { id: 'logout', title: logoutLabel, icon: 'logout', open: logout },
      ],
      run: (entry) => entry.open(),
    });

    // Async: dorzuc addon application tiles do sidebar pod sekcja Apps.
    // Bez tego addon z [application] manifestu pojawial sie tylko w
    // `apps-home` grid, ale nie w lewym menu.
    injectAddonAppsIntoSidebar();
  }

  // App items are appended asynchronously (they need `appsListRequest`), so a
  // navigation that happened while the list was in flight has already run its
  // own highlight pass against a sidebar that did not contain them yet. Re-apply
  // it once the items exist, or a repaint (language switch) leaves the open app
  // with no highlighted entry.
  function highlightCurrentAppItem() {
    const id = Router.current();
    if (id) Router.highlightNav(id, Router.currentParams());
  }

  async function injectAddonAppsIntoSidebar() {
    let apps;
    try {
      // Shared with the addon shell: a panel opened on reload takes its layout
      // from this list, not from the address bar.
      const pending = ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
      trackAppList(pending);
      apps = await pending;
    } catch (e) {
      console.warn('[app] appsListRequest fail:', e?.message ?? e);
      return;
    }
    // Rebuild from scratch, never append onto a previous pass. This runs
    // again on every `tf:apps-changed` (install/enable/disable/uninstall),
    // and a stale entry here is not just cosmetic: an item left behind after
    // an uninstall still carries `data-instance=<dead id>`, so clicking it
    // navigates to `?instance=<dead id>`. Removal happens BEFORE the
    // empty-list return, otherwise uninstalling the last app would leave its
    // entry in the sidebar forever.
    document.querySelectorAll('.sidebar .addon-app-nav-item').forEach((el) => (el.closest('tf-tooltip') ?? el).remove());
    paletteApps = [];
    registerPlatformPalette();
    if (!Array.isArray(apps) || apps.length === 0) return;

    // Stabilny porzadek na dole sekcji Apps: sort_order ASC, potem title ASC.
    const sorted = apps.slice().sort((a, b) => {
      const sa = Number(a.sortOrder ?? 0);
      const sb = Number(b.sortOrder ?? 0);
      if (sa !== sb) return sa - sb;
      const ta = String(a.title ?? a.addonId ?? '').toLowerCase();
      const tb = String(b.title ?? b.addonId ?? '').toLowerCase();
      return ta.localeCompare(tb);
    });

    // Znajdz sekcje Apps po headingu (i18n key nav.section_apps).
    const appsHeading = I18n.t('nav.section_apps');
    const sections = document.querySelectorAll('.sidebar .nav-section');
    let appsSection = null;
    sections.forEach((s) => {
      const h = s.querySelector('.heading');
      if (h && h.textContent.trim().endsWith(appsHeading)) {
        appsSection = s;
      }
    });
    if (!appsSection) return;

    for (const app of sorted) {
      const addonId = String(app.addonId ?? '');
      const kind = app.kind === 'native' ? 'native' : 'wasm';
      const target = String(app.target ?? '');
      const title = String(
        (app.titleKey && I18n.t(app.titleKey)) || app.title || addonId,
      );
      const enabled = app.enabled !== false;
      const layout = entryLayout(app);
      const iconId = resolveAddonIcon(app.icon);
      if (!addonId || !target) continue;

      const item = document.createElement('div');
      item.className = 'nav-item addon-app-nav-item';
      item.dataset.addonId = addonId;
      item.dataset.kind = kind;
      item.dataset.target = target;
      // `dataset.view` stays the plain Router screen id: `router.js` compares it
      // against the id for every paramless navigation, so anything else silently
      // stops highlighting the item. Two instances of one package share that id,
      // so the instance goes in its own attribute and `router.js` narrows on it
      // when navigating with `{ instance }`.
      item.dataset.view = kind === 'native' ? target : `addon-app:${addonId}`;
      if (kind === 'native') item.dataset.instance = addonId;
      const disabledBadge = enabled
        ? ''
        : `<span class="badge soon">${escapeHtml(I18n.t('addon.disabled'))}</span>`;
      item.innerHTML =
        `<svg class="icon"><use href="#i-${iconId}"/></svg>` +
        `<span>${escapeHtml(title)}</span>${disabledBadge}`;
      if (!enabled) {
        item.classList.add('disabled');
        item.setAttribute('aria-disabled', 'true');
      }
      const openApp = async () => {
        // The router moves the highlight once the navigation happened: a
        // screen may refuse to be left (unsaved work), and the sidebar then
        // has to keep naming the view the user is on.
        const moved = kind === 'native'
          ? await Router.navigate(target, { instance: addonId })
          : await Router.navigate('addon-app', { addonId, panelId: target, layout });
        if (!moved) return;
        closeDrawer();
      };
      item.addEventListener('click', (ev) => {
        ev.preventDefault();
        if (enabled) openApp();
      });
      if (enabled) {
        paletteApps.push({
          id: `app:${kind}:${addonId}`,
          title,
          subtitle: I18n.t('nav.section_apps'),
          icon: iconId,
          open: openApp,
        });
      }
      // The item goes in before the tooltip is connected: tf-tooltip wraps the
      // children it has at that moment.
      const tip = document.createElement('tf-tooltip');
      tip.className = 'nav-tip';
      tip.setAttribute('side', 'right');
      tip.setAttribute('fixed', '');
      tip.setAttribute('block', '');
      tip.setAttribute('text', title);
      tip.appendChild(item);
      appsSection.appendChild(tip);
    }

    registerPlatformPalette();
    highlightCurrentAppItem();
  }

  function openDrawer() {
    document.body.classList.add('drawer-open');
  }
  function closeDrawer() {
    document.body.classList.remove('drawer-open');
  }
  function setupDrawer() {
    byId('mobile-menu-btn')?.addEventListener('click', () => {
      if (document.body.classList.contains('drawer-open')) closeDrawer();
      else openDrawer();
    });
    byId('sidebar-backdrop')?.addEventListener('click', closeDrawer);

    // Swipe from edge - otwarcie
    let touchStartX = null;
    document.addEventListener('touchstart', (e) => {
      if (e.touches[0].clientX < 20 && !document.body.classList.contains('drawer-open')) {
        touchStartX = e.touches[0].clientX;
      }
    }, { passive: true });
    document.addEventListener('touchmove', (e) => {
      if (touchStartX != null) {
        const dx = e.touches[0].clientX - touchStartX;
        if (dx > 60) {
          openDrawer();
          touchStartX = null;
        }
      }
    }, { passive: true });
    document.addEventListener('touchend', () => { touchStartX = null; }, { passive: true });

    // Swipe-left na otwartym drawerze - zamkniecie
    let drawerTouchX = null;
    const sidebar = byId('app-sidebar');
    sidebar?.addEventListener('touchstart', (e) => {
      if (document.body.classList.contains('drawer-open')) {
        drawerTouchX = e.touches[0].clientX;
      }
    }, { passive: true });
    sidebar?.addEventListener('touchmove', (e) => {
      if (drawerTouchX != null) {
        const dx = e.touches[0].clientX - drawerTouchX;
        if (dx < -60) {
          closeDrawer();
          drawerTouchX = null;
        }
      }
    }, { passive: true });
    sidebar?.addEventListener('touchend', () => { drawerTouchX = null; }, { passive: true });
  }

  Router.register('dashboard', DashboardScreen);
  Router.register('chat', ChatScreen);
  Router.register('services', ServicesScreen);
  Router.register('hub', HubScreen);
  Router.register('catalog', CatalogScreen);
  Router.register('prompts', PromptsScreen);
  Router.register('my-work', MyWorkScreen);
  Router.register('models', ModelsScreen);
  Router.register('image-app', ImageAppScreen);
  Router.register('flow-app', FlowAppScreen);
  Router.register('flows', FlowsScreen);
  Router.register('flow-builder', FlowBuilderScreen);
  Router.register('scheduler', SchedulerScreen);
  Router.register('analytics', AnalyticsScreen);
  Router.register('benchmark-studio', BenchmarkStudioScreen);
  Router.register('tentanas', TentaNasScreen);
  // Multi-instance native app: the route names the laboratory
  // (`#/tentaquant?instance=…`), and apps-home passes it from the tile.
  Router.register('tentaquant', TentaQuantScreen);
  Router.register('ml-studio', MlStudioScreen);
  Router.register('robots', RobotsScreen);
  Router.register('maps', MapsScreen);
  Router.register('skills', SkillsScreen);
  Router.register('agents', AgentsScreen);
  Router.register('code-studio', CodeStudioScreen);
  Router.register('projekty', ProjectStudioScreen);
  Router.register('mesh', MeshScreen);
  Router.register('clusters', ClustersScreen);
  Router.register('tentabus', TentaBusScreen);
  Router.register('s3', S3Screen);
  Router.register('tables', TablesScreen);
  Router.register('users', UsersScreen);
  Router.register('access-keys', AccessKeysScreen);
  Router.register('organizations', OrganizationsScreen);
  Router.register('org-structure', OrgStructureScreen);
  Router.register('rules', RulesScreen);
  Router.register('documents', DocumentsScreen);
  Router.register('settings', SettingsScreen);
  Router.register('config-import', ConfigImportScreen);
  Router.register('takeout', TakeoutScreen);
  Router.register('audit', AuditScreen);
  Router.register('events', EventsScreen);
  Router.register('data-protection', ProtectionScreen);
  Router.register('data-catalog', DataCatalogScreen);
  Router.register('legal', LegalScreen);
  Router.register('addons', AddonsScreen);
  // Drill-down: Router.navigate('addon-app', { addonId, panelId }) z apps-home.
  Router.register('addon-app', AddonAppScreen);
  Router.register('my-accounts', MyAccountsScreen);
  Router.register('apps-home', AppsHomeScreen);
  Router.register('profile', ProfileScreen);
  Router.register('settings-user', SettingsUserScreen);
  Router.register('meeting', MeetingScreen);
  Router.register('meeting-live', MeetingLiveScreen);
  Router.register('translate',      TranslateScreen);
  Router.register('profile-report', ProfileReportScreen);
  Router.register('profile-compare', ProfileCompareScreen);
  Router.register('profile-permissions', ProfilePermissionsScreen);
  Router.register('profiling-sessions', ProfilingSessionsScreen);

  paint();
  refreshEnvironmentBadge();
  // Zmiana środowiska węzła (Ustawienia → Środowisko) bije w ten sam badge -
  // odświeżamy bez pełnego re-paint powłoki (wzorem `tf:nav-counts-stale`).
  window.addEventListener('tf:environment-changed', refreshEnvironmentBadge);

  // Po zmianie jezyka odswiezamy shell + biezacy widok zeby wszystkie label'e zostaly przelozone.
  I18n.subscribe(async () => {
    const current = Router.current();
    // Carry the parameters over: a native app instance is addressed by
    // `?instance=<addonId>`, and re-navigating without it would drop the user
    // onto the same screen with no instance to show.
    const params = Router.currentParams();
    paint();
    await Router.navigate(current ?? firstScreen, params);
    refreshEnvironmentBadge();
  });

  Router.init(firstScreen);

  // Liczniki w sidebar menu - pobieramy po zamontowaniu shellu i odswiezamy
  // co 30s. Gdy jakis endpoint nie odpowie, silently pomijamy (dedupe toastow
  // w utils.js i tak uchroni przed spam'em bledow).
  refreshNavCounts();
  setInterval(refreshNavCounts, 30000);
  // Ekrany, ktore same dodaja/usuwaja zliczane obiekty, nie moga czekac do 30 s
  // na kolejny tick - inaczej badge pokazuje nieistniejacy juz serwis.
  window.addEventListener('tf:nav-counts-stale', () => { refreshNavCounts(); });
  window.addEventListener('tf:process-task', () => { refreshNavCounts(); });

  // Addon lifecycle changes (install/enable/disable/uninstall) happen on the
  // Addons screen, which cannot reach this module-local function; without this
  // hook the sidebar stayed stale until a full page reload. Registered here,
  // beside the other shell-wide listeners, and NOT inside `paint()` - `paint()`
  // reruns on every language switch, which would stack one more listener (and
  // one more `appsListRequest` per event) each time.
  document.addEventListener('tf:apps-changed', () => { injectAddonAppsIntoSidebar(); });
}

// D1 (rozstrzygnięte, ROADMAP Z12): odznaka środowiska węzła żyje w stopce
// sidebara (obok `.user-chip`), z parytetem w `.mobile-header` - NIE w
// topbarze (aplikacja go nie ma na desktopie). PROD renderuje się kolorem
// ostrzegawczym (`--danger`), TEST bursztynowym (`--warning`), DEV neutralnym.
function paintEnvBadge(kind) {
  const label = I18n.t(`settings_environment.badge_${kind}`);
  const sidebar = document.getElementById('env-sidebar-badge');
  if (sidebar) {
    sidebar.textContent = label;
    sidebar.className = `env-sidebar-badge env-${kind}`;
    sidebar.hidden = false;
  }
  const mobile = document.getElementById('env-mobile-badge');
  if (mobile) {
    mobile.textContent = label;
    mobile.className = `env-mobile-badge env-${kind}`;
    mobile.hidden = false;
  }
}

async function refreshEnvironmentBadge() {
  const resp = await ApiBinary.one('environmentGetKindRequest').catch(() => null);
  if (resp?.kind) paintEnvBadge(resp.kind);
}

async function refreshNavCounts() {
  const badge = (id) => document.querySelector(`.nav-count[data-count-for="${id}"]`);
  const setCount = (id, n) => {
    const el = badge(id);
    if (!el) return;
    if (typeof n === 'number' && n > 0) {
      el.textContent = String(n);
      el.hidden = false;
    } else {
      el.hidden = true;
      el.textContent = '';
    }
  };
  const len = (v) => Array.isArray(v) ? v.length : (v?.length ?? 0);
  // Wszystkie zapytania przez binary WS - zero REST w refreshNavCounts.
  // Pytamy tylko o to, co jest w menu tej osoby: pytanie o liste serwisow albo
  // ludzi od kogos bez prawa do niej to odmowa w dzienniku audytu.
  // TentaBus's own DLQ-depth badge moved into its per-instance screen
  // header (W9, PLAN-APP-PLATFORM.md §3.6) - a cross-instance rollup here
  // would need one `busStatsSnapshotRequest` per installed instance and is
  // deliberately not built (no single "the bus" left to badge).
  const work = badge('my-work')
    && ApiBinary.one('processTaskListRequest', { scope: 'Mine', offset: 0, limit: 1 }).then((mine) => setCount('my-work', mine.total)).catch(() => null);
  await Promise.all([work, ...[
    ['services', 'serviceListRequest', 'services'],
    ['mesh', 'meshNodeListRequest', 'nodes'],
    ['clusters', 'clusterListRequest', 'clusters'],
    ['addons', 'addonsListRequest', 'addons'],
    ['users', 'usersListRequest', 'users'],
  ].filter(([id]) => badge(id)).map(async ([id, kind, arrayKey]) => {
    const list = await ApiBinary.list(kind, { arrayKey }).catch(() => null);
    if (list !== null) setCount(id, len(list));
  })]);
}

// Whitelista ikon w sprite (zob. www/index.html <symbol id="i-...">). Addon
// moze podac dowolny string w manifescie [application.icon]; jezeli nie pasuje
// - uzywamy generycznego "apps".
const ADDON_ICON_WHITELIST = new Set([
  'alert', 'apps', 'arrow', 'arrow-left', 'arrow-out', 'audit', 'ban',
  'bar-chart', 'bolt', 'bot', 'brain', 'branch', 'bus', 'catalog', 'chart-line',
  'chat', 'check', 'check-circle', 'chevron-down',
  'chevron-left', 'chevron-right', 'chip', 'clock', 'clock-glance', 'close',
  'cloud', 'cluster', 'code', 'collapse', 'copy', 'core', 'cpu', 'cylinder',
  'dashboard', 'database', 'desktop', 'docker', 'download', 'edit',
  'external-link', 'eye', 'file', 'file-text', 'filter', 'flask', 'flow',
  'folder', 'git', 'globe',
  'globe-grid', 'gpu', 'grid-rows', 'grip', 'home', 'home-simple', 'host',
  'iface-lan', 'iface-loop', 'iface-tb', 'iface-virt', 'iface-vpn',
  'iface-wifi', 'image', 'info', 'key', 'layers', 'line-chart', 'list', 'lock',
  'logout',
  'management', 'max', 'meeting', 'message', 'mic', 'min', 'model', 'models',
  'network', 'network-svg', 'os', 'paperclip', 'pause', 'pi', 'pin', 'play',
  'plus', 'prompt', 'puzzle', 'question', 'rag-db', 'ram', 'record',
  'record-dot', 'refresh', 'registry', 'rotate', 'rules', 'save', 'search',
  'send',
  'services', 'settings', 'share', 'shield', 'sparkle', 'speaker',
  'speaker-alt', 'star', 'stop', 'terminal', 'transform', 'trash', 'trend', 'trending-up',
  'unlock',
  'user', 'users', 'volume', 'workflow-app', 'x', 'zap',
]);

function resolveAddonIcon(raw) {
  const trimmed = String(raw ?? '').trim();
  const stripped = trimmed.startsWith('i-') ? trimmed.slice(2) : trimmed;
  if (stripped && ADDON_ICON_WHITELIST.has(stripped)) return stripped;
  return 'apps';
}

window.addEventListener('error', (e) => {
  // Benign browser notice fired when observers trigger layout in the same
  // frame (tf-tabs / chart resize observers) - not an application error.
  if (typeof e.message === 'string' && e.message.startsWith('ResizeObserver loop')) return;
  console.error('[app] uncaught:', e.error ?? e.message);
});

bootstrap().catch((err) => {
  console.error('[app] bootstrap failed', err);
  document.body.innerHTML = `<div style="padding: 2rem; color: #ef4444;">${escapeHtml(I18n.t('common.start_failed'))}</div>`;
});
