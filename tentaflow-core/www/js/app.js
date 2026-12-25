// =============================================================================
// Plik: app.js
// Opis: Punkt wejscia aplikacji. Inicjalizuje codec WASM oraz tlumaczenia,
//       weryfikuje JWT, otwiera menu napisane w Ruscie (tentaflow-console) z miejscem
//       na ekrany oraz palete polecen (Mod+K) z nawigacja platformy.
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
import { trackAppList } from '/js/lib/addon-workspace.js';
import { registerPaletteProvider, PLATFORM_SCOPE } from '/js/lib/palette-registry.js';
import { installFoldTable, foldTableInstalled } from '/js/sdk-runtime/collection-query.js';
import { initTransport } from '/js/protocol/api-binary-shim.js';
import { startOver } from '/js/lib/start-over.js';
import { showIdleWarning } from '/js/lib/idle/warning.js';
import { startIdleWatch } from '/js/lib/idle/watch.js';

import { openDoor, openMenu, rustScreen } from '/js/lib/rust-screen.js';
import DashboardScreen from '/js/modules/dashboard.js';
import ServicesScreen from '/js/modules/services.js';
import HubScreen from '/js/modules/hub.js';
import CatalogScreen from '/js/modules/catalog.js';
import MeshScreen from '/js/modules/mesh.js';
import ClustersScreen from '/js/modules/clusters.js';
import FlowsScreen from '/js/modules/flows.js';
import MyWorkScreen from '/js/modules/my-work.js';
import FlowBuilderScreen from '/js/modules/flows-builder.js';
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
import { ProtectionScreen, DataCatalogScreen } from '/js/modules/governance/index.js';
import { whileShown } from '/js/lib/session-rights.js';
import AddonsScreen from '/js/modules/addons.js';
import AddonAppScreen from '/js/modules/addon-app.js';
import MyAccountsScreen from '/js/modules/my-accounts.js';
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
    else void renderLogin();
  });

  if (!(await resumeSession())) {
    // The way in is there already when the client gave the token up, and a page that starts over has no room for one.
    if (byId('app-root')) await renderLogin();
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

/** Signing in, and a new password when the one somebody has was only lent. */
async function renderLogin() {
  if (!byId('door')) await openDoor(renderApp);
}

async function renderApp() {
  const root = byId('app-root');
  let me = await ApiBinary.one('authMeRequest').catch(() => null);
  if (me?.mustChangePassword) return renderLogin();
  if (me) initializeServiceWorker();
  const role = (me?.role ?? 'user').toLowerCase();
  // The palette folds item text and the typed query with the spec's table, so
  // "lodz" finds "Łódź" the same way a panel's List search does.
  const wasm = await codecReady;
  if (!foldTableInstalled()) installFoldTable(wasm.foldTable());
  // An auditor reads and changes nothing: the screens leave out what is marked
  // `data-write`, and no application is open to them.
  const isAuditor = me?.readyRole === 'auditor';
  const firstScreen = isAuditor ? 'audit' : 'apps-home';
  document.body.toggleAttribute('data-read-only', isAuditor);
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

  // The menu is written in Rust and knows by itself what is in it; the router
  // tells it where the person is, and shows its screens inside.
  const around = Object.assign(document.createElement('div'), { className: 'app' });
  around.append(Object.assign(document.createElement('main'), { id: 'main', className: 'main', slot: 'screen' }));
  const menu = await openMenu(around, {
    async go({ address }) {
      // A screen may refuse to be left; the menu then names the one they are on.
      if (!(await Router.open(address))) menu.at(Router.address());
    },
    small: ({ on }) => sidebarShell.setCollapsed(on),
    language: ({ code }) => I18n.setLanguage(code),
    leave: logout,
  });
  root.replaceChildren(around, document.createElement('tf-command-palette'));
  Router.onMove((address) => menu.at(address));
  sidebarShell.attach((collapsed) => menu.small(collapsed));

  registerPaletteProvider(PLATFORM_SCOPE, {
    id: 'navigation',
    label: () => I18n.t('palette.section_navigation'),
    order: 100,
    items: () => menu.places().map(([address, title, subtitle, icon]) => ({ id: address, title, subtitle, icon })),
    run: ({ id }) => Router.open(id),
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
      { id: 'logout', title: I18n.t('nav.logout'), icon: 'logout', open: logout },
    ],
    run: (entry) => entry.open(),
  });

  // Another role is another set of screens; the page starts again with it.
  whileShown(around, me, null, (next) => {
    if (next.role !== me?.role || next.readyRole !== me?.readyRole) startOver();
    me = next;
  });

  // A panel opened on reload takes its layout from this list, not from the address bar.
  const trackApps = () => trackAppList(ApiBinary.list('appsListRequest', { arrayKey: 'apps' }));
  trackApps();
  // What the menu shows and only the server knows has changed.
  document.addEventListener('tf:apps-changed', () => { trackApps(); menu.asks(); });
  for (const name of ['tf:environment-changed', 'tf:nav-counts-stale', 'tf:process-task']) window.addEventListener(name, () => menu.asks());

  Router.register('dashboard', DashboardScreen);
  Router.register('chat', rustScreen('chat'));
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
  // (`#/tentaquant?instance=…`), and the menu and the tile pass it.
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
  Router.register('apps-home', rustScreen('apps-home'));
  Router.register('profile', ProfileScreen);
  Router.register('settings-user', SettingsUserScreen);
  Router.register('meeting', MeetingScreen);
  Router.register('meeting-live', MeetingLiveScreen);
  Router.register('translate',      TranslateScreen);
  Router.register('profile-report', ProfileReportScreen);
  Router.register('profile-compare', ProfileCompareScreen);
  Router.register('profile-permissions', ProfilePermissionsScreen);
  Router.register('profiling-sessions', ProfilingSessionsScreen);

  // The menu and the current screen say everything again in the new language.
  I18n.subscribe(() => {
    menu.speaks(I18n.getLanguage());
    Router.navigate(Router.current() ?? firstScreen, Router.currentParams());
  });

  Router.init(firstScreen);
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
