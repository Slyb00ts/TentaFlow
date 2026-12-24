// ===== File: ml-studio.js - ML Studio dashboard module (project list, wizard, detail) =====
// Talks to Core over the binary protocol via MessageBody::MlStudioBody:
//   ProjectsListRequest / ProjectTypesListRequest / ProjectCreateRequest /
//   ProjectDetailRequest. Renders the project list (p00) and create wizard (p01)
//   with tf-* components only; project detail shows real backend data plus
//   type-aware tab placeholders for the later slices.
// =============================================================================

import { followCopy, trainingCopy } from './governance/training.js';
import { assess, assessmentChip, assessmentLink, entryOf, followAssessments, seesAssessments } from './data-assessment.js';
import { reviewSpeech, trainSpeech } from '/js/modules/ml-speech.js';
import { CLF_VARIANTS, FT_BASE_MODELS, RECOG_VARIANTS } from '/js/modules/ml-studio-engines.js';
import { renderEvaluationTab } from '/js/modules/ml-studio-evaluation.js';
import { datasetName, mlProblem } from '/js/modules/ml-studio-problems.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { personName } from '/js/lib/user-names.js';
import { byId, escapeHtml, escapeAttr, toast, uuidFromBytes } from '/js/utils.js';
import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import { groupName } from '/js/lib/ready-roles.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-badge.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-radio.js';
import '/js/components/tf-modal.js';
import '/js/components/tf-person-picker.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-filter-chips.js';
import '/js/components/tf-stat-card.js';
import '/js/components/tf-detail-header.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-progress-bar.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-tag-input.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-key-value.js';

// Module-local lookups in the `ml_studio` namespace; `trh` is the HTML/attribute-safe form.
const tr = (key, vars) => I18n.t(`ml_studio.${key}`, vars);
const trh = (key, vars) => escapeHtml(tr(key, vars));

/// The datasets of a project, each under the name to show.
async function listDatasets(projectId) {
  const { datasets } = await ApiBinary.one('mlStudioDatasetsListRequest', { projectId });
  return (Array.isArray(datasets) ? datasets : []).map((d) => ({ ...d, name: datasetName(d.name) }));
}

let projects = [];
let projectTypes = [];
let activeTypeFilter = 'all';
let mayWork = true;
let detailProjectId = null;
// Mesh node pool cached for the admin resources screen, so grant rows can resolve
// nodeId → hostname without a second MeshNodeList round-trip.
let resourceNodes = [];
// Cached current user (from AuthMeRequest) so the sharing screen can mark the
// "(Ty)" row and resolve self-identity for owner gating across mount/unmount.
let currentUser = null;

// Konfiguracja fine-tuningu LLM per projekt (zakładka „Model bazowy"), żeby
// zakładka „Trening" mogła odczytać wybór modelu/metody/hiperparametrów. Klucz =
// projectId. Trzymane w pamięci modułu - krótko żyjący wybór kreatora, nie stan
// backendu (ten powstaje dopiero po starcie treningu jako runId).
const ftConfig = {};

// Interwał pollingu statusu treningu FT (jeden na raz w widoku). Czyszczony przy
// każdym przełączeniu zakładki (renderPanel) i przy opuszczeniu ekranu (unmount),
// żeby żaden timer nie wisiał po wyjściu z widoku LIVE.
let ftPollTimer = null;

function stopFtPolling() {
  if (ftPollTimer !== null) {
    clearInterval(ftPollTimer);
    ftPollTimer = null;
  }
}

// Interwał pollingu statusu eksportu modelu FT do GGUF (jeden modal na raz).
// Czyszczony przy zamknięciu modala oraz w unmount, żeby żaden timer nie wisiał
// po wyjściu z widoku - analogicznie do stopFtPolling treningu live.
let ftExportPollTimer = null;

function stopFtExportPolling() {
  if (ftExportPollTimer !== null) {
    clearInterval(ftExportPollTimer);
    ftExportPollTimer = null;
  }
}

// Interwał auto-odświeżania panelu jobów ML Studio (widok „Joby"). Czyszczony
// przy opuszczeniu widoku (unmount) oraz przy ponownym wejściu, żeby nie było
// dwóch równoległych timerów odpytujących mlStudioJobsOverviewRequest.
let jobsPollTimer = null;

function stopJobsPolling() {
  if (jobsPollTimer !== null) {
    clearInterval(jobsPollTimer);
    jobsPollTimer = null;
  }
}

// Human label + sprite per project role. Owner is rendered as an accent badge,
// the rest as info badges / chips (matches p02 legend).
const ROLE_LABEL_KEY = {
  owner: 'role.owner',
  editor: 'role.editor',
  viewer: 'role.viewer',
};
const ROLE_ICON = {
  owner: 'crown',
  editor: 'edit',
  viewer: 'eye',
};

function roleLabel(role) {
  const key = ROLE_LABEL_KEY[String(role || '').toLowerCase()];
  return key ? tr(key) : (role || '-');
}

// Per-type icon (sprite id) and the placeholder tab map for the project detail.
// Slugs are the backend contract (ml_studio::models::ProjectType::slug).
const TYPE_ICON = {
  recognition: 'image',
  ft_llm: 'sparkle',
  ft_vision_audio: 'mic',
  tabular_anomaly: 'grid-rows',
  distillation: 'transform',
};

const TYPE_TABS = {
  recognition: ['Schemat', 'Dane', 'Anotacje', 'Trening', 'Treningi', 'Modele'],
  ft_llm: ['Model bazowy', 'Dane', 'Trening', 'Ewaluacja', 'Modele'],
  ft_vision_audio: ['Nagrania', 'Dane', 'Trening', 'Modele'],
  tabular_anomaly: ['Dane', 'Trenuj', 'Cechy', 'Anomalie', 'Modele'],
  // Flow destylacji: Model bazowy (student + metoda LoRA) -> Dane (teacher generuje
  // pary Q→A) -> Trening (student uczy sie na tych parach) -> Modele. Teacher
  // wybierany w Dane; osobne zakladki Nauczyciel/Uczen byly zbedne (renderowaly pustke).
  distillation: ['Model bazowy', 'Dane', 'Trening', 'Modele'],
};

// Tabs that hold nothing but work. Recognition keeps "Trening" for a viewer: it
// shows a running training live.
function isWorkTab(slug, tab) {
  return ['Model bazowy', 'Trenuj', 'Nagrania'].includes(tab) || (tab === 'Trening' && slug !== 'recognition');
}

// Tab ids are internal identifiers compared in code; the visible label comes from i18n.
const TAB_LABEL_KEY = {
  'Przegląd': 'tab.overview',
  'Schemat': 'tab.schema',
  'Dane': 'tab.data',
  'Anotacje': 'tab.annotations',
  'Trening': 'tab.training',
  'Treningi': 'tab.runs',
  'Modele': 'tab.models',
  'Model bazowy': 'tab.base_model',
  'Ewaluacja': 'tab.evaluation',
  'Trenuj': 'tab.train',
  'Cechy': 'tab.features',
  'Anomalie': 'tab.anomalies',
  'Zasoby': 'tab.resources',
};

function tabLabel(id) {
  if (id === 'Nagrania') return 'Nagrania i korekty';
  return tr(TAB_LABEL_KEY[id]);
}

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

function typeIcon(slug) {
  return TYPE_ICON[slug] || 'brain';
}

// Core sends the type catalogue with Polish texts; known slugs are translated
// here and a slug this build does not know keeps the text Core sent.
const TYPE_LABEL_KEY = {
  recognition: 'type.recognition',
  ft_llm: 'type.ft_llm',
  ft_vision_audio: 'type.ft_vision_audio',
  tabular_anomaly: 'type.tabular_anomaly',
  distillation: 'type.distillation',
};
const TYPE_DESCRIPTION_KEY = {
  recognition: 'type.recognition_desc',
  ft_llm: 'type.ft_llm_desc',
  ft_vision_audio: 'type.ft_vision_audio_desc',
  tabular_anomaly: 'type.tabular_anomaly_desc',
  distillation: 'type.distillation_desc',
};

function typeLabel(slug) {
  if (TYPE_LABEL_KEY[slug]) return tr(TYPE_LABEL_KEY[slug]);
  const t = projectTypes.find((pt) => pt.slug === slug);
  return t ? t.label : slug;
}

function typeDescription(type) {
  return TYPE_DESCRIPTION_KEY[type.slug] ? tr(TYPE_DESCRIPTION_KEY[type.slug]) : type.description;
}

// Maps a free-form backend status string onto a tf-badge tone.
// tf-badge only accepts accent/danger/success/warning/info (tf-badge.js:7).
function statusTone(status) {
  const s = String(status || '').toLowerCase();
  if (['active', 'ready', 'done', 'trained', 'gotowy'].includes(s)) return 'success';
  if (s === 'training' || s === 'running' || s === 'trening') return 'warning';
  if (s === 'error' || s === 'failed' || s === 'blad') return 'danger';
  if (s === 'draft' || s === 'szkic') return 'info';
  if (s === 'cancelled' || s === 'anulowany') return 'neutral';
  if (s === 'syncing' || s === 'cancelling') return 'info';
  return 'accent';
}

// Label key for a backend status slug, shown on the status pill. Unknown
// values fall back to the raw string so we never hide real backend states.
const STATUS_LABEL_KEY = {
  active: 'status.active',
  ready: 'status.ready',
  done: 'status.ready',
  trained: 'status.ready',
  draft: 'status.draft',
  training: 'status.training',
  running: 'status.running',
  error: 'status.error',
  failed: 'status.error',
  archived: 'status.archived',
  paused: 'status.paused',
  cancelled: 'status.cancelled',
  cancelling: 'status.cancelling',
  syncing: 'status.syncing',
};

function statusLabel(status) {
  const s = String(status || '').toLowerCase();
  if (!s) return '-';
  return STATUS_LABEL_KEY[s] ? tr(STATUS_LABEL_KEY[s]) : status;
}

const MlStudioScreen = {
  get title() { return 'ML Studio'; },

  render(params = {}) {
    if (params && params.admin === 'resources') {
      return `<div id="ml-studio-resources" class="ml-studio-resources"></div>`;
    }
    if (params && params.jobs) {
      return `<div id="ml-studio-jobs-view" class="ml-studio-jobs-view"></div>`;
    }
    if (params && params.projectId && params.share) {
      return `<div id="ml-studio-share" class="ml-studio-share"></div>`;
    }
    if (params && params.projectId) {
      return `<div id="ml-studio-detail" class="ml-studio-detail"></div>`;
    }
    if (params && params.create) {
      return `<div id="ml-studio-wizard" class="ml-studio-wizard"></div>`;
    }
    return `
      <div class="page-header">
        <div>
          <h1>${sprite('brain')} ML Studio</h1>
          <div class="sub" id="ml-studio-sub">${trh('list.subtitle')}</div>
        </div>
        <div class="actions" id="ml-studio-actions">
          <tf-button variant="ghost" icon="refresh" id="ml-studio-refresh">${trh('refresh')}</tf-button>
          <tf-button variant="outline" icon="cpu" id="ml-studio-jobs">${trh('jobs.title')}</tf-button>
          <tf-button variant="outline" icon="cloud" id="ml-studio-import" data-work-only>${trh('list.import_project')}</tf-button>
          <tf-button variant="outline" icon="external-link" id="ml-studio-import-url" data-work-only>${trh('list.import_url')}</tf-button>
          <tf-button variant="primary" icon="plus" id="ml-studio-new" data-work-only>${trh('list.new_project')}</tf-button>
        </div>
      </div>

      <tf-filter-chips id="ml-studio-filters" mode="single"></tf-filter-chips>

      <div id="ml-studio-list" class="ml-studio-list"></div>
    `;
  },

  async mount(params = {}) {
    if (params && params.admin === 'resources') {
      await showResourcesAdmin();
      return;
    }
    if (params && params.jobs) {
      await showJobsOverview();
      return;
    }
    if (params && params.projectId && params.share) {
      await showShare(params.projectId);
      return;
    }
    if (params && params.projectId) {
      await showDetail(params.projectId, { runId: params.runId, kind: params.kind });
      return;
    }
    if (params && params.create) {
      await showCreateWizard();
      return;
    }
    byId('ml-studio-refresh')?.addEventListener('click', loadAll);
    byId('ml-studio-new')?.addEventListener('click', () => Router.navigate('ml-studio', { create: '1' }));
    byId('ml-studio-jobs')?.addEventListener('click', () => Router.navigate('ml-studio', { jobs: '1' }));
    byId('ml-studio-import')?.addEventListener('click', () => openProjectImportModal());
    byId('ml-studio-import-url')?.addEventListener('click', () => openProjectRemoteImportModal());

    const filters = byId('ml-studio-filters');
    filters?.addEventListener('change', (e) => {
      activeTypeFilter = e.detail.id;
      renderList();
    });

    await loadAll();
  },

  unmount() {
    // projectTypes is the backend type catalogue (slug → label) and is cached
    // across mount/unmount so the detail view keeps real type labels instead of
    // falling back to the raw slug when entered directly via the router.
    stopFtPolling();
    stopFtExportPolling();
    stopJobsPolling();
    projects = [];
    activeTypeFilter = 'all';
    detailProjectId = null;
    resourceNodes = [];
  },
};

async function ensureProjectTypes() {
  if (projectTypes.length) return;
  try {
    const resp = await ApiBinary.one('mlStudioProjectTypesListRequest');
    projectTypes = Array.isArray(resp.types) ? resp.types : [];
  } catch (_) {
    projectTypes = [];
  }
}

async function loadAll() {
  const list = byId('ml-studio-list');
  if (list) list.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  try {
    const [typesResp, projectsResp, apps] = await Promise.all([
      ApiBinary.one('mlStudioProjectTypesListRequest'),
      ApiBinary.one('mlStudioProjectsListRequest'),
      ApiBinary.list('appsListRequest', { arrayKey: 'apps' }).catch(() => []),
      ensureCurrentUser(),
    ]);
    // The server refuses a new project to an account that may only look; without this it does so
    // after the last step of the wizard. An account that does not list the application is let try.
    const here = apps.filter((app) => app.packageId === 'ml-studio');
    mayWork = !here.length || here.some((app) => app.permissions.includes('mlstudio.write'));
    if (!mayWork) document.querySelectorAll('#ml-studio-actions [data-work-only]').forEach((el) => el.remove());
    projectTypes = Array.isArray(typesResp.types) ? typesResp.types : [];
    projects = Array.isArray(projectsResp.projects) ? projectsResp.projects : [];
    renderAdminEntry();
    renderFilters();
    renderList();
    const sub = byId('ml-studio-sub');
    if (sub) {
      const owned = projects.filter(isOwnerProject).length;
      const shared = projects.length - owned;
      sub.textContent = tr('list.sub_counts', { owned, shared });
    }
  } catch (err) {
    projects = [];
    if (list) {
      list.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('list.load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      const retry = document.createElement('tf-button');
      retry.setAttribute('variant', 'primary');
      retry.textContent = tr('retry');
      retry.addEventListener('click', loadAll);
      empty.appendChild(retry);
      list.appendChild(empty);
    }
    toast(`ML Studio: ${mlProblem(err)}`, 'error');
  }
}

function renderFilters() {
  const el = byId('ml-studio-filters');
  if (!el) return;
  const all = { id: 'all', label: tr('list.filter_all'), icon: 'list', count: projects.length, active: activeTypeFilter === 'all' };
  const typeFilters = projectTypes.map((t) => ({
    id: t.slug,
    label: typeLabel(t.slug),
    icon: typeIcon(t.slug),
    count: projects.filter((p) => p.projectType === t.slug).length,
    active: activeTypeFilter === t.slug,
  }));
  el.filters = [all, ...typeFilters];
}

function projectType(p) {
  return p.projectType ?? '';
}

function projectId(p) {
  return p.projectId ?? '';
}

// Inicjały do awatara member-chip. Działa dla nazwy wyświetlanej z wielu słów
// ("Anna Kowalska" → "AK") oraz dla identyfikatorów/tokenów typu "user-1a2b".
// Bierzemy pierwsze litery maks. dwóch pierwszych słów, a dla jednego słowa
// (lub UUID bez separatorów) dwa pierwsze znaki.
function initialsFromId(id) {
  const s = String(id || '').trim();
  if (!s) return '?';
  const words = s.split(/\s+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  const parts = s.split(/[-_]+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return s.slice(0, 2).toUpperCase();
}

// Ownership flag straight from the backend (ProjectsListResponse / detail carry
// `isOwner`). Falls back to comparing the project `role` to "owner" when the
// flag is absent so the split still works against older payloads.
function isOwnerProject(p) {
  if (typeof p.isOwner === 'boolean') return p.isOwner;
  return String(p.role || '').toLowerCase() === 'owner';
}

function projectRole(p) {
  return String(p.role ?? '').toLowerCase();
}

// A viewer only looks: the server refuses them every change, computation and
// export, so nothing that starts one may stand on the screen.
function canEditProject(p) {
  return isOwnerProject(p) || projectRole(p) === 'editor';
}

// Takes the parts marked `data-editor-only` out of `root` for a viewer.
function keepOnlyLooking(root, p) {
  if (canEditProject(p)) return;
  root?.querySelectorAll('[data-editor-only]').forEach((el) => el.remove());
}

async function ensureCurrentUser() {
  if (currentUser) return currentUser;
  try {
    currentUser = await ApiBinary.one('authMeRequest');
  } catch (_) {
    currentUser = null;
  }
  return currentUser;
}

// authMe niesie userId jako 16 SUROWYCH BAJTÓW, a członkowie projektu mają
// user_id jako kanoniczny string UUID - bez konwersji porównanie uid === selfId
// nigdy by nie pasowało, więc tu zamieniamy bajty na kanoniczny UUID.
function currentUserId() {
  if (!currentUser) return '';
  const raw = currentUser.userId ?? '';
  if (raw == null) return '';
  if (typeof raw === 'string') return raw.trim();
  let bytes = null;
  if (raw instanceof Uint8Array) {
    bytes = raw;
  } else if (raw instanceof ArrayBuffer) {
    bytes = new Uint8Array(raw);
  } else if (Array.isArray(raw)) {
    bytes = raw;
  }
  if (bytes && bytes.length === 16) return uuidFromBytes(bytes);
  return String(raw);
}

// Admin gating mirrors app.js: role comes from AuthMeRequest, admin === 'admin'.
// The resource allocation screen (§11.3) is admin-only; project members only
// read their own project's grants via mlStudioProjectResourcesRequest.
function isCurrentUserAdmin() {
  return String(currentUser?.role ?? '').toLowerCase() === 'admin';
}

// Adds the "Administracja › Zasoby" entry to the project list header - only for
// admins. Inserted once `currentUser` is known (after loadAll resolves AuthMe).
function renderAdminEntry() {
  const actions = byId('ml-studio-actions');
  if (!actions || !isCurrentUserAdmin()) return;
  if (byId('ml-studio-admin-resources')) return;
  const btn = document.createElement('tf-button');
  btn.id = 'ml-studio-admin-resources';
  btn.setAttribute('variant', 'outline');
  btn.setAttribute('icon', 'host');
  btn.textContent = tr('list.admin_resources');
  btn.addEventListener('click', () => Router.navigate('ml-studio', { admin: 'resources' }));
  actions.insertBefore(btn, actions.firstChild);
}

function renderList() {
  const host = byId('ml-studio-list');
  if (!host) return;

  const visible = activeTypeFilter === 'all'
    ? projects
    : projects.filter((p) => projectType(p) === activeTypeFilter);

  if (!visible.length) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'brain');
    empty.setAttribute('title', tr(projects.length ? 'list.empty_for_type' : 'list.empty'));
    empty.setAttribute('message', tr(mayWork ? 'list.empty_message' : 'list.empty_view'));
    host.appendChild(empty);
    if (!mayWork) return;
    const btn = document.createElement('tf-button');
    btn.setAttribute('variant', 'primary');
    btn.setAttribute('icon', 'plus');
    btn.textContent = tr('list.new_project');
    btn.addEventListener('click', () => Router.navigate('ml-studio', { create: '1' }));
    empty.appendChild(btn);
    return;
  }

  const mine = visible.filter(isOwnerProject);
  const shared = visible.filter((p) => !isOwnerProject(p));

  // "Moje projekty" pokazuje kartę „Nowy projekt" każdemu, kto może pracować;
  // sekcja „Udostępnione mi" pojawia się tylko gdy są jakieś projekty z rolą gościa.
  let html = '';
  if (mayWork || mine.length) {
    html += sectionHead('crown', tr('list.section_mine'), mine.length, 'accent',
      tr('list.section_mine_sub'));
    html += `<div class="ml-studio-grid">${mine.map((p) => projectCard(p, true)).join('')}${mayWork ? newProjectCard() : ''}</div>`;
  }

  if (shared.length) {
    html += sectionHead('share', tr('list.section_shared'), shared.length, 'info',
      tr('list.section_shared_sub'));
    html += `<div class="ml-studio-grid">${shared.map((p) => projectCard(p, false)).join('')}</div>`;
  }

  host.innerHTML = html;

  host.querySelectorAll('[data-share-id]').forEach((el) => {
    el.addEventListener('click', (e) => {
      e.stopPropagation();
      Router.navigate('ml-studio', { projectId: el.dataset.shareId, share: true });
    });
  });
  host.querySelectorAll('[data-project-id]').forEach((el) => {
    el.addEventListener('click', () => {
      Router.navigate('ml-studio', { projectId: el.dataset.projectId });
    });
  });
  host.querySelector('[data-new-project]')?.addEventListener('click', () => Router.navigate('ml-studio', { create: '1' }));
}

function sectionHead(icon, title, count, tone, sub) {
  return `
    <div class="ml-studio-section-head">
      <h3>${sprite(icon)} ${escapeHtml(title)}</h3>
      <tf-badge tone="${escapeAttr(tone)}" value="${count}"></tf-badge>
      <span class="ml-studio-section-sub">${escapeHtml(sub)}</span>
    </div>
  `;
}

function projectCard(p, owned) {
  const id = projectId(p);
  const slug = projectType(p);
  const datasetCount = p.datasetCount ?? 0;
  const modelCount = p.modelCount ?? 0;
  const trainingCount = p.trainingCount ?? 0;
  const updated = formatRelative(p.updatedAt);

  // Owner strip: "Właściciel: Ty" with a share action for my projects; the
  // guest role chip (Edytor/Przeglądający) for shared-with-me projects.
  let ownerStrip;
  let shareBtn = '';
  if (owned) {
    ownerStrip = `<div class="ml-studio-card-owner">${sprite('crown')} ${trh('list.owner_you')}</div>`;
    shareBtn = `<tf-button variant="ghost" size="sm" icon="share" class="ml-studio-card-share" data-share-id="${escapeAttr(id)}" title="${trh('list.share_project')}" aria-label="${trh('list.share_project')}"></tf-button>`;
  } else {
    const role = projectRole(p);
    ownerStrip = `<div class="ml-studio-card-owner">${sprite('crown')} ${trh('list.owner_named', { name: personName(p.ownerName, p.ownerUserId) })}
      <tf-chip status="info" icon="${escapeAttr(ROLE_ICON[role] || 'eye')}" label="${escapeAttr(roleLabel(role))}"></tf-chip></div>`;
  }

  return `
    <article class="ml-studio-card" data-project-id="${escapeAttr(id)}">
      ${shareBtn}
      <div class="ml-studio-card-top">
        <div class="ml-studio-card-ico">${sprite(typeIcon(slug))}</div>
        <div class="ml-studio-card-id">
          <div class="ml-studio-card-name">${escapeHtml(p.name || tr('unnamed'))}</div>
          <div class="ml-studio-card-type">${escapeHtml(typeLabel(slug))}</div>
        </div>
        <tf-badge tone="${statusTone(p.status)}" value="${escapeAttr(statusLabel(p.status))}"></tf-badge>
      </div>
      ${ownerStrip}
      <p class="ml-studio-card-desc">${escapeHtml(p.description || tr('list.no_description'))}</p>
      <div class="ml-studio-card-stats">
        <div class="ml-studio-stat"><div class="v">${datasetCount}</div><div class="l">${trh('list.stat_datasets')}</div></div>
        <div class="ml-studio-stat"><div class="v">${modelCount}</div><div class="l">${trh('list.stat_models')}</div></div>
        <div class="ml-studio-stat"><div class="v">${trainingCount}</div><div class="l">${trh('list.stat_runs')}</div></div>
      </div>
      <div class="ml-studio-card-foot">
        <span class="ml-studio-card-meta">${sprite('clock')} ${trh('list.edited', { when: updated })}</span>
      </div>
    </article>
  `;
}

function newProjectCard() {
  return `
    <tf-button variant="outline" full-width class="ml-studio-new" data-new-project>
      <span class="ml-studio-new-ico">${sprite('plus')}</span>
      <span class="ml-studio-new-body">
        <span class="ml-studio-new-title">${trh('list.new_project')}</span>
        <span class="ml-studio-new-sub">${trh('list.new_project_sub')}</span>
      </span>
    </tf-button>
  `;
}

// =============================================================================
// Kreator projektu (p01) - 4-krokowy wizard: nazwa/opis → typ → dane → podsumowanie.
// Typ projektu determinuje dalsze kroki WEWNĄTRZ projektu (TYPE_TABS), więc krok 2
// pokazuje edukacyjną mapę "co dalej". Stan żyje lokalnie w domknięciu, dzięki czemu
// re-render kroku zachowuje wpisane wartości.
// =============================================================================

// Typy fine-tuningowe wybierają model bazowy/nauczyciela dopiero w samym projekcie,
// nie w kreatorze - krok 4 dodaje dla nich osobną notkę zamiast udawać wybór modelu.
const FT_TYPES = new Set(['ft_llm', 'ft_vision_audio', 'distillation']);

async function showCreateWizard() {
  const host = byId('ml-studio-wizard');
  if (!host) return;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

  await ensureProjectTypes();
  if (!projectTypes.length) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('wizard.types_unavailable'));
    empty.setAttribute('message', tr('wizard.types_unavailable_message'));
    const back = document.createElement('tf-button');
    back.setAttribute('variant', 'primary');
    back.textContent = tr('wizard.back_to_projects');
    back.addEventListener('click', () => Router.navigate('ml-studio'));
    empty.appendChild(back);
    host.appendChild(empty);
    return;
  }

  const state = {
    step: 1,
    name: '',
    description: '',
    type: projectTypes[0].slug,
    file: null,
  };

  const STEP_META = [
    { label: tr('wizard.step_name'), desc: tr('wizard.step_n', { n: 1 }) },
    { label: tr('wizard.step_type'), desc: tr('wizard.step_n', { n: 2 }) },
    { label: tr('wizard.step_data'), desc: tr('wizard.step_n', { n: 3 }) },
    { label: tr('wizard.step_schema'), desc: tr('wizard.step_n', { n: 4 }) },
  ];

  host.innerHTML = `
    <div class="ml-studio-detail-top">
      <div class="ml-studio-breadcrumb">
        <span class="ml-studio-crumb">ML Studio</span>
        ${sprite('chevron-right')}
        <span class="ml-studio-crumb current">${trh('list.new_project')}</span>
      </div>
    </div>

    <section class="ml-studio-wizard-card">
      <div id="ml-studio-stepper" class="ml-studio-stepper"></div>
      <div id="ml-studio-wizard-body" class="ml-studio-wizard-body"></div>
      <div id="ml-studio-wizard-actions" class="ml-studio-wizard-actions"></div>
    </section>
  `;

  const stepperEl = byId('ml-studio-stepper');
  const bodyEl = byId('ml-studio-wizard-body');
  const actionsEl = byId('ml-studio-wizard-actions');

  // Plan kroków wewnątrz projektu dla wybranego typu - używany i w mapie "co dalej"
  // (krok 2), i w podsumowaniu (krok 4). To realny TYPE_TABS, nie wymyślona lista.
  function typePlan(slug) {
    return TYPE_TABS[slug] || ['Dane', 'Trening', 'Modele'];
  }

  function planFlowHtml(slug) {
    return typePlan(slug)
      .map((s) => `<span class="ml-studio-ns-pill">${escapeHtml(tabLabel(s))}</span>`)
      .join(`<span class="ml-studio-ns-arrow">${sprite('chevron-right')}</span>`);
  }

  function renderStepper() {
    stepperEl.innerHTML = STEP_META.map((m, i) => {
      const n = i + 1;
      const stateClass = n < state.step ? 'ml-studio-step--done'
        : n === state.step ? 'ml-studio-step--active' : '';
      const numInner = n < state.step ? sprite('check') : String(n);
      const lineClass = n < state.step ? 'ml-studio-s-line--done' : '';
      const line = i < STEP_META.length - 1
        ? `<div class="ml-studio-s-line ${lineClass}"></div>` : '';
      return `
        <div class="ml-studio-step ${stateClass}">
          <div class="ml-studio-step-num">${numInner}</div>
          <div class="ml-studio-step-meta">
            <div class="ml-studio-s-label">${escapeHtml(m.label)}</div>
            <div class="ml-studio-s-desc">${escapeHtml(m.desc)}</div>
          </div>
        </div>
        ${line}
      `;
    }).join('');
  }

  // Krok 2 - panel "co dalej" pod kafelkami: aktualizuje się przy zmianie typu.
  function renderNextSteps() {
    const panel = byId('ml-studio-wiz-nextsteps');
    if (!panel) return;
    const lbl = typeLabel(state.type);
    panel.innerHTML = `
      <div class="ml-studio-ns-title">${sprite('info')} ${trh('wizard.next_for_type', { type: lbl })}</div>
      <div class="ml-studio-ns-flow">${planFlowHtml(state.type)}</div>
      <p class="ml-studio-ns-note">${trh('wizard.type_note')}</p>
    `;
  }

  function renderStep() {
    if (state.step === 1) {
      bodyEl.innerHTML = `
        <div class="ml-studio-form">
          <tf-input id="ml-studio-wiz-name" label="${trh('wizard.project_name')}" required
            placeholder="${trh('wizard.project_name_placeholder')}" value="${escapeAttr(state.name)}"></tf-input>
          <tf-textarea id="ml-studio-wiz-desc" label="${escapeAttr(I18n.t('common.description'))}" rows="3"
            placeholder="${trh('wizard.description_placeholder')}" value="${escapeAttr(state.description)}"></tf-textarea>
        </div>
      `;
      byId('ml-studio-wiz-name')?.addEventListener('input', (e) => { state.name = e.target.value; });
      byId('ml-studio-wiz-desc')?.addEventListener('input', (e) => { state.description = e.target.value; });
      return;
    }

    if (state.step === 2) {
      bodyEl.innerHTML = `
        <div class="ml-studio-type-field">
          <tf-radio-group id="ml-studio-wiz-types" name="ml-studio-wiz-type" cards
            value="${escapeAttr(state.type)}">
            ${projectTypes.map((t) => `
              <tf-radio card value="${escapeAttr(t.slug)}">
                <span class="tf-radio-card-group__icon">${sprite(typeIcon(t.slug))}</span>
                <span class="tf-radio-card-group__body">
                  <span class="tf-radio-card-group__title">${escapeHtml(typeLabel(t.slug))}</span>
                  <span class="tf-radio-card-group__description">${escapeHtml(typeDescription(t))}</span>
                </span>
              </tf-radio>
            `).join('')}
          </tf-radio-group>
        </div>
        <div id="ml-studio-wiz-nextsteps" class="ml-studio-next-steps"></div>
      `;
      // tf-radio-group emituje `change` z detail.value (tf-radio.js).
      byId('ml-studio-wiz-types')?.addEventListener('change', (e) => {
        state.type = e.detail?.value || state.type;
        renderNextSteps();
      });
      renderNextSteps();
      return;
    }

    if (state.step === 3) {
      const hasFile = !!state.file;
      bodyEl.innerHTML = `
        <div class="ml-studio-wiz-data">
          <tf-file-input id="ml-studio-wiz-file" accept=".csv,.xlsx"
            label="${trh('drop_file')}"></tf-file-input>
          <div id="ml-studio-wiz-file-info" class="ml-studio-wiz-file-info" ${hasFile ? '' : 'hidden'}></div>
          <div class="ml-studio-wiz-sources">
            <tf-chip status="ok" icon="check" label="CSV"></tf-chip>
            <tf-chip status="ok" icon="check" label="XLSX"></tf-chip>
            <tf-chip status="info" label="${trh('wizard.source_db_soon')}" class="ml-studio-wiz-source-soon"></tf-chip>
            <tf-chip status="info" label="${trh('wizard.source_api_soon')}" class="ml-studio-wiz-source-soon"></tf-chip>
          </div>
          <p class="ml-studio-wiz-hint">${sprite('info')} ${trh('wizard.data_optional_hint')}</p>
        </div>
      `;
      const fileInfo = byId('ml-studio-wiz-file-info');
      const renderFileInfo = () => {
        if (!state.file) { fileInfo.hidden = true; fileInfo.innerHTML = ''; return; }
        fileInfo.hidden = false;
        fileInfo.innerHTML = `
          <span class="ml-studio-wiz-file-name">${sprite('database')} ${escapeHtml(state.file.name)}</span>
          <span class="ml-studio-wiz-file-size">${formatFileSize(state.file.size)}</span>
          <tf-button variant="ghost" size="sm" icon="trash" id="ml-studio-wiz-file-remove">${escapeHtml(I18n.t('common.delete'))}</tf-button>
        `;
        byId('ml-studio-wiz-file-remove')?.addEventListener('click', () => {
          state.file = null;
          renderFileInfo();
        });
      };
      // tf-file-input emituje `change` z detail.files (FileList) - tf-file-input.js.
      byId('ml-studio-wiz-file')?.addEventListener('change', (e) => {
        const files = e.detail?.files;
        state.file = files && files.length ? files[0] : null;
        renderFileInfo();
      });
      renderFileInfo();
      return;
    }

    // Krok 4 - podsumowanie. Zero fałszywych kontrolek: schemat kolumn wykrywa się
    // dopiero z pliku po utworzeniu projektu (zakładka Dane), więc piszemy to wprost.
    const dataStatus = state.file
      ? tr('wizard.data_file', { name: state.file.name, size: formatFileSize(state.file.size) })
      : tr('wizard.data_later');
    const ftNote = FT_TYPES.has(state.type)
      ? `<div class="ml-studio-wiz-summary-note">${sprite('info')} ${
          state.type === 'distillation'
            ? trh('wizard.ft_note_distillation')
            : trh('wizard.ft_note')
        }</div>`
      : '';
    bodyEl.innerHTML = `
      <div class="ml-studio-wiz-summary">
        <div class="ml-studio-wiz-summary-title">${sprite('check')} ${trh('wizard.summary_title')}</div>
        <dl class="ml-studio-wiz-summary-list">
          <dt>${trh('wizard.project_name')}</dt>
          <dd>${escapeHtml(state.name || '-')}</dd>
          <dt>${trh('wizard.step_type')}</dt>
          <dd><tf-badge tone="accent" value="${escapeAttr(typeLabel(state.type))}"></tf-badge></dd>
          <dt>${trh('wizard.step_plan')}</dt>
          <dd><div class="ml-studio-ns-flow">${planFlowHtml(state.type)}</div></dd>
          <dt>${trh('tab.data')}</dt>
          <dd>${escapeHtml(dataStatus)}</dd>
        </dl>
        ${ftNote}
        <p class="ml-studio-wiz-hint">${sprite('info')} ${trh('wizard.schema_hint')}</p>
      </div>
    `;
  }

  function renderActions() {
    const isFirst = state.step === 1;
    const isLast = state.step === 4;
    actionsEl.innerHTML = `
      <tf-button variant="ghost" id="ml-studio-wiz-cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <div class="ml-studio-wiz-actions-right">
        <tf-button variant="ghost" icon="chevron-left" id="ml-studio-wiz-back" ${isFirst ? 'disabled' : ''}>${escapeHtml(I18n.t('common.back'))}</tf-button>
        ${isLast
          ? `<tf-button variant="primary" icon="check" id="ml-studio-wiz-create">${trh('wizard.create')}</tf-button>`
          : `<tf-button variant="primary" trailing-icon="chevron-right" id="ml-studio-wiz-next">${escapeHtml(I18n.t('common.next'))}</tf-button>`}
      </div>
    `;
    byId('ml-studio-wiz-cancel')?.addEventListener('click', () => Router.navigate('ml-studio'));
    byId('ml-studio-wiz-back')?.addEventListener('click', () => {
      if (state.step > 1) { state.step -= 1; renderAll(); }
    });
    byId('ml-studio-wiz-next')?.addEventListener('click', () => {
      if (state.step === 1 && !state.name.trim()) {
        toast(tr('wizard.name_required'), 'error');
        return;
      }
      state.step += 1;
      renderAll();
    });
    byId('ml-studio-wiz-create')?.addEventListener('click', createFromWizard);
  }

  async function createFromWizard() {
    const createBtn = byId('ml-studio-wiz-create');
    if (!state.name.trim()) {
      state.step = 1;
      renderAll();
      toast(tr('wizard.name_required'), 'error');
      return;
    }
    createBtn?.setAttribute('loading', '');
    createBtn?.setAttribute('disabled', '');
    try {
      const resp = await ApiBinary.one('mlStudioProjectCreateRequest', {
        name: state.name.trim(),
        description: state.description.trim(),
        projectType: state.type,
      });
      const created = resp.project || {};
      const newId = created.projectId;
      if (state.file && newId) {
        await uploadDataset(newId, state.file);
      }
      toast(tr('wizard.created'), 'success');
      if (newId) Router.navigate('ml-studio', { projectId: newId });
      else Router.navigate('ml-studio');
    } catch (err) {
      createBtn?.removeAttribute('loading');
      createBtn?.removeAttribute('disabled');
      toast(tr('wizard.create_failed', { error: mlProblem(err) }), 'error');
    }
  }

  function renderAll() {
    renderStepper();
    renderStep();
    renderActions();
  }

  renderAll();
}

function formatFileSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '-';
  if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 1 })} MB`;
  if (n >= 1024) return `${(n / 1024).toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 1 })} KB`;
  return `${formatNumber(n)} B`;
}

async function showDetail(projectId, focus = {}) {
  detailProjectId = projectId;
  const host = byId('ml-studio-detail');
  if (!host) return;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

  try {
    const [resp] = await Promise.all([
      ApiBinary.one('mlStudioProjectDetailRequest', { projectId }),
      ensureProjectTypes(),
      ensureCurrentUser(),
    ]);
    const p = resp.project || {};
    renderDetail(host, p, focus);
  } catch (err) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('detail.load_failed'));
    empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
    const back = document.createElement('tf-button');
    back.setAttribute('variant', 'primary');
    back.textContent = tr('detail.back_to_list');
    back.addEventListener('click', () => Router.navigate('ml-studio'));
    empty.appendChild(back);
    host.appendChild(empty);
    toast(`ML Studio: ${mlProblem(err)}`, 'error');
  }
}

function renderDetail(host, p, focus = {}) {
  const slug = p.projectType ?? '';
  // Wejście „w szczegóły joba" z panelu Joby: przekazany runId ma otworzyć
  // zakładkę Trening i wznowić dla niego widok LIVE (zamiast formularza startu).
  // Konsumowane jednorazowo - kolejne ręczne wejścia w Trening pokażą już setup.
  const focusRunId = focus && focus.runId ? String(focus.runId) : '';
  let focusKind = focus && focus.kind ? String(focus.kind) : '';
  let pendingFocusRunId = focusRunId;
  // "Przegląd" jest zawsze pierwszą zakładką (stan projektu na jednym ekranie),
  // a "Zasoby" zawsze ostatnią (§11.3 - zasoby mesh przydzielone projektowi).
  // Żaden wpis TYPE_TABS nie zawiera "Przegląd", więc bez duplikatów.
  const editor = canEditProject(p);
  const tabs = ['Przegląd', ...(TYPE_TABS[slug] || ['Dane', 'Treningi', 'Modele']), 'Zasoby']
    .filter((tab) => editor || !isWorkTab(slug, tab));
  const recognition = slug === 'recognition';

  // Per-tab indices used for tab counts (set once recog metrics resolve) and
  // for the header action buttons that jump straight into a sibling tab.
  const tabIndex = (label) => tabs.indexOf(label);

  // Header badges: project type, created-at provenance, schema size and mesh
  // sync state. Synced is signalled by the backend `synced`/`isShared` flag.
  const createdRel = formatRelative(p.createdAt);
  const synced = p.synced === true;
  const headerBadges = [
    `<tf-chip status="accent" icon="${escapeAttr(typeIcon(slug))}" label="${trh('detail.chip_type', { type: typeLabel(slug) })}"></tf-chip>`,
    createdRel !== '-' ? `<tf-chip icon="clock" label="${trh('detail.chip_created', { when: createdRel })}"></tf-chip>` : '',
    `<tf-chip status="info" icon="grid-2x2" label="${trh('detail.chip_schema_none')}"></tf-chip>`,
    synced ? `<tf-chip status="ok" icon="network" label="${trh('detail.chip_synced')}"></tf-chip>` : '',
  ].join('');

  // Recognition gets data-centric header actions (add photos → Dane, annotate →
  // Anotacje); other types keep the owner-only access action.
  const headerActions = recognition
    ? !editor ? '' : `<span slot="actions">
         <tf-button variant="outline" icon="plus" id="ml-studio-hdr-data">${trh('detail.add_photos')}</tf-button>
         <tf-button variant="primary" icon="edit" id="ml-studio-hdr-annot">${trh('detail.annotate')}</tf-button>
       </span>`
    : (isOwnerProject(p)
      ? `<span slot="actions"><tf-button variant="outline" icon="share" id="ml-studio-manage-access">${trh('manage_access')}</tf-button></span>`
      : '');

  host.innerHTML = `
    <div class="ml-studio-detail-top">
      <tf-button variant="ghost" icon="chevron-left" id="ml-studio-back">${trh('detail.back_projects')}</tf-button>
    </div>

    <tf-detail-header
      title="${escapeAttr(p.name || tr('unnamed'))}"
      subtitle="${escapeAttr(p.description || typeLabel(slug))}"
      icon="${escapeAttr(typeIcon(slug))}">
      <span slot="badges" id="ml-studio-hdr-badges">
        <tf-badge tone="${statusTone(p.status)}" value="${escapeAttr(statusLabel(p.status))}"></tf-badge>
        ${headerBadges}
      </span>
      ${headerActions}
    </tf-detail-header>

    <tf-tabs id="ml-studio-tabs" scroll-arrows value="ml-tab-0">
      ${tabs.map((t, i) => `<tf-tab id="ml-tab-${i}" label="${escapeAttr(tabLabel(t))}"></tf-tab>`).join('')}
    </tf-tabs>

    <div id="ml-studio-tab-panel" class="ml-studio-tab-panel"></div>
  `;

  byId('ml-studio-back')?.addEventListener('click', () => Router.navigate('ml-studio'));
  byId('ml-studio-manage-access')?.addEventListener('click', () => {
    Router.navigate('ml-studio', { projectId: projectId(p), share: true });
  });
  byId('ml-studio-hdr-data')?.addEventListener('click', () => selectTab('Dane'));
  byId('ml-studio-hdr-annot')?.addEventListener('click', () => selectTab('Anotacje'));

  // Recognition tab counts + header schema badge come from the COCO dataset, so
  // they are resolved once asynchronously and patched into the already-rendered
  // header/tabs (degrades silently when unavailable).
  if (recognition) {
    fetchRecogStats(projectId(p)).then((stats) => {
      if (!stats) return;
      const setCount = (label, value) => {
        const i = tabIndex(label);
        if (i >= 0 && value != null) byId('ml-tab-' + i)?.setAttribute('count', String(value));
      };
      setCount('Dane', stats.images);
      if (stats.images) setCount('Anotacje', `${stats.annotated}/${stats.images}`);
      const schemaBadge = byId('ml-studio-hdr-badges')?.querySelector('tf-chip[icon="grid-2x2"]');
      if (schemaBadge && stats.classes != null) {
        schemaBadge.setAttribute('label', tr('detail.chip_schema_classes', { count: stats.classes }));
      }
    });
  }

  const tabsEl = byId('ml-studio-tabs');
  // Pozwala skrótom z zakładki "Przegląd" przełączać aktywną zakładkę:
  // tf-tabs przyjmuje value="ml-tab-N" i sam wyemituje `change`, ale tutaj
  // wołamy renderPanel wprost, bo ustawienie value nie zawsze re-emituje event.
  // `focus` (opcjonalne) pozwala wejść w zakładkę Trening z konkretnym runem -
  // tak historia treningów otwiera podgląd trwającego joba.
  const selectTab = (label, focusRun = null) => {
    const i = tabs.indexOf(label);
    if (i < 0) return;
    if (focusRun && focusRun.runId) {
      pendingFocusRunId = String(focusRun.runId);
      focusKind = String(focusRun.kind || '');
    }
    const el = byId('ml-studio-tabs');
    if (el) el.value = 'ml-tab-' + i;
    renderPanel('ml-tab-' + i);
  };
  const renderPanel = (tabId) => {
    const panel = byId('ml-studio-tab-panel');
    if (!panel) return;
    // Każde przełączenie zakładki zatrzymuje polling treningu FT oraz eksportu
    // GGUF - żaden interwał nie przeżywa wyjścia z zakładki.
    stopFtPolling();
    stopFtExportPolling();
    const idx = Number(String(tabId ?? '').replace('ml-tab-', ''));
    const label = tabs[Number.isNaN(idx) ? 0 : idx] || tabs[0];
    if (label === 'Przegląd') {
      renderOverviewTab(panel, p, { tabs, selectTab });
      return;
    }
    if (slug === 'ft_vision_audio' && label === 'Nagrania') {
      void reviewSpeech(panel, projectId(p));
      return;
    }
    if (slug === 'ft_vision_audio' && label === 'Trening') {
      void trainSpeech(panel, projectId(p), isOwnerProject(p));
      return;
    }
    if (label === 'Model bazowy' && (slug === 'ft_llm' || slug === 'distillation')) {
      renderFtModelTab(panel, p);
      return;
    }
    if (label === 'Schemat' && slug === 'recognition') {
      renderRecogSchemaTab(panel, p, { selectTab });
      return;
    }
    if (label === 'Trening' && slug === 'recognition') {
      const opts = { selectTab };
      if (pendingFocusRunId) {
        opts.focusRunId = pendingFocusRunId;
        opts.focusKind = focusKind;
        pendingFocusRunId = '';
      }
      renderRecogTrainTab(panel, p, opts);
      return;
    }
    if (label === 'Dane' && slug === 'recognition') {
      renderRecogDataTab(panel, p);
      return;
    }
    if (label === 'Anotacje' && slug === 'recognition') {
      renderRecogAnnotateTab(panel, p);
      return;
    }
    if (label === 'Dane' && slug === 'distillation') {
      renderDistillDataTab(panel, p);
      return;
    }
    if (label === 'Dane') {
      renderDataTab(panel, p);
      return;
    }
    if (label === 'Trening' && (slug === 'ft_llm' || slug === 'distillation')) {
      renderFtTrainTab(panel, p, { selectTab });
      return;
    }
    if (label === 'Ewaluacja') {
      void renderEvaluationTab(panel, projectId(p));
      return;
    }
    if (label === 'Trenuj') {
      renderTrainTab(panel, projectId(p));
      return;
    }
    if (label === 'Modele') {
      renderModelsTab(panel, p);
      return;
    }
    if (label === 'Treningi') {
      renderRunsTab(panel, p, { selectTab });
      return;
    }
    if (label === 'Zasoby') {
      renderResourcesTab(panel, projectId(p));
      return;
    }
    panel.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', typeIcon(slug));
    empty.setAttribute('title', tabLabel(label));
    empty.setAttribute('message', tr('detail.tab_pending'));
    panel.appendChild(empty);
  };
  // tf-tabs re-emits the selection as `change` with detail.value = tab id
  // (tf-tabs.js:316-319); the underlying tf-tab fires tf-tab-click with
  // detail.id (tf-tabs.js:81-84). We bind the higher-level `change`.
  tabsEl?.addEventListener('change', (e) => {
    renderPanel(e.detail?.value);
  });
  // Domyślnie „Przegląd"; przy wejściu w szczegóły joba - od razu „Trening"
  // (wznowienie widoku LIVE dla przekazanego runId).
  const initialTab = (focusRunId && tabs.indexOf('Trening') >= 0) ? 'Trening' : 'Przegląd';
  if (initialTab !== 'Przegląd') selectTab(initialTab);
  else renderPanel('ml-tab-0');
}

// =============================================================================
// Zakładka "Przegląd" - stan projektu na jednym ekranie: KPI z pochodzeniem,
// członkowie, przydzielone zasoby mesh, ostatnie joby, modele projektu i skróty
// do pozostałych zakładek. Każde wywołanie API jest izolowane w try/catch, więc
// niedostępny endpoint degraduje do pustej sekcji zamiast wywalać całą zakładkę.
// =============================================================================

// Status joba/modelu → para {tone, label} dla tf-badge. Reużywa istniejących
// helperów statusTone/statusLabel, ale domyka kilka slugów specyficznych dla
// jobów treningowych (succeeded/finished), których nie pokrywa STATUS_LABEL_KEY.
function runBadge(status) {
  const s = String(status || '').toLowerCase();
  if (s === 'succeeded' || s === 'finished' || s === 'completed') return { tone: 'success', label: tr('status.ready') };
  return { tone: statusTone(s), label: statusLabel(s) };
}

// Parse a metrics-bearing JSON blob (string or object) into a plain object,
// tolerating the snake/camel field pair. Returns {} when unparseable.
function parseMetrics(raw) {
  if (!raw) return {};
  let m = raw;
  if (typeof m === 'string') { try { m = JSON.parse(m); } catch (_) { return {}; } }
  return (m && typeof m === 'object') ? m : {};
}

function metricNum(m, ...keys) {
  for (const k of keys) {
    const v = m[k];
    if (v != null && Number.isFinite(Number(v))) return Number(v);
  }
  return null;
}

// Progress + headline result for a training run row. `done` drives the green
// progress style; `metric` (if present) becomes the success chip text. Falls
// back to a 0/100 % bar derived only from the run status when no numbers exist.
function runProgressMeta(r) {
  const m = parseMetrics(r.metricsJson);
  const status = String(r.status ?? '').toLowerCase();
  const terminal = status === 'succeeded' || status === 'finished' || status === 'completed';
  let pct = metricNum({ ...r, ...m }, 'progress', 'progressPct', 'progress_pct');
  if (pct != null && pct <= 1) pct = Math.round(pct * 100);
  if (pct == null) pct = terminal ? 100 : (status === 'failed' || status === 'error' ? 0 : 0);
  pct = Math.max(0, Math.min(100, Math.round(pct)));
  const map50 = metricNum(m, 'map50', 'mAP50', 'map_50', 'mAP@50');
  let metric = null;
  if (terminal && map50 != null) metric = `mAP@50 ${map50.toFixed(3)}`;
  else if (terminal) {
    const summary = modelMetricsSummary(m);
    if (summary) metric = summary;
  }
  return { pct, done: terminal, metric };
}

// Metric tiles for a project model card (mAP@50 / mAP@50-95 / klasy). Missing
// values render as an em-dash so the tile layout stays stable.
function modelMetricTiles(model) {
  const m = parseMetrics(model.metricsJson);
  const fmt = (v) => (v == null ? '-' : v.toFixed(3));
  const map50 = metricNum(m, 'map50', 'mAP50', 'map_50', 'mAP@50');
  const map5095 = metricNum(m, 'map5095', 'map50_95', 'map_50_95', 'mAP50-95', 'mAP@50-95');
  const classes = metricNum(m, 'num_classes', 'numClasses', 'classes');
  return [
    { val: fmt(map50), lbl: 'mAP@50' },
    { val: fmt(map5095), lbl: 'mAP@50-95' },
    { val: classes == null ? '-' : String(classes), lbl: tr('metric_classes') },
  ];
}

// Recognition project stats from the COCO dataset: image count, class count
// (background id 0 excluded, mirroring the annotate tab) and annotated-image
// count (images with at least one annotation). Returns null on any failure so
// callers degrade to "-" instead of throwing.
async function fetchRecogStats(pid) {
  try {
    const datasets = (await listDatasets(pid)).filter((d) => (d.kind ?? '') === 'coco_path');
    if (!datasets.length) return { images: 0, classes: 0, annotated: 0 };
    const datasetId = datasets[0].datasetId;
    const imgResp = await ApiBinary.one('mlStudioRecogImagesListRequest', { datasetId });
    const images = JSON.parse(imgResp.imagesJson ?? '[]');
    const categories = JSON.parse(imgResp.categoriesJson ?? '[]');
    const classes = categories.filter((c) => c.id !== 0).length || categories.length;
    const annotated = images.filter((im) => Number(im.ann_count ?? 0) > 0).length;
    return { images: images.length, classes, annotated };
  } catch (_) {
    return null;
  }
}

async function renderOverviewTab(panel, p, { tabs, selectTab }) {
  const pid = projectId(p);
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

  // KPI domenowe z payloadu projektu - liczba członków uzupełniana po pobraniu.
  const datasetCount = p.datasetCount ?? 0;
  const modelCount = p.modelCount ?? 0;
  const trainingCount = p.trainingCount ?? 0;

  // Członkowie - potrzebni także do KPI "Członkowie", więc pobieramy najpierw.
  let members = [];
  try {
    const resp = await ApiBinary.one('mlStudioProjectMembersListRequest', { projectId: pid });
    members = Array.isArray(resp.members) ? resp.members : [];
  } catch (_) {
    members = [];
  }

  const owner = isOwnerProject(p);
  const selfId = currentUserId();
  const shareNav = () => Router.navigate('ml-studio', { projectId: pid, share: true });
  const adminNav = () => Router.navigate('ml-studio', { admin: 'resources' });

  const slug = p.projectType ?? '';
  const recognition = slug === 'recognition';

  // value can carry an inline <span class="small"> suffix (e.g. "42%"), so it is
  // injected as raw HTML - callers must pre-escape any dynamic text.
  const kpi = (icon, label, valueHtml, deltaText, deltaClass = '') => `
    <div class="ml-studio-kpi">
      <div class="label">${sprite(icon)}${escapeHtml(label)}</div>
      <div class="value">${valueHtml}</div>
      <div class="delta${deltaClass ? ' ' + deltaClass : ''}">${escapeHtml(deltaText)}</div>
    </div>`;

  // Recognition KPI (Zdjęcia/Klasy/Oznaczone/Modele) need the COCO dataset, so
  // they start as placeholders and are patched once fetchRecogStats resolves.
  const kpiGrid = recognition
    ? `<div class="ml-studio-kpi-grid">
        ${kpi('image', tr('ov.kpi_images'), '<span id="ml-studio-kpi-images">-</span>', tr('ov.from_data_tab'))}
        ${kpi('grid-2x2', tr('ov.kpi_classes'), '<span id="ml-studio-kpi-classes">-</span>', tr('ov.from_schema'))}
        ${kpi('chart-line', tr('ov.kpi_annotated'), '<span id="ml-studio-kpi-annot">-</span>', tr('ov.loading'), 'up')}
        ${kpi('catalog', tr('tab.models'), escapeHtml(String(modelCount)), tr('ov.kpi_models_sub'))}
      </div>`
    : `<div class="ml-studio-kpi-grid">
        ${kpi('image', tr('ov.kpi_datasets'), escapeHtml(String(datasetCount)), tr('ov.from_data_tab'))}
        ${kpi('catalog', tr('tab.models'), escapeHtml(String(modelCount)), tr('ov.kpi_models_sub'))}
        ${kpi('brain', tr('tab.runs'), escapeHtml(String(trainingCount)), tr('ov.kpi_runs_sub'))}
        ${kpi('users', tr('ov.kpi_members'), escapeHtml(String(members.length)), tr('ov.kpi_members_sub'))}
      </div>`;

  // Mini-lista członków: awatar z inicjałów, nazwa = displayName (fallback userId), rola jako tf-chip.
  const memberChips = members.map((m) => {
    const uid = String(m.userId ?? '');
    const name = personName(m.displayName, uid);
    const role = String(m.role ?? '').toLowerCase();
    const isSelf = (selfId && uid === selfId) || role === 'owner' && !selfId;
    const tone = role === 'owner' ? 'accent' : 'info';
    return `
      <div class="ml-studio-member-chip">
        <div class="m-av">${escapeHtml(initialsFromId(name))}</div>
        <div>
          <div class="m-nm">${escapeHtml(name)}${isSelf ? ` <span class="ml-studio-member-self">${trh('you_suffix')}</span>` : ''}</div>
          <div class="m-rl">${escapeHtml(formatRelative(m.createdAt))}</div>
        </div>
        <tf-chip status="${tone}" icon="${escapeAttr(ROLE_ICON[role] || 'eye')}" label="${escapeAttr(roleLabel(role))}"></tf-chip>
      </div>`;
  }).join('');

  const membersSection = `
    <div class="ml-studio-section-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('users')} ${trh('ov.members_title')} <span class="ml-studio-section-sub">${trh('ov.members_sub')}</span></div>
        ${owner ? `<tf-button variant="ghost" icon="share" id="ml-studio-ov-share">${trh('manage_access')}</tf-button>` : ''}
      </div>
      <div class="ml-studio-members-row" id="ml-studio-ov-members">
        ${memberChips || `<span class="ml-studio-section-sub">${trh('ov.members_empty')}</span>`}
      </div>
    </div>`;

  panel.innerHTML = `
    ${kpiGrid}
    ${membersSection}
    <div class="ml-studio-section-card" id="ml-studio-ov-resources-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('host')} ${trh('ov.resources_title')} <span class="ml-studio-section-sub">${trh('ov.resources_sub')}</span></div>
        ${isCurrentUserAdmin() ? `<tf-button variant="ghost" icon="host" id="ml-studio-ov-resources-admin">${trh('ov.resources_manage')}</tf-button>` : ''}
      </div>
      <div id="ml-studio-ov-resources"></div>
    </div>
    <div class="ml-studio-section-card" id="ml-studio-ov-runs-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('clock')} ${trh('ov.recent_jobs_title')} <span class="ml-studio-section-sub">${trh('ov.recent_jobs_sub')}</span></div>
      </div>
      <div id="ml-studio-ov-runs"></div>
    </div>
    <div class="ml-studio-section-card" id="ml-studio-ov-models-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('catalog')} ${trh('ov.models_title')} <span class="ml-studio-section-sub">${trh('ov.models_sub')}</span></div>
      </div>
      <div id="ml-studio-ov-models"></div>
    </div>
    ${owner ? `<div class="ml-studio-section-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('transform')} ${trh('ov.move_title')} <span class="ml-studio-section-sub">${trh('ov.move_sub')}</span></div>
        <tf-button variant="outline" icon="download" id="ml-studio-ov-export">${trh('ov.export_project')}</tf-button>
      </div>
      <p class="ml-studio-section-sub">${trh('ov.move_text')}</p>
    </div>
    <div class="ml-studio-section-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('share')} ${trh('list.share_project')} <span class="ml-studio-section-sub">${trh('ov.share_sub')}</span></div>
        <tf-button variant="outline" icon="share" id="ml-studio-ov-share-project">${trh('list.share_project')}</tf-button>
      </div>
      <p class="ml-studio-section-sub">${trh('ov.share_text')}</p>
    </div>` : ''}
    <div class="ml-studio-section-card">
      <div class="ml-studio-section-card-head">
        <div class="title">${sprite('play')} ${trh('ov.shortcuts_title')}</div>
      </div>
      <div class="ml-studio-shortcut-grid" id="ml-studio-ov-shortcuts"></div>
    </div>
  `;

  byId('ml-studio-ov-export')?.addEventListener('click', () => openProjectExportModal(p));
  byId('ml-studio-ov-share-project')?.addEventListener('click', () => openProjectShareModal(p));

  // Akcje członków (owner): zarządzanie dostępem + "Zaproś" - oba na ekran share.
  byId('ml-studio-ov-share')?.addEventListener('click', shareNav);
  if (owner) {
    const inviteBtn = document.createElement('tf-button');
    inviteBtn.setAttribute('variant', 'outline');
    inviteBtn.setAttribute('icon', 'plus');
    inviteBtn.textContent = tr('ov.invite');
    inviteBtn.addEventListener('click', shareNav);
    byId('ml-studio-ov-members')?.appendChild(inviteBtn);
  }
  byId('ml-studio-ov-resources-admin')?.addEventListener('click', adminNav);

  // Recognition KPI patch - fill image/class counts and the annotated-% tile
  // once the COCO dataset stats resolve (placeholders stay "-" on failure).
  if (recognition) {
    fetchRecogStats(pid).then((stats) => {
      if (!stats) return;
      const imagesEl = byId('ml-studio-kpi-images');
      const classesEl = byId('ml-studio-kpi-classes');
      const annotEl = byId('ml-studio-kpi-annot');
      if (imagesEl) imagesEl.textContent = String(stats.images);
      if (classesEl) classesEl.textContent = String(stats.classes);
      if (annotEl) {
        const pct = stats.images ? Math.round((stats.annotated / stats.images) * 100) : 0;
        annotEl.innerHTML = `${pct}<span class="small">%</span>`;
        const deltaEl = annotEl.closest('.ml-studio-kpi')?.querySelector('.delta');
        if (deltaEl) deltaEl.textContent = tr('ov.annotated_of', { annotated: stats.annotated, images: stats.images });
      }
    });
  }

  // Zasoby przydzielone - istniejący endpoint member-dostępny.
  try {
    const [resp] = await Promise.all([
      ApiBinary.one('mlStudioProjectResourcesRequest', { projectId: pid }),
      loadResourceNodes(),
    ]);
    const grants = Array.isArray(resp.grants) ? resp.grants : [];
    const host = byId('ml-studio-ov-resources');
    if (host) {
      if (!grants.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'host');
        empty.setAttribute('title', tr('ov.resources_empty'));
        empty.setAttribute('message', tr('ov.resources_empty_message'));
        if (isCurrentUserAdmin()) {
          const btn = document.createElement('tf-button');
          btn.setAttribute('variant', 'primary');
          btn.setAttribute('icon', 'host');
          btn.textContent = tr('ov.go_to_resources');
          btn.addEventListener('click', adminNav);
          empty.appendChild(btn);
        }
        host.appendChild(empty);
      } else {
        const table = document.createElement('tf-table');
        table.setAttribute('variant', 'lined');
        table.innerHTML = `
          <tf-column key="resource" label="${trh('col_resource')}"></tf-column>
          <tf-column key="node" label="${trh('col_node')}"></tf-column>
          <tf-column key="quota" label="${trh('col_limit')}"></tf-column>
          <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="html"></tf-column>
        `;
        table.rows = grants.map((g) => {
          return {
            resource: grantResourceLabel(g),
            node: grantNodeLabel(g),
            quota: g.quota ? String(g.quota) : '-',
            status: `<tf-badge tone="success" value="${trh('ov.granted')}"></tf-badge>`,
          };
        });
        host.appendChild(table);
      }
    }
  } catch (_) {
    const host = byId('ml-studio-ov-resources');
    if (host) {
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'host');
      empty.setAttribute('title', tr('ov.resources_empty'));
      empty.setAttribute('message', tr('ov.resources_load_failed'));
      host.appendChild(empty);
    }
  }

  // Ostatnie joby treningowe - max 5 najnowszych.
  try {
    const resp = await ApiBinary.one('mlStudioTrainingRunsListRequest', { projectId: pid });
    const runs = Array.isArray(resp.runs) ? resp.runs : [];
    const host = byId('ml-studio-ov-runs');
    if (host) {
      if (!runs.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'brain');
        empty.setAttribute('title', tr('ov.runs_empty'));
        empty.setAttribute('message', tr(canEditProject(p) ? 'ov.runs_empty_message' : 'runs.empty_view'));
        host.appendChild(empty);
      } else {
        const table = document.createElement('tf-table');
        table.setAttribute('variant', 'lined');
        table.innerHTML = `
          <tf-column key="job" label="${trh('tab.training')}" renderer="html"></tf-column>
          <tf-column key="progress" label="${trh('col_progress')}" renderer="html"></tf-column>
          <tf-column key="result" label="${trh('col_result')}" renderer="html"></tf-column>
          <tf-column key="time" label="${trh('col_time')}"></tf-column>
        `;
        table.rows = runs.slice(0, 5).map((r) => {
          const b = runBadge(r.status);
          const meta = runProgressMeta(r);
          return {
            job: `<div class="tf-table__cell-title">${escapeHtml(runName(r))}</div><div class="tf-table__cell-sub">${escapeHtml(trainKindLabel(runKind(r)))}</div>`,
            progress: `<div class="ml-studio-progress-cell"><div class="ml-studio-progress${meta.done ? ' done' : ''}"><span style="width:${meta.pct}%"></span></div><span class="pct">${meta.pct}%</span></div>`,
            result: meta.metric != null
              ? `<tf-chip status="ok" icon="check" label="${escapeAttr(meta.metric)}"></tf-chip>`
              : `<tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge>`,
            time: formatRelative(r.finishedAt ?? r.startedAt),
          };
        });
        host.appendChild(table);
      }
    }
  } catch (_) {
    const host = byId('ml-studio-ov-runs');
    if (host) {
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'brain');
      empty.setAttribute('title', tr('ov.runs_empty'));
      empty.setAttribute('message', tr(canEditProject(p) ? 'ov.runs_empty_message' : 'runs.empty_view'));
      host.appendChild(empty);
    }
  }

  // Modele projektu.
  try {
    const resp = await ApiBinary.one('mlStudioModelsListRequest', { projectId: pid });
    const models = Array.isArray(resp.models) ? resp.models : [];
    const host = byId('ml-studio-ov-models');
    if (host) {
      if (!models.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'catalog');
        empty.setAttribute('title', tr('ov.models_empty'));
        empty.setAttribute('message', tr('ov.models_empty_message'));
        host.appendChild(empty);
      } else {
        // Model cards: icon + name + status chip + framework/base sub + a row of
        // metric tiles (mAP@50 / mAP@50-95 / klasy) + an origin provenance line.
        const grid = document.createElement('div');
        grid.className = 'ml-studio-model-card-grid';
        grid.innerHTML = models.map((m) => {
          const b = runBadge(m.status);
          const name = m.name || tr('unnamed');
          const framework = String(m.framework ?? '') || '-';
          const base = baseModelName(m);
          const sub = base ? `${framework} · ${base}` : framework;
          const tiles = modelMetricTiles(m).map((t) =>
            `<div class="mc-metric"><div class="mm-val">${escapeHtml(t.val)}</div><div class="mm-lbl">${escapeHtml(t.lbl)}</div></div>`).join('');
          return `
            <div class="ml-studio-model-card">
              <div class="mc-head">
                <div class="mc-ico">${sprite('model')}</div>
                <div>
                  <div class="mc-name">${escapeHtml(name)} <tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge></div>
                  <div class="mc-sub">${escapeHtml(sub)}</div>
                </div>
              </div>
              <div class="mc-metrics">${tiles}</div>
              <div class="ml-studio-origin">${sprite('external-link')} ${trh('ov.model_origin')}</div>
            </div>`;
        }).join('');
        host.appendChild(grid);
      }
    }
  } catch (_) {
    const host = byId('ml-studio-ov-models');
    if (host) {
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'catalog');
      empty.setAttribute('title', tr('ov.models_empty'));
      empty.setAttribute('message', tr('ov.models_empty_message'));
      host.appendChild(empty);
    }
  }

  // Szybkie skróty do pozostałych zakładek (bez "Przegląd"). Ikona + opis skrótu.
  const shortcutsHost = byId('ml-studio-ov-shortcuts');
  if (shortcutsHost) {
    const shortcutIcon = (label) => {
      if (label === 'Dane') return 'image';
      if (label === 'Schemat') return 'grid-2x2';
      if (label === 'Anotacje') return 'edit';
      if (label === 'Zasoby') return 'host';
      if (label === 'Treningi' || label === 'Trening' || label === 'Trenuj') return 'brain';
      if (label === 'Modele') return 'catalog';
      if (label === 'Ewaluacja') return 'check';
      return typeIcon(slug);
    };
    const shortcutDesc = (label) => {
      if (label === 'Dane') {
        if (!canEditProject(p)) return tr('ov.sc_data_view');
        return tr(slug === 'distillation' ? 'ov.sc_data_distill' : 'ov.sc_data');
      }
      if (label === 'Schemat') return tr('ov.sc_schema');
      if (label === 'Anotacje') return tr('ov.sc_annotations');
      if (label === 'Zasoby') return tr('ov.sc_resources');
      if (label === 'Treningi' || label === 'Trening') return tr(canEditProject(p) ? 'ov.sc_runs' : 'ov.sc_runs_view');
      if (label === 'Trenuj') return tr('ov.sc_train');
      if (label === 'Modele') return tr('ov.sc_models');
      if (label === 'Ewaluacja') return tr('ov.sc_evaluation');
      if (label === 'Model bazowy') return tr('ov.sc_base_model');
      return tr('ov.sc_default');
    };
    tabs.filter((t) => t !== 'Przegląd').forEach((label) => {
      // Kafel-skrót jest blokiem nawigacyjnym (jak <a> w mockupie), nie prymitywem
      // UI - daje pełną kontrolę nad układem ikona+tytuł. Dostępność: role=button
      // + obsługa klawiatury (Enter/Spacja), bo to element interaktywny.
      const card = document.createElement('div');
      card.className = 'ml-studio-shortcut-card';
      card.setAttribute('role', 'button');
      card.setAttribute('tabindex', '0');
      card.innerHTML = `
        <div class="sc-ico">${sprite(shortcutIcon(label))}</div>
        <div class="sc-text">
          <div class="sc-title">${escapeHtml(tabLabel(label))}</div>
          <div class="sc-desc">${escapeHtml(shortcutDesc(label))}</div>
        </div>`;
      const go = () => selectTab(label);
      card.addEventListener('click', go);
      card.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); go(); }
      });
      shortcutsHost.appendChild(card);
    });
  }
}

// =============================================================================
// "Dane" tab - data provenance: upload a tabular file, list datasets, and show
// the column profile (type/unique/missing/examples) read straight from the file.
// Everything shown here comes from the backend profile; nothing is predefined.
// =============================================================================

// Backend columnType slug → human label + chip status (mirrors t-dane type-pill).
const COLUMN_TYPE_LABEL_KEY = {
  categorical: 'data.type_categorical',
  integer: 'data.type_integer',
  float: 'data.type_float',
  date: 'data.type_date',
  text: 'data.type_text',
};
function columnTypeLabel(slug) {
  return COLUMN_TYPE_LABEL_KEY[slug] ? tr(COLUMN_TYPE_LABEL_KEY[slug]) : slug;
}
const COLUMN_TYPE_STATUS = {
  categorical: 'accent',
  integer: 'info',
  float: 'info',
  date: 'ok',
  text: 'info',
};

function columnTypeSlug(col) {
  return String(col.columnType ?? 'text').toLowerCase();
}

function datasetKindLabel(kind) {
  const k = String(kind || '').toLowerCase();
  if (k === 'csv') return 'CSV';
  if (k === 'xlsx') return 'XLSX';
  return kind ? String(kind).toUpperCase() : '-';
}

function nameFromFilename(filename) {
  const base = String(filename || '').replace(/\.[^.]+$/, '').trim();
  return base || String(filename || tr('data.default_name'));
}

function renderDataTab(panel, p) {
  const pid = projectId(p);
  panel.innerHTML = `
    <div class="ml-studio-data">
      <section class="ml-studio-data-card" data-editor-only>
        <div class="ml-studio-data-head">${sprite('cloud')} ${trh('data.source_title')}
          <span class="ml-studio-data-hint">${trh('data.source_hint')}</span>
        </div>
        <tf-file-input id="ml-studio-data-file" accept=".csv,.xlsx,.jsonl,.json,.zip" label="${trh('data.drop_upload')}"></tf-file-input>
      </section>

      <div class="ml-studio-data-origin">
        <div class="ml-studio-data-origin-ico">${sprite('info')}</div>
        <div>
          <div class="ml-studio-data-origin-title">${trh('data.origin_title')}</div>
          <p class="ml-studio-data-origin-text">${trh('data.origin_text')}</p>
        </div>
      </div>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('database')} ${trh('data.uploaded_title')}</div>
        <div id="ml-studio-datasets"></div>
      </section>

      <section class="ml-studio-data-card" id="ml-studio-profile-card" hidden>
        <div class="ml-studio-data-head">${sprite('grid-rows')} ${trh('data.profile_title')}
          <span class="ml-studio-data-hint" id="ml-studio-profile-meta"></span>
        </div>
        <div id="ml-studio-profile"></div>
      </section>
    </div>
  `;

  keepOnlyLooking(panel, p);
  const fileInput = byId('ml-studio-data-file');
  // tf-file-input emits `change` with detail.files (FileList) - tf-file-input.js:70.
  fileInput?.addEventListener('change', async (e) => {
    const files = e.detail?.files;
    const file = files && files.length ? files[0] : null;
    if (file) await uploadDataset(pid, file);
  });

  loadDatasets(pid, canEditProject(p));
}

// Pojedyncza ramka WS ma limit ~1 MiB. Pliki ≤ CHUNK_SIZE idą jednym żądaniem,
// większe są dzielone na fragmenty i sklejane po stronie serwera (chunked upload).
const CHUNK_SIZE = 256 * 1024;

async function uploadDataset(pid, file) {
  const filename = file.name || tr('data.default_name');
  try {
    if (file.size <= CHUNK_SIZE) {
      const buf = await file.arrayBuffer();
      const bytes = new Uint8Array(buf);
      const resp = await ApiBinary.one('mlStudioDatasetUploadRequest', {
        projectId: pid,
        name: nameFromFilename(filename),
        filename,
        bytes,
      });
      await onDatasetUploaded(pid, filename, resp);
      return;
    }

    const buf = await file.arrayBuffer();
    const all = new Uint8Array(buf);
    const totalChunks = Math.ceil(all.length / CHUNK_SIZE);
    const uploadId = (crypto.randomUUID && crypto.randomUUID())
      || `up-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
    const name = nameFromFilename(filename);

    let resp = null;
    for (let seq = 0; seq < totalChunks; seq += 1) {
      const start = seq * CHUNK_SIZE;
      const slice = all.subarray(start, Math.min(start + CHUNK_SIZE, all.length));
      resp = await ApiBinary.one('mlStudioDatasetUploadChunkRequest', {
        projectId: pid,
        name,
        filename,
        uploadId,
        seq,
        totalChunks,
        bytes: slice,
      });
      const pct = Math.round(((seq + 1) / totalChunks) * 100);
      toast(tr('data.upload_progress', { name: filename, pct, done: seq + 1, total: totalChunks }), 'info', 1500);
    }
    await onDatasetUploaded(pid, filename, resp);
  } catch (err) {
    toast(tr('data.upload_failed', { error: mlProblem(err) }), 'error', 9000);
  }
}

// Stages ONE raw media file server-side via the recognition staging endpoint,
// always chunked over the WS frame limit. Does NOT create a dataset (that is the
// separate build step). Reuses CHUNK_SIZE.
async function stageRecogMedia(pid, file) {
  const filename = file.name || 'media';
  const buf = await file.arrayBuffer();
  const all = new Uint8Array(buf);
  const totalChunks = Math.max(1, Math.ceil(all.length / CHUNK_SIZE));
  const uploadId = (crypto.randomUUID && crypto.randomUUID())
    || `stg-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
  for (let seq = 0; seq < totalChunks; seq += 1) {
    const start = seq * CHUNK_SIZE;
    const slice = all.subarray(start, Math.min(start + CHUNK_SIZE, all.length));
    await ApiBinary.one('mlStudioRecogStageMediaRequest', {
      projectId: pid,
      filename,
      uploadId,
      seq,
      totalChunks,
      bytes: slice,
    });
  }
}

// Odpytuje status asynchronicznej budowy datasetu COCO do zakończenia. Pokazuje
// postęp ("Przetwarzanie N / total", liczba klatek), na końcu toast i odświeża
// listę zbiorów. Rozwiązuje się dopiero po stanie terminalnym (succeeded/failed).
function pollRecogBuild(pid, buildId, prog) {
  return new Promise((resolve) => {
    const tick = async () => {
      let st;
      try {
        st = await ApiBinary.one('mlStudioRecogBuildStatusRequest', { buildId });
      } catch (err) {
        if (prog) prog.textContent = '';
        toast(tr('data.build_failed', { error: mlProblem(err) }), 'error');
        resolve();
        return;
      }
      const status = st.status || 'running';
      const total = st.filesTotal ?? 0;
      const doneN = st.filesDone ?? 0;
      const frames = st.framesExtracted ?? 0;
      if (status === 'succeeded') {
        const imgs = st.imageCount ?? 0;
        const cats = st.categoryCount ?? 0;
        if (prog) prog.textContent = '';
        toast(tr('data.build_done', { images: imgs, classes: cats }), 'success');
        loadDatasets(pid);
        resolve();
        return;
      }
      if (status === 'failed') {
        if (prog) prog.textContent = '';
        toast(tr('data.build_failed', { error: mlProblem(st.error) }), 'error');
        resolve();
        return;
      }
      if (prog) {
        prog.textContent = total
          ? tr('data.build_progress', { done: doneN, total, frames })
          : tr('data.build_starting');
      }
      setTimeout(tick, 2000);
    };
    tick();
  });
}

// Polling postępu auto-etykietowania datasetu (po jobId). `prog` to element na
// tekst statusu; `onDone` wywoływane po sukcesie (odświeżenie obrazów).
function pollRecogAutolabel(jobId, prog, onDone) {
  return new Promise((resolve) => {
    const tick = async () => {
      let st;
      try {
        st = await ApiBinary.one('mlStudioRecogAutolabelStatusRequest', { jobId });
      } catch (err) {
        if (prog) prog.textContent = '';
        toast(tr('autolabel.failed', { error: mlProblem(err) }), 'error');
        resolve();
        return;
      }
      const status = st.status || 'running';
      const total = st.imagesTotal ?? 0;
      const doneN = st.imagesDone ?? 0;
      const dets = st.detections ?? 0;
      const skippedUnknown = st.skippedUnknown ?? 0;
      if (status === 'succeeded') {
        if (prog) prog.textContent = '';
        if (dets === 0) {
          toast(skippedUnknown > 0
            ? tr('autolabel.done_none_skipped', { skipped: skippedUnknown })
            : tr('autolabel.done_none'), 'warning');
        } else {
          toast(tr('autolabel.done', { detections: dets, total }), 'success');
        }
        if (onDone) { try { await onDone(); } catch (_) {} }
        resolve();
        return;
      }
      if (status === 'failed') {
        if (prog) prog.textContent = '';
        toast(tr('autolabel.failed', { error: mlProblem(st.error) }), 'error');
        resolve();
        return;
      }
      if (prog) prog.textContent = tr('autolabel.progress', { done: doneN, total, detections: dets });
      setTimeout(tick, 2000);
    };
    tick();
  });
}

async function onDatasetUploaded(pid, filename, resp) {
  toast(tr('data.uploaded', { name: filename }), 'success');
  await loadDatasets(pid);
  const datasetId = resp?.datasetId
    ?? resp?.dataset?.datasetId;
  if (resp?.profile) {
    renderProfile(resp.profile, filename);
  } else if (datasetId) {
    await loadProfile(datasetId, filename);
  }
}

/// Fills the list and returns it, or nothing when it could not be read.
async function loadDatasets(pid, editor = true) {
  const host = byId('ml-studio-datasets');
  if (!host) return;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  try {
    // Asked for again on purpose: `currentUser` outlives a change of account.
    const [datasets, me] = await Promise.all([
      listDatasets(pid),
      ApiBinary.one('authMeRequest').catch(() => null),
    ]);
    // Apart from the copy below, which may be under review when the list is drawn again.
    const list = document.createElement('div');
    host.replaceChildren(list);
    const draw = (reader) => renderDatasetsTable(list, datasets, reader, pid, editor);
    draw(me);
    followAssessments(list, me, draw);
    if (editor) trainingCopy(host, datasets, async (id) => {
      const listed = await loadDatasets(pid, editor);
      await loadProfile(id, listed?.find((d) => d.datasetId === id)?.name);
      byId('ml-studio-profile-card')?.scrollIntoView({ block: 'start' });
    });
    return datasets;
  } catch (err) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('data.load_failed'));
    empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
    host.appendChild(empty);
  }
}

function renderDatasetsTable(host, datasets, me, pid, editor) {
  host.innerHTML = '';
  if (!datasets.length) {
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'database');
    empty.setAttribute('title', I18n.t('common.no_data'));
    empty.setAttribute('message', tr(editor ? 'data.empty_message' : 'data.empty_view'));
    host.appendChild(empty);
    return;
  }

  const table = document.createElement('tf-table');
  table.setAttribute('variant', 'lined');
  table.innerHTML = `
    <tf-column key="name" label="${escapeAttr(I18n.t('common.name'))}"></tf-column>
    <tf-column key="kind" label="${trh('data.col_file_type')}" renderer="html"></tf-column>
    ${seesAssessments(me) ? `<tf-column key="assessment" label="${escapeAttr(I18n.t('data_assessment.column'))}" renderer="html"></tf-column>` : ''}
    <tf-column key="rowCount" label="${trh('data.col_rows')}" renderer="num"></tf-column>
    <tf-column key="columnCount" label="${trh('data.col_columns')}" renderer="num"></tf-column>
    <tf-column key="createdAt" label="${trh('col_date')}"></tf-column>
  `;
  let assessments = null;
  const rows = () => datasets.map((d) => {
    const id = d.datasetId ?? '';
    return {
      _datasetId: String(id),
      name: d.name || tr('unnamed'),
      kind: `<tf-chip status="info">${escapeHtml(datasetKindLabel(d.kind))}</tf-chip>`,
      assessment: assessmentChip(entryOf(assessments, id)),
      rowCount: formatNumber(d.rowCount),
      columnCount: formatNumber(d.columnCount),
      createdAt: formatDate(d.createdAt),
    };
  });
  table.rows = rows();
  table.addEventListener('row-click', (e) => {
    const row = e.detail?.row;
    if (row?._datasetId) loadProfile(row._datasetId, row.name);
  });
  host.appendChild(table);
  if (!seesAssessments(me)) return;

  table.rowActions = (row, idx, currentRow) =>
    assessmentLink(me, () => entryOf(assessments, (currentRow?.() ?? row)._datasetId));
  assess(me, 'ml_dataset', pid, datasets.map((d) => ({ id: d.datasetId, version: d.contentDigest ?? '' })))
    .then((found) => {
      if (!table.isConnected) return;
      assessments = found;
      table.rows = rows();
      if (!found.incomplete) return;
      const notice = document.createElement('p');
      notice.className = 'ml-studio-hint';
      notice.textContent = I18n.t('data_assessment.incomplete');
      table.after(notice);
    });
}

async function loadProfile(datasetId, name) {
  const card = byId('ml-studio-profile-card');
  const host = byId('ml-studio-profile');
  if (!host || !card) return;
  card.hidden = false;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  try {
    const resp = await ApiBinary.one('mlStudioDatasetProfileRequest', { datasetId });
    renderProfile(resp.profile || resp, name);
  } catch (err) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('data.profile_load_failed'));
    empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
    host.appendChild(empty);
  }
}

function renderProfile(profile, name) {
  const card = byId('ml-studio-profile-card');
  const host = byId('ml-studio-profile');
  const meta = byId('ml-studio-profile-meta');
  if (!host || !card) return;
  card.hidden = false;

  const rowCount = profile.rowCount ?? 0;
  const columnCount = profile.columnCount ?? 0;
  const scannedRows = profile.scannedRows ?? 0;
  const truncated = profile.truncated ?? false;
  const format = profile.format ? datasetKindLabel(profile.format) : '-';
  const columns = Array.isArray(profile.columns) ? profile.columns : [];

  if (meta) {
    let text = tr('data.profile_meta', {
      rows: formatNumber(rowCount), columns: formatNumber(columnCount), format, scanned: formatNumber(scannedRows),
    });
    if (truncated) text += ` ${tr('data.profile_truncated')}`;
    if (name) text = `${name} · ${text}`;
    meta.textContent = text;
  }

  host.innerHTML = '';
  if (!columns.length) {
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'grid-rows');
    empty.setAttribute('title', tr('data.profile_empty'));
    empty.setAttribute('message', tr('data.profile_empty_message'));
    host.appendChild(empty);
    return;
  }

  const table = document.createElement('tf-table');
  table.setAttribute('variant', 'lined');
  table.innerHTML = `
    <tf-column key="name" label="${trh('data.col_column')}" renderer="html"></tf-column>
    <tf-column key="type" label="${escapeAttr(I18n.t('common.type'))}" renderer="html"></tf-column>
    <tf-column key="unique" label="${trh('data.col_unique')}" renderer="num"></tf-column>
    <tf-column key="missing" label="${trh('data.col_missing')}" renderer="html"></tf-column>
    <tf-column key="examples" label="${trh('data.col_examples')}" renderer="html"></tf-column>
  `;
  table.rows = columns.map((col) => profileRow(col));
  host.appendChild(table);
}

function profileRow(col) {
  const slug = columnTypeSlug(col);
  const typeLabel = columnTypeLabel(slug);
  const status = COLUMN_TYPE_STATUS[slug] || 'info';
  const uniqueCount = col.uniqueCount ?? 0;
  const uniqueCapped = col.uniqueCapped ?? false;
  const missingRatio = Number(col.missingRatio ?? 0);
  const examples = Array.isArray(col.examples) ? col.examples : [];
  const classes = Array.isArray(col.classes) ? col.classes : [];

  const missingPct = (missingRatio * 100).toFixed(1).replace('.', ',');
  const missClass = missingRatio > 0.01 ? 'ml-studio-miss-warn' : 'ml-studio-miss-ok';

  // Categorical columns expose their detected classes - this is the provenance of
  // "wykryto N klas" downstream, so surface the value/count breakdown inline.
  let nameExtra = '';
  if (slug === 'categorical' && classes.length) {
    const list = classes
      .map((c) => `${escapeHtml(String(c.value ?? ''))} (${formatNumber(c.count ?? 0)})`)
      .join(', ');
    nameExtra = `<div class="ml-studio-col-classes">${sprite('info')} ${trh('data.classes_detected', { count: classes.length })} ${list}</div>`;
  }

  const uniqueText = `${formatNumber(uniqueCount)}${uniqueCapped ? '+' : ''}`;
  const examplesHtml = examples.length
    ? examples.slice(0, 4).map((v) => `<span class="ml-studio-col-example">${escapeHtml(String(v))}</span>`).join('')
    : '<span class="ml-studio-col-example ml-studio-col-example-empty">-</span>';

  return {
    name: `<span class="ml-studio-col-name">${escapeHtml(String(col.name ?? ''))}</span>${nameExtra}`,
    type: `<span class="tf-chip ${status}">${escapeHtml(typeLabel)}</span>`,
    unique: uniqueText,
    missing: `<span class="${missClass}">${missingPct}%</span>`,
    examples: `<div class="ml-studio-col-examples">${examplesHtml}</div>`,
  };
}

function formatNumber(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) return String(value ?? '-');
  return n.toLocaleString(I18n.getLanguage());
}

// =============================================================================
// "Trenuj" tab - tabular training: pick dataset → pick target column (origin of
// "wykryto N klas" from the dataset profile) → engine card → leaderboard with
// real metrics from mlStudioTabularTrainRequest. Everything is read from the
// backend; the leaderboard rows are the actual trained models.
// =============================================================================

// Continuous numeric columns map to regression; everything else (categorical,
// low-cardinality ints, text) defaults to classification. The user can override.
function isRegressionColumn(col) {
  return columnTypeSlug(col) === 'float';
}

function taskLabel(task) {
  return tr(task === 'regression' ? 'train.task_regression' : 'train.task_classification');
}

// =============================================================================
// Fine-tuning LLM (typ projektu ft_llm) - zakładki „Model bazowy" (f00+f01) i
// „Trening" (f02). Wybór modelu/metody/hiperparametrów trafia do ftConfig[pid],
// a zakładka Trening startuje asynchroniczny job (mlStudioFtTrainStartRequest) i
// odpytuje postęp co 2 s (mlStudioFtTrainStatusRequest) z krzywą loss.
// =============================================================================

// Parametryzacja (oś 2) - karty z badge szacowanej VRAM. Wartości jak w f01.
const FT_METHODS = [
  { id: 'qlora', name: 'QLoRA', descKey: 'ft.method_qlora_desc', vram: '~8 GB', tone: 'low', lora: true },
  { id: 'lora', name: 'LoRA', descKey: 'ft.method_lora_desc', vram: '~16 GB', tone: 'mid', lora: true },
  { id: 'dora', name: 'DoRA', descKey: 'ft.method_dora_desc', vram: '~18 GB', tone: 'high', lora: true },
  { id: 'full', name: 'Full', descKey: 'ft.method_full_desc', vram: '~24 GB', tone: 'max', lora: false },
];

// Cel treningu (oś 1).
// W projekcie destylacji WSZYSTKIE trzy cele są destylacją (uczeń uczy się od
// nauczyciela) - różnią się SYGNAŁEM: odpowiedzi (SFT) / preferencje (DPO) /
// rozkład-logity (KD). To nie są alternatywy dla destylacji, tylko jej tryby.
const FT_OBJECTIVES = [
  { id: 'sft', name: 'SFT', descKey: 'ft.objective_sft_desc' },
  { id: 'dpo', name: 'DPO', descKey: 'ft.objective_dpo_desc' },
  { id: 'kd', name: 'KD', descKey: 'ft.objective_kd_desc' },
];

// Hiperparametry: domyślne + zakres dla tf-input type=number. lora=true → pole
// chowane przy method=full (nie ma adapterów LoRA przy pełnym fine-tunie).
const FT_HYPERPARAMS = [
  { key: 'learningRate', labelKey: 'hp.learning_rate', def: 2e-4, step: '0.00001', min: 0 },
  { key: 'batchSize', labelKey: 'hp.batch_size', def: 8, step: '1', min: 1 },
  { key: 'gradAccumSteps', labelKey: 'hp.grad_accum', def: 4, step: '1', min: 1 },
  { key: 'epochs', labelKey: 'hp.epochs', def: 3, step: '1', min: 1 },
  { key: 'loraR', labelKey: 'hp.lora_rank', def: 16, step: '1', min: 1, lora: true },
  { key: 'loraAlpha', labelKey: 'hp.lora_alpha', def: 32, step: '1', min: 1, lora: true },
  { key: 'loraDropout', labelKey: 'hp.lora_dropout', def: 0.05, step: '0.01', min: 0, lora: true },
  { key: 'maxSeqLen', labelKey: 'hp.max_seq_len', def: 512, step: '1', min: 1 },
];

function hpLabel(h) {
  return tr(h.labelKey);
}

// Domyślna konfiguracja FT dla projektu, w którym jej jeszcze nie ma.
function defaultFtConfig() {
  const hyperparams = {};
  for (const h of FT_HYPERPARAMS) hyperparams[h.key] = h.def;
  return {
    baseModel: FT_BASE_MODELS[0].id,
    customRepo: '',
    method: 'qlora',
    objective: 'sft',
    mergeAdapter: false,
    hyperparams,
  };
}

// Konfiguracja fine-tuningu persystuje w localStorage per projekt - bez tego
// „Zapisz konfigurację" ginęło po reloadzie (config był tylko w RAM). Merge z
// defaultami toleruje starsze zapisy bez nowych pól.
const FT_CONFIG_LS_PREFIX = 'ml-studio-ft-config:';

function persistFtConfig(pid) {
  try {
    if (ftConfig[pid]) localStorage.setItem(FT_CONFIG_LS_PREFIX + pid, JSON.stringify(ftConfig[pid]));
  } catch (_) {
    // localStorage niedostępny (tryb prywatny) - config zostaje w pamięci sesji.
  }
}

// Ładuje zapisany config z localStorage do pamięci (bez defaultów). Zwraca true,
// gdy istniał zapis - Trening używa tego, by odróżnić „nigdy nie konfigurowano"
// (pusty stan) od „skonfigurowano wcześniej" (hydratacja po reloadzie).
function hydrateFtConfig(pid) {
  if (ftConfig[pid]) return true;
  try {
    const raw = localStorage.getItem(FT_CONFIG_LS_PREFIX + pid);
    if (raw) {
      const saved = JSON.parse(raw);
      const def = defaultFtConfig();
      const savedHp = saved && typeof saved.hyperparams === 'object' && saved.hyperparams;
      // Deep-merge `hyperparams`: częściowy/stary zapis (albo null) nie może wyzerować
      // nowych pól - inaczej summary/payload dostają undefined, a null crashuje zakładkę.
      ftConfig[pid] = { ...def, ...saved, hyperparams: { ...def.hyperparams, ...(savedHp || {}) } };
      return true;
    }
  } catch (_) {
    // uszkodzony/niedostępny wpis - traktuj jak brak konfiguracji
  }
  return false;
}

function getFtConfig(pid) {
  if (!ftConfig[pid]) {
    hydrateFtConfig(pid);
  }
  if (!ftConfig[pid]) ftConfig[pid] = defaultFtConfig();
  return ftConfig[pid];
}

// Etykieta źródła modelu (chip pochodzenia).
function ftSourceChip(source) {
  if (source === 'serwis') return `<span class="ml-studio-ft-origin serwis">${trh('ft.source_service')}</span>`;
  return `<span class="ml-studio-ft-origin hf">${trh('ft.source_hf')}</span>`;
}

function methodLabel(id) {
  return (FT_METHODS.find((m) => m.id === id) || {}).name || id;
}

function objectiveLabel(id) {
  return (FT_OBJECTIVES.find((o) => o.id === id) || {}).name || String(id).toUpperCase();
}

// =============================================================================
// Zakładka „Dane" (destylacja) - generowanie datasetu par (question, answer).
// Źródło pytań: generacja modelem z celu usera ALBO import istniejącego datasetu.
// Wybrany TEACHER generuje odpowiedzi. Backend: MlStudioDistillGenerate + polling.
// =============================================================================
async function renderDistillDataTab(panel, p) {
  const pid = projectId(p);
  const editor = canEditProject(p);
  panel.innerHTML = `<div class="ml-studio-loading">${escapeHtml(I18n.t('common.loading'))}</div>`;

  let models = [];
  let datasets = [];
  try {
    const [ml, dss] = await Promise.all([
      ApiBinary.list('modelListRequest', { arrayKey: 'models' }).catch(() => []),
      listDatasets(pid).catch(() => []),
    ]);
    // Modele generacyjne (kategoria 'llm') - teacher i model generujący pytania
    // odpowiadają na prompt. Datalist to PODPOWIEDZI; pole przyjmuje też dowolny
    // alias/model spoza listy (np. zewnętrzny endpoint).
    const catOf = (m) => String(m.category || '').toLowerCase();
    models = (Array.isArray(ml) ? ml : []).filter((m) => catOf(m) === 'llm');
    datasets = dss;
  } catch (e) {
    /* best effort - pola przyjmują dowolny alias/model */
  }

  const modelNames = [...new Set(models.map((m) => m.name || m.id).filter(Boolean))];
  const modelOptions = modelNames.map((n) => `<option value="${escapeAttr(n)}"></option>`).join('');
  const datasetOptions = datasets
    .map((d) => `<option value="${escapeAttr(d.datasetId || d.id || '')}">${escapeHtml(d.name || '')}</option>`)
    .join('');

  panel.innerHTML = `
    <div class="ml-studio-distill-data">
      <div data-editor-only>
      <h3>${trh('distill.title')}</h3>
      <p class="ml-studio-hint">${trh('distill.intro')}</p>

      <label class="ml-studio-field-label">${trh('distill.question_source')}</label>
      <div class="ml-studio-source-toggle" style="display:flex;gap:8px;margin-bottom:8px;">
        <tf-button id="ml-distill-src-generate" variant="primary" size="sm">${trh('distill.src_generate')}</tf-button>
        <tf-button id="ml-distill-src-import" variant="ghost" size="sm">${trh('distill.src_import')}</tf-button>
      </div>

      <div id="ml-distill-generate-box">
        <label class="ml-studio-field-label">${trh('distill.goal_label')}</label>
        <tf-textarea id="ml-distill-prompt" rows="3" placeholder="${trh('distill.goal_placeholder')}"></tf-textarea>
        <div style="display:flex;gap:12px;">
          <div style="flex:2;"><label class="ml-studio-field-label">${trh('distill.question_model')}</label>
            <input list="ml-distill-models" id="ml-distill-qmodel" class="ml-studio-model-input" style="width:100%;box-sizing:border-box;display:block;padding:8px;margin:2px 0 8px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);color:var(--text);" placeholder="${trh('distill.question_model_placeholder')}"></div>
          <div style="flex:1;"><label class="ml-studio-field-label">${trh('distill.num_questions')}</label>
            <tf-input id="ml-distill-num" type="number" value="10"></tf-input></div>
        </div>
      </div>

      <div id="ml-distill-import-box" hidden>
        <label class="ml-studio-field-label">${trh('distill.source_dataset')}</label>
        <select id="ml-distill-srcds" class="ml-studio-model-input" style="width:100%;box-sizing:border-box;display:block;padding:8px;margin:2px 0 8px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);color:var(--text);">${datasetOptions || `<option value="">${trh('distill.no_datasets')}</option>`}</select>
        <label class="ml-studio-field-label">${trh('distill.question_field')}</label>
        <tf-input id="ml-distill-field" placeholder="${trh('distill.question_field_placeholder')}"></tf-input>
      </div>

      <hr style="margin:14px 0;border:none;border-top:1px solid var(--border);">
      <label class="ml-studio-field-label">${trh('distill.variant_label')}</label>
      <div style="display:flex;gap:8px;margin:2px 0 6px;">
        <tf-button id="ml-distill-obj-sft" variant="primary" size="small">SFT</tf-button>
        <tf-button id="ml-distill-obj-kd" variant="ghost" size="small">KD</tf-button>
        <tf-button id="ml-distill-obj-dpo" variant="ghost" size="small">DPO</tf-button>
      </div>
      <p class="ml-studio-hint" id="ml-distill-obj-hint" style="margin:0 0 10px;">${trh('distill.obj_hint_sft')}</p>

      <label class="ml-studio-field-label">${trh('distill.teacher_label')}</label>
      <input list="ml-distill-models" id="ml-distill-teacher" class="ml-studio-model-input" style="width:100%;box-sizing:border-box;display:block;padding:8px;margin:2px 0 8px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);color:var(--text);" placeholder="${trh('distill.teacher_placeholder')}">
      <datalist id="ml-distill-models">${modelOptions}</datalist>

      <label class="ml-studio-field-label">${trh('distill.teacher_instruction')}</label>
      <tf-textarea id="ml-distill-instr" rows="2" placeholder="${trh('distill.teacher_instruction_placeholder')}"></tf-textarea>

      <div id="ml-distill-dpo-box" hidden>
        <label class="ml-studio-field-label">${trh('distill.rejecting_model')}</label>
        <input list="ml-distill-models" id="ml-distill-rejmodel" class="ml-studio-model-input" style="width:100%;box-sizing:border-box;display:block;padding:8px;margin:2px 0 8px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);color:var(--text);" placeholder="${trh('distill.rejecting_model_placeholder')}">
        <label class="ml-studio-field-label">${trh('distill.rejecting_instruction')}</label>
        <tf-textarea id="ml-distill-rejinstr" rows="2" placeholder="${trh('distill.rejecting_instruction_placeholder')}"></tf-textarea>
      </div>
      <div style="display:flex;gap:12px;">
        <div style="flex:1;"><label class="ml-studio-field-label">${trh('distill.temperature')}</label><tf-input id="ml-distill-temp" type="number" value="0.2"></tf-input></div>
        <div style="flex:1;"><label class="ml-studio-field-label">${trh('distill.max_tokens')}</label><tf-input id="ml-distill-maxtok" type="number" value="768"></tf-input></div>
      </div>

      <label class="ml-studio-field-label">${trh('distill.dataset_name')}</label>
      <tf-input id="ml-distill-name" value="${trh('distill.default_name')}-${Date.now()}"></tf-input>

      <div class="ml-studio-actions" style="margin-top:12px;">
        <tf-button id="ml-distill-go" variant="primary">${trh('distill.generate')}</tf-button>
      </div>
      <div id="ml-distill-progress" style="margin-top:14px;" hidden></div>

      <hr style="margin:20px 0;border:none;border-top:1px solid var(--border);">
      </div>
      <label class="ml-studio-field-label">${trh(editor ? 'distill.edit_title' : 'distill.view_title')}</label>
      <p class="ml-studio-hint" style="margin:0 0 8px;">${trh(editor ? 'distill.edit_hint' : 'distill.view_hint')}</p>
      <div style="display:flex;gap:8px;align-items:center;margin:2px 0 8px;">
        <tf-select id="ml-distill-edit-ds" style="flex:1;"></tf-select>
        <tf-button id="ml-distill-edit-load" variant="outline">${trh('distill.load')}</tf-button>
      </div>
      <div id="ml-distill-edit-meta" class="ml-studio-hint" style="margin:0 0 8px;display:none;padding:8px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);"></div>
      <div id="ml-distill-edit-rows"></div>
      <div id="ml-distill-edit-actions" style="display:none;gap:8px;margin-top:10px;" data-editor-only>
        <tf-button id="ml-distill-edit-add" variant="ghost">${trh('distill.add_row')}</tf-button>
        <tf-button id="ml-distill-edit-save" variant="primary">${trh('save_changes')}</tf-button>
      </div>
      <div id="ml-distill-edit-status" class="ml-studio-hint" style="margin-top:6px;"></div>
    </div>`;
  keepOnlyLooking(panel, p);

  if (editor) trainingCopy(panel, datasets, async (id) => {
    await renderDistillDataTab(panel, p);
    const edited = byId('ml-distill-edit-ds');
    if (!edited) return;
    edited.value = id;
    edited.scrollIntoView({ block: 'center' });
  });
  let source = 'generate';
  const setSource = (s) => {
    source = s;
    byId('ml-distill-generate-box').hidden = s !== 'generate';
    byId('ml-distill-import-box').hidden = s !== 'import';
    byId('ml-distill-src-generate')?.setAttribute('variant', s === 'generate' ? 'primary' : 'ghost');
    byId('ml-distill-src-import')?.setAttribute('variant', s === 'import' ? 'primary' : 'ghost');
  };
  byId('ml-distill-src-generate')?.addEventListener('click', () => setSource('generate'));
  byId('ml-distill-src-import')?.addEventListener('click', () => setSource('import'));

  // Wariant treningu: SFT/KD -> pary Q&A; DPO -> trójki (prompt, chosen, rejected).
  // Synchronizujemy z ZAPISANĄ konfiguracją „Model bazowy" (spójny cel treningu),
  // ale przez hydrateFtConfig - NIE getFtConfig, bo ten tworzy domyślny config i
  // omijałby guard „Skonfiguruj fine-tuning" w Treningu. hydrateFtConfig ładuje
  // tylko realny zapis z localStorage (albo nic → zostajemy na sft, bez mutacji).
  let objective = 'sft';
  if (hydrateFtConfig(pid) && ftConfig[pid] && ftConfig[pid].objective) {
    objective = String(ftConfig[pid].objective).toLowerCase();
  }
  if (!['sft', 'kd', 'dpo'].includes(objective)) objective = 'sft';
  const OBJ_HINTS = {
    sft: tr('distill.obj_hint_sft'),
    kd: tr('distill.obj_hint_kd'),
    dpo: tr('distill.obj_hint_dpo'),
  };
  const setObjective = (o) => {
    objective = o;
    byId('ml-distill-dpo-box').hidden = o !== 'dpo';
    const hint = byId('ml-distill-obj-hint');
    if (hint) hint.textContent = OBJ_HINTS[o] || '';
    ['sft', 'kd', 'dpo'].forEach((k) =>
      byId('ml-distill-obj-' + k)?.setAttribute('variant', k === o ? 'primary' : 'ghost'));
  };
  ['sft', 'kd', 'dpo'].forEach((k) =>
    byId('ml-distill-obj-' + k)?.addEventListener('click', () => setObjective(k)));
  if (editor) setObjective(objective); // odzwierciedl stan początkowy (z Model bazowy) w UI

  byId('ml-distill-go')?.addEventListener('click', async () => {
    const teacher = String(byId('ml-distill-teacher')?.value || '').trim();
    if (!teacher) {
      toast(tr('distill.teacher_required'), 'error');
      return;
    }
    const payload = {
      projectId: pid,
      datasetName: String(byId('ml-distill-name')?.value || '').trim() || `${tr('distill.default_name')}-${Date.now()}`,
      questionSource: source,
      teacherModel: teacher,
      answerInstruction: String(byId('ml-distill-instr')?.value || '').trim() || undefined,
      temperature: Math.max(0, Math.min(2, Number(byId('ml-distill-temp')?.value ?? 0.2) || 0)),
      maxTokens: Math.max(16, Math.min(8192, Number(byId('ml-distill-maxtok')?.value || 768) | 0)),
      objective,
    };
    if (objective === 'dpo') {
      payload.rejectedModel = String(byId('ml-distill-rejmodel')?.value || '').trim() || undefined;
      payload.rejectedInstruction = String(byId('ml-distill-rejinstr')?.value || '').trim() || undefined;
    }
    if (source === 'generate') {
      payload.generatePrompt = String(byId('ml-distill-prompt')?.value || '').trim();
      payload.questionModel = String(byId('ml-distill-qmodel')?.value || '').trim() || undefined;
      payload.numQuestions = Math.max(1, Math.min(500, Number(byId('ml-distill-num')?.value || 10) | 0));
      if (!payload.generatePrompt) {
        toast(tr('distill.goal_required'), 'error');
        return;
      }
    } else {
      payload.sourceDatasetId = String(byId('ml-distill-srcds')?.value || '');
      payload.questionField = String(byId('ml-distill-field')?.value || '').trim() || undefined;
      if (!payload.sourceDatasetId) {
        toast(tr('distill.source_dataset_required'), 'error');
        return;
      }
    }
    byId('ml-distill-go')?.setAttribute('disabled', 'true');
    try {
      const resp = await ApiBinary.one('mlStudioDistillGenerateRequest', payload);
      pollDistill(resp.datasetId);
    } catch (e) {
      toast(tr('start_error', { error: mlProblem(e) }), 'error');
      byId('ml-distill-go')?.removeAttribute('disabled');
    }
  });

  function pollDistill(datasetId) {
    const box = byId('ml-distill-progress');
    if (!box) return;
    box.hidden = false;
    const tick = async () => {
      let st;
      try {
        st = await ApiBinary.one('mlStudioDistillGenerateStatusRequest', { datasetId });
      } catch (e) {
        box.innerHTML = `<span class="ml-studio-err">${trh('distill.poll_error', { error: mlProblem(e) })}</span>`;
        return;
      }
      const done = st.done || 0;
      const total = st.total || 0;
      const pct = total ? Math.round((done / total) * 100) : 0;
      const samples = Array.isArray(st.samples) ? st.samples : [];
      box.innerHTML = `
        <div>${escapeHtml(I18n.t('common.status'))}: <strong>${escapeHtml(st.status || '')}</strong> ${total ? `(${done}/${total}, ${pct}%)` : ''}</div>
        ${st.error ? `<div class="ml-studio-err">${escapeHtml(mlProblem(st.error))}</div>` : ''}
        <div class="ml-studio-progress-bar" style="height:8px;background:var(--surface-2);border-radius:4px;overflow:hidden;margin:6px 0;"><div style="width:${pct}%;height:100%;background:var(--accent);"></div></div>
        ${samples.length ? `<div class="ml-studio-distill-samples">${samples.map((s) => `<div class="qa" style="border:1px solid var(--border);border-radius:6px;padding:8px;margin:6px 0;"><div style="font-weight:600;">${escapeHtml(s.question || '')}</div><div style="opacity:0.85;margin-top:4px;white-space:pre-wrap;">${s.rejected ? '✓ ' : ''}${escapeHtml(s.answer || '')}</div>${s.rejected ? `<div style="opacity:0.7;margin-top:4px;white-space:pre-wrap;color:var(--danger,#c66);">✗ ${escapeHtml(s.rejected)}</div>` : ''}</div>`).join('')}</div>` : ''}`;
      if (st.status === 'completed') {
        toast(tr('distill.ready'), 'success');
        byId('ml-distill-go')?.removeAttribute('disabled');
        return;
      }
      if (st.status === 'failed' || st.status === 'unknown') {
        byId('ml-distill-go')?.removeAttribute('disabled');
        return;
      }
      setTimeout(tick, 2000);
    };
    tick();
  }

  // ---- Podgląd i ręczna edycja datasetu (wiersze JSONL) ----
  const editRowsBox = byId('ml-distill-edit-rows');
  const editActions = byId('ml-distill-edit-actions');
  const editStatus = byId('ml-distill-edit-status');
  let editCols = ['question', 'answer']; // wykrywane z danych; fallback SFT
  let editDatasetId = '';
  let editTruncated = false; // true gdy załadowano tylko część dużego datasetu
  let editPending = false; // true gdy dataset w trakcie generacji (distill_status=pending)

  const rowFieldHtml = (col, val) =>
    `<div style="flex:1;min-width:0;"><div class="ml-studio-hint" style="margin-bottom:2px;">${escapeHtml(col)}</div>` +
    `<textarea data-col="${escapeAttr(col)}" rows="2"${editor ? '' : ' readonly'} style="width:100%;box-sizing:border-box;padding:6px;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);color:var(--text);">${escapeHtml(val)}</textarea></div>`;

  const addRowEl = (obj) => {
    const row = document.createElement('div');
    row.className = 'ml-distill-edit-row';
    row.style = 'display:flex;gap:8px;align-items:flex-start;margin:6px 0;padding:8px;border:1px solid var(--border);border-radius:6px;';
    row.innerHTML = editCols.map((c) => rowFieldHtml(c, obj && obj[c] != null ? String(obj[c]) : '')).join('');
    if (editor) {
      const del = document.createElement('tf-button');
      del.setAttribute('variant', 'ghost');
      del.setAttribute('icon', 'trash');
      del.setAttribute('title', tr('distill.delete_row'));
      del.style.alignSelf = 'center';
      del.addEventListener('click', () => row.remove());
      row.appendChild(del);
    }
    editRowsBox.appendChild(row);
  };

  const collectRows = () => {
    const out = [];
    editRowsBox.querySelectorAll('.ml-distill-edit-row').forEach((row) => {
      const o = {};
      let any = false;
      row.querySelectorAll('textarea[data-col]').forEach((ta) => {
        const v = ta.value.trim();
        o[ta.getAttribute('data-col')] = v;
        if (v) any = true;
      });
      if (any) out.push(JSON.stringify(o)); // pomijamy całkowicie puste wiersze
    });
    return out;
  };

  const editMeta = byId('ml-distill-edit-meta');
  const OBJ_LABEL = { sft: tr('distill.obj_sft'), dpo: tr('distill.obj_dpo'), kd: tr('distill.obj_kd') };
  const renderMeta = (metaStr) => {
    let m = null;
    try { m = metaStr ? JSON.parse(metaStr) : null; } catch (_) { m = null; }
    if (!m || typeof m !== 'object') { editMeta.style.display = 'none'; return; }
    const parts = [];
    if (m.objective) parts.push(`${trh('distill.meta_variant')} <strong>${escapeHtml(OBJ_LABEL[m.objective] || String(m.objective).toUpperCase())}</strong>`);
    if (m.teacher_model) parts.push(`${trh('distill.meta_teacher')} <strong>${escapeHtml(m.teacher_model)}</strong>`);
    if (m.question_source) parts.push(`${trh('distill.meta_question_source')} ${escapeHtml(m.question_source)}${m.question_model ? ` (${trh('distill.meta_model')} ${escapeHtml(m.question_model)})` : ''}`);
    if (m.rejected_model) parts.push(`${trh('distill.meta_rejecting')} ${escapeHtml(m.rejected_model)}`);
    if (m.generate_prompt) parts.push(trh('distill.meta_goal', { text: String(m.generate_prompt).slice(0, 140) }));
    editMeta.innerHTML = parts.length ? `${trh('distill.meta_origin')} - ${parts.join(' · ')}` : '';
    editMeta.style.display = parts.length ? 'block' : 'none';
  };

  byId('ml-distill-edit-load')?.addEventListener('click', async () => {
    const dsid = String(byId('ml-distill-edit-ds')?.value || '');
    if (!dsid) { toast(tr('distill.select_dataset'), 'error'); return; }
    editStatus.textContent = tr('distill.loading');
    try {
      // limit chroni przeglądarkę (rozmiar odpowiedzi + liczba textarea). Dobrany
      // wysoko, bo datasety destylacji są zwykle małe; gdy total > limit, ładujemy
      // tylko część i BLOKUJEMY zapis (zapis nadpisuje całość → utrata reszty).
      const LIMIT = 5000;
      const resp = await ApiBinary.one('mlStudioDatasetRowsRequest', { datasetId: dsid, limit: LIMIT });
      const raw = Array.isArray(resp.rows) ? resp.rows : [];
      const parsed = raw.map((r) => { try { return JSON.parse(r); } catch (_) { return null; } })
        .filter((o) => o && typeof o === 'object');
      // UNIA kluczy ze WSZYSTKICH wierszy (nie tylko [0]) - inaczej pola obecne
      // tylko w dalszych wierszach nie byłyby renderowane i przepadłyby przy zapisie.
      const keySet = new Set();
      parsed.forEach((o) => Object.keys(o).forEach((k) => keySet.add(k)));
      editCols = keySet.size ? [...keySet] : ['question', 'answer'];
      editDatasetId = dsid;
      editRowsBox.innerHTML = '';
      parsed.forEach((o) => addRowEl(o));
      if (editor) {
        if (!parsed.length) addRowEl(null); // pusty dataset → jeden pusty wiersz do wypełnienia
        editActions.style.display = 'flex';
      }
      renderMeta(resp.meta);
      const total = resp.total ?? parsed.length;
      // Blokujemy zapis w dwóch przypadkach: (a) załadowano tylko część dużego
      // datasetu (zapis nadpisałby resztę); (b) dataset w trakcie generacji
      // (pending) - zapis oznaczyłby go jako completed i kolidował z tłem.
      editTruncated = total > parsed.length;
      editPending = !!resp.pending;
      const saveBtn = byId('ml-distill-edit-save');
      if (editTruncated || editPending) saveBtn?.setAttribute('disabled', 'true');
      else saveBtn?.removeAttribute('disabled');
      editStatus.textContent = editPending
        ? tr(editor ? 'distill.edit_pending' : 'distill.view_pending')
        : editTruncated
          ? tr(editor ? 'distill.edit_truncated' : 'distill.view_truncated', { loaded: parsed.length, total })
          : tr('distill.edit_loaded', { count: parsed.length, columns: editCols.join(' · ') });
    } catch (e) {
      editStatus.textContent = tr('distill.load_error', { error: mlProblem(e) });
    }
  });

  byId('ml-distill-edit-add')?.addEventListener('click', () => addRowEl(null));

  byId('ml-distill-edit-save')?.addEventListener('click', async () => {
    if (!editDatasetId) { toast(tr('distill.load_first'), 'error'); return; }
    if (editTruncated) { toast(tr('distill.save_disabled_truncated'), 'error'); return; }
    if (editPending) { toast(tr('distill.save_disabled_pending'), 'error'); return; }
    const rows = collectRows();
    editStatus.textContent = tr('saving');
    try {
      const resp = await ApiBinary.one('mlStudioDatasetRowsSaveRequest', { datasetId: editDatasetId, rows });
      editStatus.textContent = tr('distill.rows_saved', { count: resp.rowCount ?? rows.length });
      toast(tr('distill.dataset_saved'), 'success');
    } catch (e) {
      editStatus.textContent = tr('save_error', { error: mlProblem(e) });
      toast(tr('distill.dataset_save_failed'), 'error');
    }
  });

  // Populacja tf-select datasetów (tf-select przyjmuje opcje przez setOptions).
  byId('ml-distill-edit-ds')?.setOptions?.(
    [{ label: tr('distill.select_dataset_option'), value: '' }].concat(
      datasets.map((d) => ({
        label: d.name || tr('unnamed'),
        value: String(d.datasetId || d.id || ''),
      })),
    ),
    '',
  );
}

// =============================================================================
// Zakładka „Model bazowy" - f00 (wybór modelu) + f01 (metoda i hiperparametry).
// Auto-zapis do ftConfig[pid] przy każdej zmianie, plus jawny przycisk „Zapisz".
// =============================================================================
function renderFtModelTab(panel, p) {
  const pid = projectId(p);
  const cfg = getFtConfig(pid);
  const isDistill = (p.projectType ?? '') === 'distillation';

  const modelCards = FT_BASE_MODELS.map((m) => `
    <button type="button" class="ml-studio-train-engine-card ml-studio-ft-model-card${cfg.baseModel === m.id ? ' selected' : ''}"
            data-model="${escapeAttr(m.id)}" aria-pressed="${cfg.baseModel === m.id}">
      <div class="ml-studio-train-engine-ico">${sprite('brain')}</div>
      <div class="ml-studio-train-engine-body">
        <div class="ml-studio-train-engine-title">${escapeHtml(m.name)}${m.recommended ? ` <span class="ml-studio-ft-rec">${trh('ft.recommended')}</span>` : ''}</div>
        <p class="ml-studio-train-engine-text">${trh(m.subKey)}</p>
        <div class="ml-studio-ft-spec">
          <span class="sp">${trh('ft.spec_params')}<b>${escapeHtml(m.params)}</b></span>
          <span class="sp">${trh('ft.spec_context')}<b>${escapeHtml(m.context)}</b></span>
          <span class="sp">${trh('ft.spec_license')}<b>${escapeHtml(m.license)}</b></span>
        </div>
        <div class="ml-studio-ft-origin-row">${ftSourceChip(m.source)}<span class="ml-studio-ft-cap">${trh('ft.cap_llm')}</span></div>
      </div>
    </button>
  `).join('');

  const customSelected = cfg.baseModel === '__custom__';
  const customCard = `
    <button type="button" class="ml-studio-train-engine-card ml-studio-ft-model-card${customSelected ? ' selected' : ''}"
            data-model="__custom__" aria-pressed="${customSelected}">
      <div class="ml-studio-train-engine-ico">${sprite('plus')}</div>
      <div class="ml-studio-train-engine-body">
        <div class="ml-studio-train-engine-title">${trh('ft.custom_title')}</div>
        <p class="ml-studio-train-engine-text">${trh('ft.custom_text')}</p>
        <tf-input id="ml-studio-ft-custom-repo" placeholder="${trh('example_value', { value: 'Qwen/Qwen2.5-0.5B-Instruct' })}"
                  value="${escapeAttr(cfg.customRepo || '')}"></tf-input>
        <div class="ml-studio-ft-origin-row">${ftSourceChip('hf')}<span class="ml-studio-ft-cap">${trh('ft.cap_checked_later')}</span></div>
      </div>
    </button>
  `;

  const objectiveCards = FT_OBJECTIVES.map((o) => `
    <button type="button" class="ml-studio-ft-axis-card${cfg.objective === o.id ? ' selected' : ''}"
            data-objective="${escapeAttr(o.id)}" aria-pressed="${cfg.objective === o.id}">
      <div class="ml-studio-ft-axis-name">${escapeHtml(o.name)}</div>
      <p class="ml-studio-ft-axis-desc">${trh(o.descKey)}</p>
    </button>
  `).join('');

  const methodCards = FT_METHODS.map((m) => `
    <button type="button" class="ml-studio-train-engine-card ml-studio-ft-method-card${cfg.method === m.id ? ' selected' : ''}"
            data-method="${escapeAttr(m.id)}" aria-pressed="${cfg.method === m.id}">
      <div class="ml-studio-train-engine-body">
        <div class="ml-studio-train-engine-title">${escapeHtml(m.name)}</div>
        <p class="ml-studio-train-engine-text">${trh(m.descKey)}</p>
        <span class="ml-studio-ft-vram ${escapeAttr(m.tone)}">${escapeHtml(m.vram)} VRAM</span>
      </div>
    </button>
  `).join('');

  const hpInputs = FT_HYPERPARAMS.map((h) => `
    <div class="ml-studio-ft-hp-field${h.lora ? ' ml-studio-ft-lora-field' : ''}">
      <tf-input type="number" label="${escapeAttr(hpLabel(h))}" id="ml-studio-ft-hp-${escapeAttr(h.key)}"
                value="${escapeAttr(String(cfg.hyperparams[h.key]))}" min="${escapeAttr(String(h.min))}" step="${escapeAttr(h.step)}"></tf-input>
    </div>
  `).join('');

  panel.innerHTML = `
    <div class="ml-studio-ft">
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('package')} ${trh('tab.base_model')}
          <span class="ml-studio-data-hint">${trh('ft.base_model_hint')}</span>
        </div>
        <div class="ml-studio-train-engine-grid ml-studio-ft-model-grid" id="ml-studio-ft-models">
          ${modelCards}
          ${customCard}
        </div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('tune')} ${trh('ft.method_title')}
          <span class="ml-studio-data-hint">${trh('ft.method_hint')}</span>
        </div>
        <div class="ml-studio-ft-axis-label">${trh('ft.axis_objective')}${isDistill ? ` <span class="ml-studio-data-hint">${trh('ft.axis_objective_distill')}</span>` : ''}</div>
        <div class="ml-studio-ft-axis-grid" id="ml-studio-ft-objectives">${objectiveCards}</div>
        <div class="ml-studio-ft-teacher-field" id="ml-studio-ft-teacher-field"
             style="${cfg.objective === 'kd' ? '' : 'display:none'};margin:8px 0 4px">
          <tf-input label="${trh('ft.teacher_label')}" id="ml-studio-ft-teacher"
                    value="${escapeAttr(cfg.teacherModel || '')}"
                    placeholder="${trh('example_value', { value: 'Qwen/Qwen2.5-7B-Instruct' })}"
                    hint="${trh('ft.teacher_hint')}"></tf-input>
        </div>
        <div class="ml-studio-ft-axis-label">${trh('ft.axis_method')}</div>
        <div class="ml-studio-train-engine-grid ml-studio-ft-method-grid" id="ml-studio-ft-methods">${methodCards}</div>
        <div class="ml-studio-ft-combo" id="ml-studio-ft-combo"></div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('tune')} ${trh('hp.title')}
          <span class="ml-studio-data-hint">${trh('hp.hint')}</span>
        </div>
        <div class="ml-studio-ft-hp-grid" id="ml-studio-ft-hp">${hpInputs}</div>
      </section>

      <div class="ml-studio-data-origin">
        <div class="ml-studio-data-origin-ico">${sprite('info')}</div>
        <div>
          <div class="ml-studio-data-origin-title">${trh('ft.data_origin_title')}</div>
          <p class="ml-studio-data-origin-text">${tr('ft.data_origin_text')}</p>
        </div>
      </div>

      <div class="ml-studio-train-actions">
        <tf-button variant="primary" icon="check" id="ml-studio-ft-save">${trh('ft.save_config')}</tf-button>
      </div>
    </div>
  `;

  const comboEl = byId('ml-studio-ft-combo');
  const updateCombo = () => {
    if (!comboEl) return;
    const m = FT_METHODS.find((x) => x.id === cfg.method);
    comboEl.innerHTML = `
      <span class="ml-studio-ft-combo-eq">${escapeHtml(objectiveLabel(cfg.objective))} <span class="op">×</span> ${escapeHtml(methodLabel(cfg.method))}</span>
      <span class="ml-studio-ft-combo-vram">${escapeHtml(m ? m.vram : '')} VRAM</span>
    `;
  };

  // Pola LoRA nie mają sensu przy Full fine-tune - chowamy je w tym trybie.
  const updateLoraVisibility = () => {
    const hide = cfg.method === 'full';
    panel.querySelectorAll('.ml-studio-ft-lora-field').forEach((el) => {
      el.hidden = hide;
    });
  };

  // Wybór karty modelu.
  byId('ml-studio-ft-models')?.querySelectorAll('.ml-studio-ft-model-card').forEach((card) => {
    card.addEventListener('click', () => {
      cfg.baseModel = card.getAttribute('data-model');
      panel.querySelectorAll('.ml-studio-ft-model-card').forEach((c) => {
        const on = c === card;
        c.classList.toggle('selected', on);
        c.setAttribute('aria-pressed', String(on));
      });
    });
  });
  // Repo HF: zapis do customRepo; wpisanie repo nie kradnie zaznaczenia karty,
  // ale klik w pole zaznacza kartę „Własny".
  const customRepoInput = byId('ml-studio-ft-custom-repo');
  customRepoInput?.addEventListener('input', () => {
    cfg.customRepo = customRepoInput.value || '';
  });
  customRepoInput?.addEventListener('focus', () => {
    cfg.baseModel = '__custom__';
    panel.querySelectorAll('.ml-studio-ft-model-card').forEach((c) => {
      const on = c.getAttribute('data-model') === '__custom__';
      c.classList.toggle('selected', on);
      c.setAttribute('aria-pressed', String(on));
    });
  });

  // Wybór celu (oś 1).
  byId('ml-studio-ft-objectives')?.querySelectorAll('.ml-studio-ft-axis-card').forEach((card) => {
    card.addEventListener('click', () => {
      cfg.objective = card.getAttribute('data-objective');
      panel.querySelectorAll('.ml-studio-ft-axis-card').forEach((c) => {
        const on = c === card;
        c.classList.toggle('selected', on);
        c.setAttribute('aria-pressed', String(on));
      });
      // Pole nauczyciela tylko dla KD.
      const tf = byId('ml-studio-ft-teacher-field');
      if (tf) tf.style.display = cfg.objective === 'kd' ? '' : 'none';
      updateCombo();
    });
  });

  // Auto-zapis modelu-nauczyciela (KD).
  byId('ml-studio-ft-teacher')?.addEventListener('input', (e) => {
    cfg.teacherModel = (e.target.value || '').trim();
  });

  // Wybór parametryzacji (oś 2).
  byId('ml-studio-ft-methods')?.querySelectorAll('.ml-studio-ft-method-card').forEach((card) => {
    card.addEventListener('click', () => {
      cfg.method = card.getAttribute('data-method');
      panel.querySelectorAll('.ml-studio-ft-method-card').forEach((c) => {
        const on = c === card;
        c.classList.toggle('selected', on);
        c.setAttribute('aria-pressed', String(on));
      });
      updateCombo();
      updateLoraVisibility();
    });
  });

  // Auto-zapis hiperparametrów (liczby).
  for (const h of FT_HYPERPARAMS) {
    const el = byId('ml-studio-ft-hp-' + h.key);
    el?.addEventListener('input', () => {
      const num = Number(el.value);
      if (!Number.isNaN(num)) cfg.hyperparams[h.key] = num;
    });
  }

  byId('ml-studio-ft-save')?.addEventListener('click', () => {
    if (cfg.baseModel === '__custom__' && !String(cfg.customRepo || '').trim()) {
      toast(tr('ft.custom_repo_required'), 'error');
      return;
    }
    persistFtConfig(pid);
    toast(tr('ft.config_saved'), 'success');
  });

  updateCombo();
  updateLoraVisibility();
}

// Efektywny identyfikator modelu bazowego (repo HF gdy wybrano „Własny").
function ftEffectiveBaseModel(cfg) {
  if (cfg.baseModel === '__custom__') return String(cfg.customRepo || '').trim();
  return cfg.baseModel;
}

// =============================================================================
// Zakładka „Trening" (f02) - podsumowanie konfiguracji, wybór datasetu, start
// jobu i widok LIVE z pollingiem statusu (pasek postępu, KPI, krzywa loss).
// =============================================================================
function renderFtTrainTab(panel, p, { selectTab, chosen }) {
  const pid = projectId(p);
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  listDatasets(pid)
    .then((datasets) => renderFtTrainContent(panel, p, pid, datasets, { selectTab, chosen }))
    .catch((err) => {
      panel.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('data.load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      panel.appendChild(empty);
    });
}

function renderFtTrainContent(panel, p, pid, datasets, { selectTab, chosen }) {
  // Brak danych → kierujemy do zakładki Dane.
  if (!datasets.length) {
    panel.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'database');
    empty.setAttribute('title', tr('ft.no_dataset'));
    empty.setAttribute('message', tr('ft.no_dataset_message'));
    panel.appendChild(empty);
    return;
  }
  // Brak konfiguracji → kierujemy do zakładki Model bazowy. Najpierw próba
  // hydratacji zapisanego configu (localStorage) - po reloadzie/nowej sesji
  // wcześniej zapisana konfiguracja wraca zamiast pustego stanu.
  hydrateFtConfig(pid);
  if (!ftConfig[pid]) {
    panel.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'sparkle');
    empty.setAttribute('title', tr('ft.configure_first'));
    empty.setAttribute('message', tr('ft.configure_first_message'));
    panel.appendChild(empty);
    return;
  }

  const cfg = ftConfig[pid];
  const datasetOptions = datasets.map((d) => ({
    value: String(d.datasetId ?? ''),
    label: d.name || tr('unnamed'),
  }));
  const onlyOne = datasetOptions.length === 1;

  panel.innerHTML = `
    <div class="ml-studio-ft">
      <section class="ml-studio-data-card" id="ml-studio-ft-setup">
        <div class="ml-studio-data-head">${sprite('cpu')} ${trh('train.config_title')}
          <span class="ml-studio-data-hint">${trh('ft.config_summary_hint')}</span>
        </div>
        <div class="ml-studio-ft-summary">
          <div class="ml-studio-ft-sum-line"><span class="k">${trh('tab.base_model')}</span><span class="v">${escapeHtml(ftEffectiveBaseModel(cfg) || tr('none_paren'))}</span></div>
          <div class="ml-studio-ft-sum-line"><span class="k">${trh('ft.method')}</span><span class="v">${escapeHtml(objectiveLabel(cfg.objective))} × ${escapeHtml(methodLabel(cfg.method))}</span></div>
          <div class="ml-studio-ft-sum-line"><span class="k">${trh('hp.title')}</span><span class="v">${trh('ft.hp_summary', { lr: cfg.hyperparams.learningRate, batch: cfg.hyperparams.batchSize, epochs: cfg.hyperparams.epochs })}</span></div>
        </div>
        ${onlyOne ? '' : `<tf-select id="ml-studio-ft-dataset" label="${trh('train.dataset')}"></tf-select>`}
        <div class="ml-studio-ft-resources" style="display:flex;gap:10px;flex-wrap:wrap;align-items:flex-end;margin-top:8px">
          <tf-select id="ml-studio-ft-node" label="${trh('train.node')}" style="flex:1;min-width:200px"></tf-select>
          <tf-input type="number" id="ml-studio-ft-gpus" label="${trh('train.gpus_all')}" value="0" min="0" max="64" step="1" style="width:150px"></tf-input>
          <tf-toggle id="ml-studio-ft-multirig" label="${trh('train.multirig')}"></tf-toggle>
        </div>
        <div id="ml-studio-ft-copy"></div>
        <div class="ml-studio-train-actions">
          <tf-button variant="primary" icon="play" id="ml-studio-ft-run">${trh('train.start')}</tf-button>
        </div>
      </section>

      <div id="ml-studio-ft-live"></div>
    </div>
  `;

  let held = false;
  let starting = false;
  const syncRun = () => byId('ml-studio-ft-run')?.toggleAttribute('disabled', held || starting);
  const follow = followCopy(byId('ml-studio-ft-copy'), (hold) => { held = hold; syncRun(); });
  trainingCopy(panel, datasets, (id) => renderFtTrainTab(panel, p, { selectTab, chosen: id }));
  let datasetId = chosen || datasetOptions[0].value;
  const checkDataset = () => follow(datasets.find((d) => String(d.datasetId) === datasetId), 'llm');
  checkDataset();
  if (!onlyOne) {
    const sel = byId('ml-studio-ft-dataset');
    sel?.setOptions(datasetOptions, datasetId);
    sel?.addEventListener('change', (e) => {
      datasetId = e.detail?.value || sel.value || datasetId;
      checkDataset();
    });
  }

  // Węzeł treningowy: „Lokalnie" + węzły mesh (zaufane). Pusty target = lokalnie.
  cfg.targetNodeId = cfg.targetNodeId || '';
  cfg.numGpus = cfg.numGpus ?? 0;
  cfg.multiRig = Boolean(cfg.multiRig);
  const nodeSel = byId('ml-studio-ft-node');
  if (nodeSel) {
    nodeSel.setOptions([{ value: '', label: tr('train.node_local') }], cfg.targetNodeId);
    ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }).then((nodes) => {
      nodeSel.setOptions([{ value: '', label: tr('train.node_local') }, ...nodeOptions(nodes)], cfg.targetNodeId);
    }).catch(() => {});
    nodeSel.addEventListener('change', (e) => { cfg.targetNodeId = e.detail?.value || nodeSel.value || ''; });
  }
  byId('ml-studio-ft-gpus')?.addEventListener('change', (e) => {
    cfg.numGpus = Math.max(0, parseInt(e.detail?.value ?? e.target?.value ?? '0', 10) || 0);
  });
  byId('ml-studio-ft-multirig')?.addEventListener('change', (e) => {
    cfg.multiRig = Boolean(e.detail?.checked ?? e.target?.checked);
  });

  byId('ml-studio-ft-run')?.addEventListener('click', async () => {
    const baseModel = ftEffectiveBaseModel(cfg);
    if (!baseModel) {
      toast(tr('ft.base_model_missing'), 'error');
      return;
    }
    if (!datasetId) {
      toast(tr('train.dataset_required'), 'error');
      return;
    }
    const teacherModel = (cfg.teacherModel || '').trim();
    if (cfg.objective === 'kd' && !teacherModel) {
      toast(tr('ft.kd_teacher_required'), 'error');
      return;
    }
    if (cfg.multiRig && !cfg.targetNodeId) {
      toast(tr('train.multirig_needs_node'), 'error');
      return;
    }
    starting = true;
    syncRun();
    try {
      const payload = {
        projectId: pid,
        datasetId,
        baseModel,
        method: cfg.method,
        objective: cfg.objective,
        teacherModel: cfg.objective === 'kd' ? teacherModel : null,
        mergeAdapter: cfg.method !== 'full' && Boolean(cfg.mergeAdapter),
        targetNodeId: cfg.targetNodeId || undefined,
        numGpus: cfg.numGpus || 0,
        // Multi-rig: A wypełni masterAddr (LAN-IP węzła zdalnego); UI deklaruje
        // tylko liczbę węzłów i port rendezvous. nnodes=2 (A + wybrany rig).
        dist: (cfg.multiRig && cfg.targetNodeId)
          ? { nnodes: 2, nodeRank: 0, masterAddr: '', masterPort: 29500 }
          : undefined,
        hyperparams: {
          learningRate: cfg.hyperparams.learningRate,
          batchSize: cfg.hyperparams.batchSize,
          gradAccumSteps: cfg.hyperparams.gradAccumSteps,
          epochs: cfg.hyperparams.epochs,
          loraR: cfg.hyperparams.loraR,
          loraAlpha: cfg.hyperparams.loraAlpha,
          loraDropout: cfg.hyperparams.loraDropout,
          maxSeqLen: cfg.hyperparams.maxSeqLen,
        },
      };
      const resp = await ApiBinary.one('mlStudioFtTrainStartRequest', payload);
      const runId = resp.runId;
      if (!runId) throw new Error(tr('train.no_run_id'));
      // Po starcie chowamy konfigurację i pokazujemy widok LIVE z pollingiem.
      const setup = byId('ml-studio-ft-setup');
      if (setup) setup.hidden = true;
      startFtLive(byId('ml-studio-ft-live'), runId, { selectTab });
    } catch (err) {
      starting = false;
      syncRun();
      toast(tr('train.start_failed', { error: mlProblem(err) }), 'error', 9000);
      checkDataset();
    }
  });
}

// How far a training is, as its trainer said. A total of 0 means that nobody has told it yet: then
// only a step that was reached is a fact, and before the first one nothing is known at all.
function ftProgress(st) {
  const step = Number(st.step ?? 0);
  const total = Number(st.totalSteps ?? 0);
  const ended = !ACTIVE_RUN_STATUSES.includes(String(st.status || 'running'));
  if (total > 0) {
    const pct = Math.max(0, Math.min(100, Math.round((step / total) * 100)));
    return { ended, total, pct, steps: `${step} / ${total}`, label: `${tr('train.step_of', { step, total })} · ${pct}%` };
  }
  if (step > 0) return { ended, total, pct: 0, steps: String(step), label: tr('train.step_n', { step }) };
  return { ended, total, pct: 0, steps: '-', label: ended ? '' : tr('train.progress_unknown') };
}

// Widok LIVE + polling co 2 s. Renderuje pasek postępu, KPI i krzywą loss (SVG)
// z danych statusu. Interwał czyszczony przez stopFtPolling (przy zakończeniu,
// przełączeniu zakładki lub unmount ekranu).
function startFtLive(host, runId, { selectTab }) {
  if (!host) return;
  stopFtPolling();
  host.innerHTML = `
    <section class="ml-studio-data-card ml-studio-ft-live">
      <div class="ml-studio-data-head">${sprite('cpu')} ${trh('train.live_title')}
        <span class="ml-studio-ft-status" id="ml-studio-ft-status-badge"><tf-badge tone="warning" value="${trh('train.badge_running')}"></tf-badge></span>
      </div>
      <div class="ml-studio-ft-progress">
        <div class="ml-studio-ft-progress-meta" id="ml-studio-ft-progress-meta"><tf-spinner size="sm"></tf-spinner> ${trh('train.progress_unknown')}</div>
        <tf-progress-bar id="ml-studio-ft-progress-bar" value="0" tone="accent"></tf-progress-bar>
      </div>
      <div class="ml-studio-ft-kpi-grid" id="ml-studio-ft-kpi"></div>
      <div class="ml-studio-ft-chart-wrap">
        <div class="ml-studio-ft-chart-head">
          <span class="ml-studio-ft-chart-title">${trh('train.loss_curve')}</span>
          <span class="ml-studio-ft-chart-legend">
            <span class="lg"><span class="sw train"></span>${trh('train.line_train')}</span>
            <span class="lg"><span class="sw eval"></span>${trh('train.line_eval')}</span>
          </span>
        </div>
        <div id="ml-studio-ft-chart"></div>
      </div>
      <div class="ml-studio-ft-done" id="ml-studio-ft-done" hidden></div>
    </section>
  `;

  const renderStatus = (st) => {
    const status = String(st.status || 'running');
    // Faza transferu datasetu przez mesh (trening na zdalnym węźle) - pasek B/s.
    if (status === 'syncing') {
      const syncPhase = String(st.syncPhase ?? 'syncing');
      const sent = Number(st.syncBytesSent ?? 0);
      const tot = Number(st.syncBytesTotal ?? 0);
      const rate = Number(st.syncRateBps ?? 0);
      const pct = tot > 0 ? Math.max(0, Math.min(100, Math.round((sent / tot) * 100))) : 0;
      const phaseLabel = escapeHtml(tr(syncPhase === 'zipping' ? 'train.sync_zipping'
        : syncPhase === 'starting' ? 'train.sync_starting'
        : 'train.sync_transfer'));
      const meta = byId('ml-studio-ft-progress-meta');
      const bar = byId('ml-studio-ft-progress-bar');
      if (meta) {
        meta.innerHTML = syncPhase === 'syncing'
          ? `${phaseLabel} · ${fmtBytes(sent)} / ${fmtBytes(tot)} · ${pct}% · ${fmtRate(rate)}`
          : `<tf-spinner size="sm"></tf-spinner> ${phaseLabel}`;
      }
      if (bar) bar.setAttribute('value', String(pct));
      const kpi = byId('ml-studio-ft-kpi');
      if (kpi) {
        kpi.innerHTML = `
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_sent')}</div><div class="val">${fmtBytes(sent)}</div></div>
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_size')}</div><div class="val">${fmtBytes(tot)}</div></div>
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_speed')}</div><div class="val">${fmtRate(rate)}</div></div>`;
      }
      const badge = byId('ml-studio-ft-status-badge');
      if (badge) badge.innerHTML = `<tf-badge tone="info" value="${trh('status.syncing')}"></tf-badge>`;
      return;
    }
    const progress = ftProgress(st);
    const trainLoss = st.trainLoss;
    const evalLoss = st.evalLoss;
    const curve = Array.isArray(st.lossCurve) ? (st.lossCurve) : [];

    // Without a total the bar has nothing to show, so a spinner says that the training goes on.
    const meta = byId('ml-studio-ft-progress-meta');
    const bar = byId('ml-studio-ft-progress-bar');
    if (meta) {
      const spinner = progress.total > 0 || progress.ended ? '' : '<tf-spinner size="sm"></tf-spinner> ';
      meta.innerHTML = `${spinner}${escapeHtml(progress.label)}`;
    }
    if (bar) bar.setAttribute('value', String(progress.pct));

    // KPI: tylko realne wartości ze statusu.
    const kpi = byId('ml-studio-ft-kpi');
    if (kpi) {
      kpi.innerHTML = `
        <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.loss_train')}</div><div class="val">${trainLoss != null ? Number(trainLoss).toFixed(4) : '-'}</div></div>
        <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.loss_eval')}</div><div class="val">${evalLoss != null ? Number(evalLoss).toFixed(4) : '-'}</div></div>
        <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_step')}</div><div class="val">${progress.steps}</div></div>
      `;
    }

    // Krzywa loss (inline SVG).
    const chart = byId('ml-studio-ft-chart');
    if (chart) chart.innerHTML = renderLossChart(curve);

    // Badge statusu.
    const badge = byId('ml-studio-ft-status-badge');
    if (badge) {
      if (status === 'succeeded') badge.innerHTML = `<tf-badge tone="success" value="${trh('train.badge_finished')}"></tf-badge>`;
      else if (status === 'failed') badge.innerHTML = `<tf-badge tone="danger" value="${trh('status.error')}"></tf-badge>`;
      else if (status === 'cancelled') badge.innerHTML = `<tf-badge tone="neutral" value="${trh('status.cancelled')}"></tf-badge>`;
      else badge.innerHTML = `<tf-badge tone="warning" value="${trh('train.badge_running')}"></tf-badge>`;
    }

    if (status === 'succeeded') {
      stopFtPolling();
      const done = byId('ml-studio-ft-done');
      if (done) {
        done.hidden = false;
        done.innerHTML = `
          <div class="ml-studio-ft-done-msg">${sprite('check')} ${trh('train.done_message')}</div>
          <tf-button variant="outline" icon="layers" id="ml-studio-ft-goto-models">${trh('train.goto_models')}</tf-button>
        `;
        byId('ml-studio-ft-goto-models')?.addEventListener('click', () => selectTab && selectTab('Modele'));
      }
      toast(tr('ft.finished'), 'success');
    } else if (status === 'failed') {
      stopFtPolling();
      toast(tr('train.failed', { error: mlProblem(st.error) }), 'error', 9000);
      const done = byId('ml-studio-ft-done');
      if (done) {
        done.hidden = false;
        done.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${escapeHtml(mlProblem(st.error, tr('train.failed_generic')))}</div>`;
      }
    } else if (status === 'cancelled') {
      stopFtPolling();
      const done = byId('ml-studio-ft-done');
      if (done) {
        done.hidden = false;
        done.innerHTML = `<div class="ml-studio-ft-done-msg">${sprite('close')} ${trh('train.cancelled_message')}</div>`;
      }
    }
  };

  const poll = async () => {
    try {
      const st = await ApiBinary.one('mlStudioFtTrainStatusRequest', { runId });
      renderStatus(st);
    } catch (err) {
      stopFtPolling();
      toast(tr('train.poll_failed', { error: mlProblem(err) }), 'error');
    }
  };

  poll();
  ftPollTimer = setInterval(poll, 2000);
}

// Krzywa loss jako inline SVG: oś X = step, Y = loss; dwie linie (train/eval).
// Skalowanie do min/max obu serii. Brak punktów → komunikat „brak danych".
function renderLossChart(curve) {
  const points = (curve || [])
    .map((c) => ({
      step: Number(c.step ?? 0),
      train: c.trainLoss,
      evalv: c.evalLoss,
    }))
    .filter((c) => Number.isFinite(c.step));
  if (points.length < 2) {
    return `<div class="ml-studio-ft-chart-empty">${trh('train.loss_curve_empty')}</div>`;
  }

  const W = 600;
  const H = 220;
  const padX = 8;
  const padY = 12;
  const steps = points.map((p) => p.step);
  const minStep = Math.min(...steps);
  const maxStep = Math.max(...steps);
  const losses = [];
  for (const p of points) {
    if (Number.isFinite(p.train)) losses.push(p.train);
    if (Number.isFinite(p.evalv)) losses.push(p.evalv);
  }
  const minLoss = Math.min(...losses);
  const maxLoss = Math.max(...losses);
  const spanStep = maxStep - minStep || 1;
  const spanLoss = maxLoss - minLoss || 1;

  const x = (s) => padX + ((s - minStep) / spanStep) * (W - 2 * padX);
  const y = (l) => padY + (1 - (l - minLoss) / spanLoss) * (H - 2 * padY);

  const pathFor = (sel) => {
    const segs = [];
    let started = false;
    for (const p of points) {
      const v = sel(p);
      if (!Number.isFinite(v)) continue;
      segs.push(`${started ? 'L' : 'M'}${x(p.step).toFixed(1)},${y(v).toFixed(1)}`);
      started = true;
    }
    return segs.join(' ');
  };

  const trainPath = pathFor((p) => p.train);
  const evalPath = pathFor((p) => p.evalv);
  const grid = [40, 100, 160].map((gy) => `<line x1="0" y1="${gy}" x2="${W}" y2="${gy}" class="grid"/>`).join('');

  return `
    <svg class="ml-studio-ft-loss-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label="${trh('train.loss_curve')}">
      <g>${grid}</g>
      ${trainPath ? `<path class="line train" d="${trainPath}"/>` : ''}
      ${evalPath ? `<path class="line eval" d="${evalPath}"/>` : ''}
    </svg>
  `;
}

// =============================================================================
// Recognition (RF-DETR) - zakładki detekcji obiektów. Dataset COCO podajemy
// PRZEZ ŚCIEŻKĘ do katalogu na serwerze (zbiory obrazów >> limit ramki WS).
// =============================================================================

const RECOG_HP = [
  { key: 'epochs', labelKey: 'hp.epochs', def: 50, step: '1', min: 1 },
  { key: 'batchSize', labelKey: 'hp.batch_size', def: 4, step: '1', min: 1 },
  { key: 'gradAccum', labelKey: 'hp.grad_accum', def: 4, step: '1', min: 1 },
  { key: 'learningRate', labelKey: 'hp.learning_rate', def: 1e-4, step: '0.00001', min: 0 },
  { key: 'resolution', labelKey: 'hp.resolution', def: 576, step: '32', min: 224 },
];

// Hiperparametry klasyfikatora (osobny zestaw niż detekcja). freezeBackbone jest
// przełącznikiem bool i trzymany jest poza tą listą (renderowany jako tf-toggle).
const CLF_HP = [
  { key: 'epochs', labelKey: 'hp.epochs', def: 40, step: '1', min: 1 },
  { key: 'batchSize', labelKey: 'hp.batch_size', def: 32, step: '1', min: 1 },
  { key: 'learningRate', labelKey: 'hp.learning_rate', def: 0.0003, step: '0.0001', min: 0 },
  { key: 'imageSize', labelKey: 'hp.image_size', def: 224, step: '32', min: 96 },
];

// Hiperparametry czytnika OCR (CRNN + CTC). `syntheticPerEpoch` to liczba wierszy
// syntetycznych na epokę (0 = tylko realne odczyty), `realRepeat` ile razy realne
// wiersze powtarzamy w epoce - ręcznych odczytów jest z natury mało, bez powtórzeń
// syntetyk by je zdominował.
const OCR_HP = [
  { key: 'epochs', labelKey: 'hp.epochs', def: 30, step: '1', min: 1 },
  { key: 'batchSize', labelKey: 'hp.batch_size', def: 64, step: '1', min: 1 },
  { key: 'learningRate', labelKey: 'hp.learning_rate', def: 0.001, step: '0.0001', min: 0 },
  { key: 'syntheticPerEpoch', labelKey: 'hp.synthetic_per_epoch', def: 20000, step: '1000', min: 0 },
  { key: 'realRepeat', labelKey: 'hp.real_repeat', def: 8, step: '1', min: 1 },
];

const recogCfg = {};
function defaultOcrHyperparams() {
  const hp = {};
  for (const h of OCR_HP) hp[h.key] = h.def;
  return hp;
}
function defaultClfHyperparams() {
  const hp = {};
  for (const h of CLF_HP) hp[h.key] = h.def;
  hp.freezeBackbone = false;
  return hp;
}
function defaultRecogCfg() {
  const hyperparams = {};
  for (const h of RECOG_HP) hyperparams[h.key] = h.def;
  return {
    datasetId: '', target: 'detection', variant: 'base',
    attribute: '', sourceClass: '', clfVariant: 'mobilenetv4',
    clfHyperparams: defaultClfHyperparams(),
    ocrAttribute: '', ocrSourceClass: '', ocrHyperparams: defaultOcrHyperparams(),
    targetNodeId: '', earlyStopping: true, hyperparams,
  };
}
function getRecogCfg(pid) {
  if (!recogCfg[pid]) recogCfg[pid] = defaultRecogCfg();
  return recogCfg[pid];
}

// Zakładka "Dane" dla recognition - układ z mockupu a-dane.html:
// źródło danych (upload/folder/kamera) → dropzone/ścieżka → galeria miniatur →
// podział train/val/test (liczony jak trener) → tabela zarejestrowanych zbiorów.
// Wszystkie realne ścieżki ingestu (build-from-files, build-from-folder,
// rejestracja COCO, lista datasetów, miniatury) są zachowane, tylko przełożone
// na kształt mockupu.
function renderRecogDataTab(panel, p) {
  const pid = projectId(p);
  panel.innerHTML = `
    <div class="ml-studio-data">

      <section class="ml-studio-data-card" data-editor-only>
        <div class="ml-studio-data-head">${sprite('cloud')} ${trh('data.source_title')}
          <span class="ml-studio-data-hint">${trh('rdata.source_hint')}</span>
        </div>
        <p class="ml-studio-data-origin-text" style="margin:0 0 12px">${trh('rdata.source_text')}</p>

        <div class="ml-studio-source-tiles" id="ml-studio-source-tiles">
          <button type="button" class="ml-studio-source-tile" data-source="upload">
            <span class="st-ico">${sprite('cloud')}</span>
            <span class="st-name">${trh('rdata.tile_upload')}</span>
            <span class="st-desc">${trh('rdata.tile_upload_desc')}</span>
          </button>
          <button type="button" class="ml-studio-source-tile" data-source="folder">
            <span class="st-ico">${sprite('folder')}</span>
            <span class="st-name">${trh('rdata.tile_folder')}</span>
            <span class="st-desc">${trh('rdata.tile_folder_desc')}</span>
          </button>
          <button type="button" class="ml-studio-source-tile" data-source="camera">
            <span class="st-ico">${sprite('record')}</span>
            <span class="st-name">${trh('rdata.tile_camera')}</span>
            <span class="st-desc">${trh('rdata.tile_camera_desc')}</span>
          </button>
          <button type="button" class="ml-studio-source-tile" data-source="recordings">
            <span class="st-ico">${sprite('record')}</span>
            <span class="st-name">${trh('rdata.tile_recordings')}</span>
            <span class="st-desc">${trh('rdata.tile_recordings_desc')}</span>
          </button>
        </div>

        <div class="ml-studio-source-body" id="ml-studio-source-upload">
          <div class="ml-studio-dropzone" id="ml-studio-dropzone">
            <span class="dz-ico">${sprite('cloud')}</span>
            <span class="dz-title">${trh('rdata.drop_title')}</span>
            <span class="dz-sub">${trh('rdata.drop_sub')}</span>
            <span class="dz-formats">
              <span class="tf-chip">JPG</span><span class="tf-chip">PNG</span><span class="tf-chip">HEIC</span><span class="tf-chip">MP4</span><span class="tf-chip">MOV</span>
            </span>
            <tf-file-input id="ml-studio-recog-build-files" class="ml-studio-dropzone-input" accept=".jpg,.jpeg,.png,.heic,.mp4,.mov" multiple label="${trh('rdata.choose_files')}"></tf-file-input>
          </div>
        </div>

        <div class="ml-studio-source-body" id="ml-studio-source-folder" hidden>
          <tf-input id="ml-studio-recog-build-srcdir" label="${trh('rdata.folder_label')}" placeholder="${trh('example_value', { value: '/mnt/data/adr' })}"></tf-input>
          <p class="ml-studio-data-hint" style="margin:6px 0 0">${trh('rdata.folder_hint')}</p>
        </div>

        <div class="ml-studio-source-body" id="ml-studio-source-camera" hidden>
          <div class="ml-studio-callout">
            <span class="co-ico">${sprite('info')}</span>
            <p>${tr('rdata.camera_callout')}</p>
          </div>
        </div>

        <div class="ml-studio-source-body" id="ml-studio-source-recordings" hidden>
          <div class="ml-studio-callout">
            <span class="co-ico">${sprite('info')}</span>
            <p>${tr('rdata.recordings_callout')}</p>
          </div>
          <div style="margin-top:12px">
            <tf-button variant="primary" icon="plus" id="ml-studio-recog-recordings-open">${trh('rdata.recordings_open')}</tf-button>
          </div>
        </div>

        <div class="ml-studio-source-fields" id="ml-studio-source-fields">
          <tf-input id="ml-studio-recog-build-name" label="${trh('distill.dataset_name')}" placeholder="${trh('rdata.build_name_placeholder')}" style="flex:1;min-width:200px"></tf-input>
          <tf-input id="ml-studio-recog-build-fps" type="number" label="${trh('rdata.video_fps')}" value="5" min="1" max="60" style="min-width:140px"></tf-input>
          <tf-button variant="primary" icon="plus" id="ml-studio-recog-build">${trh('rdata.build')}</tf-button>
        </div>
        <div id="ml-studio-recog-build-progress" class="ml-studio-data-hint" style="margin-top:8px"></div>

        <details class="ml-studio-coco-register">
          <summary>${sprite('database')} ${trh('rdata.coco_summary')}</summary>
          <p class="ml-studio-data-origin-text" style="margin:10px 0">${tr('rdata.coco_text')}</p>
          <div class="ml-studio-source-fields">
            <tf-input id="ml-studio-recog-path" label="${trh('rdata.coco_path')}" placeholder="/home/.../dataset_aug" style="flex:1;min-width:260px"></tf-input>
            <tf-input id="ml-studio-recog-name" label="${trh('rdata.name_optional')}" placeholder="${trh('example_value', { value: 'ADR' })}" style="min-width:180px"></tf-input>
            <tf-button variant="secondary" icon="plus" id="ml-studio-recog-register">${trh('rdata.register')}</tf-button>
          </div>
        </details>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('image')} ${trh('rdata.gallery_title')}
          <span class="ml-studio-data-hint" id="ml-studio-gallery-meta">-</span>
        </div>
        <div class="ml-studio-gallery" id="ml-studio-gallery"></div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('grid-2x2')} ${trh('rdata.split_title')}
          <span class="ml-studio-data-hint">${trh('rdata.split_hint')}</span>
        </div>
        <p class="ml-studio-data-origin-text" style="margin:0 0 12px">${tr('rdata.split_text')}</p>
        <div class="ml-studio-split-bar" id="ml-studio-split-bar">
          <span class="seg-train" style="width:0%"></span>
          <span class="seg-val" style="width:0%"></span>
          <span class="seg-test" style="width:0%"></span>
        </div>
        <div class="ml-studio-split-stats" id="ml-studio-split-stats"></div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('database')} ${trh('rdata.registered_title')}</div>
        <div id="ml-studio-datasets"></div>
      </section>
    </div>
  `;

  keepOnlyLooking(panel, p);

  // ----- Wybór źródła (segmentowane kafelki) -----
  const sourceBodies = {
    upload: byId('ml-studio-source-upload'),
    folder: byId('ml-studio-source-folder'),
    camera: byId('ml-studio-source-camera'),
    recordings: byId('ml-studio-source-recordings'),
  };
  const buildFields = byId('ml-studio-source-fields');
  const buildProgress = byId('ml-studio-recog-build-progress');
  function selectSource(src) {
    byId('ml-studio-source-tiles')?.querySelectorAll('.ml-studio-source-tile').forEach((el) => {
      el.classList.toggle('selected', el.getAttribute('data-source') === src);
    });
    for (const [key, el] of Object.entries(sourceBodies)) { if (el) el.hidden = key !== src; }
    // Kamera oraz import z nagrań nie budują datasetu tą ścieżką (nagrania mają
    // własny modal) - chowamy pola budowy, by nie udawać akcji.
    const externalPath = src === 'camera' || src === 'recordings';
    if (buildFields) buildFields.hidden = externalPath;
    if (buildProgress) buildProgress.hidden = externalPath;
  }
  byId('ml-studio-source-tiles')?.querySelectorAll('.ml-studio-source-tile').forEach((el) => {
    el.addEventListener('click', () => selectSource(el.getAttribute('data-source')));
  });
  selectSource('upload');

  byId('ml-studio-recog-recordings-open')?.addEventListener('click', () => openRecogImportRecordingsModal(pid));

  let recogBuildFiles = [];
  byId('ml-studio-recog-build-files')?.addEventListener('change', (e) => {
    const files = e.detail?.files;
    recogBuildFiles = files && files.length ? Array.from(files) : [];
    const prog = byId('ml-studio-recog-build-progress');
    if (prog) prog.textContent = recogBuildFiles.length ? tr('rdata.files_selected', { count: recogBuildFiles.length }) : '';
  });

  byId('ml-studio-recog-build')?.addEventListener('click', async () => {
    const name = (byId('ml-studio-recog-build-name')?.value || '').trim();
    const fps = Math.max(1, parseInt(byId('ml-studio-recog-build-fps')?.value || '5', 10) || 5);
    // Read the current selection straight from the live <input> at click time. The
    // change-captured `recogBuildFiles` can be stale if the tab re-rendered (e.g. the
    // datasets list refreshed) after the user picked files, so the DOM is the source
    // of truth here; fall back to the captured list if the input is gone.
    const liveInput = byId('ml-studio-recog-build-files')?.querySelector('input[type="file"]');
    const files = liveInput && liveInput.files && liveInput.files.length
      ? Array.from(liveInput.files)
      : recogBuildFiles;
    // A server folder path makes the file picker optional: when given, Core reads
    // media straight from disk and no upload happens.
    const sourceDir = (byId('ml-studio-recog-build-srcdir')?.value || '').trim();
    if (!sourceDir && !files.length) { toast(tr('rdata.files_or_folder_required'), 'error'); return; }
    if (!name) { toast(tr('rdata.name_required'), 'error'); return; }
    const btn = byId('ml-studio-recog-build');
    const prog = byId('ml-studio-recog-build-progress');
    btn?.setAttribute('disabled', '');
    try {
      if (!sourceDir) {
        const total = files.length;
        for (let i = 0; i < total; i += 1) {
          if (prog) prog.textContent = tr('rdata.sending', { done: i + 1, total, name: files[i].name });
          await stageRecogMedia(pid, files[i]);
        }
      }
      if (prog) prog.textContent = tr('rdata.build_launching');
      const resp = await ApiBinary.one('mlStudioRecogBuildDatasetRequest', {
        projectId: pid, datasetName: name, fps, sourceDir: sourceDir || undefined,
      });
      const buildId = resp.buildId ?? '';
      if (resp.error || !buildId) {
        toast(tr('data.build_failed', { error: mlProblem(resp.error, tr('rdata.build_not_started')) }), 'error');
        if (prog) prog.textContent = '';
        return;
      }
      // Budowa biegnie ASYNCHRONICZNIE w tle - odpytuj postęp do zakończenia.
      await pollRecogBuild(pid, buildId, prog);
      recogBuildFiles = [];
      loadDataPreview(pid);
    } catch (err) {
      toast(tr('data.build_failed', { error: mlProblem(err) }), 'error');
      if (prog) prog.textContent = '';
    } finally {
      btn?.removeAttribute('disabled');
    }
  });

  byId('ml-studio-recog-register')?.addEventListener('click', async () => {
    const path = (byId('ml-studio-recog-path')?.value || '').trim();
    const name = (byId('ml-studio-recog-name')?.value || '').trim();
    if (!path) { toast(tr('rdata.coco_path_required'), 'error'); return; }
    const btn = byId('ml-studio-recog-register');
    btn?.setAttribute('disabled', '');
    try {
      const resp = await ApiBinary.one('mlStudioRecogDatasetRegisterRequest', { projectId: pid, name, path });
      const d = resp.dataset || {};
      const classes = d.columnCount ?? 0;
      const imgs = d.rowCount ?? 0;
      toast(tr('rdata.registered', { images: imgs, classes }), 'success');
      loadDatasets(pid);
      loadDataPreview(pid);
    } catch (err) {
      toast(tr('rdata.register_failed', { error: mlProblem(err) }), 'error');
    } finally {
      btn?.removeAttribute('disabled');
    }
  });
  loadDatasets(pid, canEditProject(p));
  loadDataPreview(pid, canEditProject(p));
}

// Liczba obrazów per split, identyczna z trenerem `prepare_dataset_with_valid`
// (train_recognition.rs): co VALID_HOLDOUT_STRIDE-ty obraz → val, przedostatni
// z okna → test, reszta → train; każdy split eval ma min. 1 obraz dla małych
// zbiorów. Liczymy z samej liczby obrazów (kolejność stride jest deterministyczna).
function recogSplitCounts(total) {
  const STRIDE = 7;
  if (total <= 0) return { total: 0, train: 0, val: 0, test: 0 };
  let val = 0;
  let test = 0;
  for (let i = 0; i < total; i += 1) {
    const m = i % STRIDE;
    if (m === STRIDE - 1) val += 1;
    else if (m === STRIDE - 2) test += 1;
  }
  if (val === 0 && total >= 1) val = 1;
  if (test === 0 && total - val >= 1) test = 1;
  const train = Math.max(0, total - val - test);
  return { total, train, val, test };
}

// Ładuje podgląd danych dla zakładki „Dane": galeria miniatur z pierwszego
// datasetu COCO (mlStudioRecogImagesListRequest + mlStudioRecogImageRequest)
// oraz podział train/val/test policzony z liczby obrazów. Galeria jest ograniczona
// do pierwszych 23 miniatur + kafelek „+N" (jak w mockupie).
async function loadDataPreview(pid, editor = true) {
  const gallery = byId('ml-studio-gallery');
  const galleryMeta = byId('ml-studio-gallery-meta');
  const splitStats = byId('ml-studio-split-stats');
  const splitBar = byId('ml-studio-split-bar');
  if (!gallery && !splitStats) return;

  const renderSplit = (total, datasetName) => {
    const s = recogSplitCounts(total);
    if (splitBar) {
      const pct = (n) => (s.total ? (n / s.total) * 100 : 0);
      const segs = splitBar.querySelectorAll('span');
      if (segs[0]) segs[0].style.width = `${pct(s.train)}%`;
      if (segs[1]) segs[1].style.width = `${pct(s.val)}%`;
      if (segs[2]) segs[2].style.width = `${pct(s.test)}%`;
    }
    if (splitStats) {
      const card = (lbl, val, foot, cls) => `
        <div class="ml-studio-split-stat${cls ? ' ' + cls : ''}">
          <div class="ss-lbl">${lbl}</div>
          <div class="ss-val">${formatNumber(val)}</div>
          <div class="ss-foot">${foot}</div>
        </div>`;
      splitStats.innerHTML = total > 0
        ? card(trh('rdata.split_uploaded'), s.total, datasetName ? escapeHtml(datasetName) : trh('rdata.split_all_images'))
          + card('Train', s.train, trh('rdata.split_train_foot'), 'train')
          + card('Val', s.val, trh('rdata.split_val_foot'), 'val')
          + card('Test', s.test, trh('rdata.split_test_foot'), 'test')
        : `<div class="ml-studio-data-hint">${trh('rdata.split_empty')}</div>`;
    }
  };

  try {
    const datasets = (await listDatasets(pid)).filter((d) => (d.kind ?? '') === 'coco_path');
    if (!datasets.length) {
      if (gallery) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'image');
        empty.setAttribute('title', tr('rdata.no_images'));
        empty.setAttribute('message', tr(editor ? 'rdata.no_images_message' : 'data.empty_view'));
        gallery.innerHTML = '';
        gallery.appendChild(empty);
      }
      if (galleryMeta) galleryMeta.textContent = tr('rdata.images_count', { n: 0, count: 0 });
      renderSplit(0, '');
      return;
    }
    const ds = datasets[0];
    const datasetId = ds.datasetId;
    const datasetName = ds.name || '';
    if (gallery) gallery.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

    const imgResp = await ApiBinary.one('mlStudioRecogImagesListRequest', { datasetId });
    const images = JSON.parse(imgResp.imagesJson ?? '[]');
    const total = images.length;
    if (galleryMeta) galleryMeta.textContent = `${tr('rdata.images_count', { n: formatNumber(total), count: total })}${datasetName ? ' · ' + escapeHtml(datasetName) : ''}`;
    renderSplit(total, datasetName);

    if (gallery) {
      const MAX_THUMBS = 23;
      const shown = images.slice(0, MAX_THUMBS);
      const overflow = total - shown.length;
      gallery.innerHTML = shown.map((im) => `
        <div class="ml-studio-thumb" data-image-id="${escapeAttr(String(im.image_id))}" title="${escapeAttr(im.file_name || '')}">
          ${sprite('image')}
          <span class="it-name">${escapeHtml(im.file_name || '')}</span>
        </div>`).join('')
        + (overflow > 0 ? `<div class="ml-studio-thumb more">+${overflow}</div>` : '');

      // Lazy-load miniatur (base64) - pojedyncze żądania per obraz, bez blokowania.
      for (const im of shown) {
        const cell = gallery.querySelector(`.ml-studio-thumb[data-image-id="${CSS.escape(String(im.image_id))}"]`);
        if (!cell) continue;
        ApiBinary.one('mlStudioRecogImageRequest', { datasetId, imageId: im.image_id }).then((r) => {
          const b64 = r.imageB64;
          if (!b64 || !cell.isConnected) return;
          cell.style.backgroundImage = `url(data:${r.mime || 'image/jpeg'};base64,${b64})`;
          cell.classList.add('has-img');
        }).catch(() => {});
      }
    }
  } catch (err) {
    if (gallery) gallery.innerHTML = `<div class="ml-studio-ft-done-msg error">${escapeHtml(mlProblem(err))}</div>`;
    renderSplit(0, '');
  }
}

// Modal: import klatek z nagrań TentaVision do ISTNIEJĄCEGO zbioru COCO.
// Wybierasz nagrania (tabela + filtry), fps, auto-etykietowanie i politykę kolizji;
// klatki są wycinane, wstępnie etykietowane modelami i dopisywane jako NIEzatwierdzone
// (approved:false), więc zatwierdzona praca człowieka pozostaje nietknięta.
function openRecogImportRecordingsModal(pid) {
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'xxl');
  modal.setAttribute('title', tr('rec.modal_title'));

  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.className = 'ml-studio-export-body';

  const footer = document.createElement('div');
  footer.setAttribute('slot', 'footer');
  footer.className = 'ml-studio-export-footer';

  modal.appendChild(body);
  modal.appendChild(footer);
  modal.addEventListener('close', () => modal.remove(), { once: true });
  const closeModal = () => {
    modal.removeAttribute('open');
    modal.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  };

  // Single source of truth for the multi-select. tf-table `selectable` cannot be
  // driven programmatically (the `.selected` class lives in shadow DOM with no
  // getter/setter and select-all only emits an event), so we own selection here as
  // a Set of recordingRef, driven by row-click and rendered as a checkbox column.
  const selected = new Set();
  const state = {
    recordings: [], datasets: [], fps: 5, collision: 'suffix',
    targetDatasetId: '', cameraFilter: '', dateFrom: '', dateTo: '',
    // Recordings source: '' = local node, otherwise a hex mesh node id.
    nodes: [], sourceNodeId: '',
  };

  const PHASE_LABELS = {
    fetching: tr('rec.phase_fetching'),
    extracting: tr('rec.phase_extracting'),
    labeling: tr('rec.phase_labeling'),
    publishing: tr('rec.phase_publishing'),
  };

  const refKey = (r) => r.recordingRef ?? '';
  const cameraLabel = (r) => r.cameraName || tr('rec.camera_unavailable');
  const recordedAt = (r) => (Number(r.createdAt) ? new Date(Number(r.createdAt)).toLocaleString(I18n.getLanguage()) : '-');
  const durationOf = (r) => r.durationMs ?? null;

  const formatDuration = (ms) => {
    const s = Math.round(Number(ms) / 1000);
    if (!Number.isFinite(s) || s <= 0) return '-';
    const m = Math.floor(s / 60);
    const sec = s % 60;
    return m > 0 ? `${m} min ${sec} s` : `${sec} s`;
  };

  // Clips estimate their frame count from durationMs; a null duration must NOT
  // fabricate a count.
  const estFrames = (r, fps) => {
    const dur = durationOf(r);
    if (dur == null) return null;
    return Math.max(1, Math.round((Number(dur) / 1000) * fps));
  };

  const visibleRecordings = () => state.recordings.filter((r) => {
    if (state.cameraFilter && String(r.cameraId ?? '') !== state.cameraFilter) return false;
    const created = Number(r.createdAt ?? 0);
    if (state.dateFrom) {
      const from = Date.parse(`${state.dateFrom}T00:00:00`);
      if (Number.isFinite(from) && created < from) return false;
    }
    if (state.dateTo) {
      const to = Date.parse(`${state.dateTo}T23:59:59.999`);
      if (Number.isFinite(to) && created > to) return false;
    }
    return true;
  });

  const preflight = () => {
    const chosen = state.recordings.filter((r) => selected.has(refKey(r)));
    let clips = 0;
    let clipFrames = 0;
    let unknownClips = 0;
    for (const r of chosen) {
      clips += 1;
      const f = estFrames(r, state.fps);
      if (f == null) unknownClips += 1;
      else clipFrames += f;
    }
    return { chosen: chosen.length, clips, clipFrames, unknownClips, totalFrames: clipFrames };
  };

  // Visual-only selection indicator rendered as a real tf-* primitive. The
  // multi-select is owned by `selected` and toggled by the table's row-click
  // handler below, so the checkbox is pointer-events:none to avoid a double
  // toggle (row-click bubbling AND a checkbox change) on the same click.
  const checkCell = (on) => `<tf-checkbox ${on ? 'checked' : ''} style="pointer-events:none"></tf-checkbox>`;

  const updatePreflight = () => {
    const pf = preflight();
    const selcount = body.querySelector('#ml-studio-rec-selcount');
    if (selcount) selcount.textContent = pf.chosen ? tr('rec.selected_count', { count: formatNumber(pf.chosen) }) : tr('rec.nothing_selected');
    const kv = body.querySelector('#ml-studio-rec-preflight');
    if (kv) {
      kv.entries = [
        { key: tr('rec.pf_selected'), value: formatNumber(pf.chosen) },
        {
          key: tr('rec.pf_clips'),
          value: pf.clips
            ? `${tr('rec.pf_clips_value', { clips: formatNumber(pf.clips), fps: state.fps, frames: formatNumber(pf.clipFrames) })}${pf.unknownClips ? ` ${tr('rec.pf_unknown_clips', { count: pf.unknownClips })}` : ''}`
            : '-',
        },
        { key: tr('rec.pf_total'), value: `~${formatNumber(pf.totalFrames)}${pf.unknownClips ? ` ${tr('rec.pf_plus_unknown')}` : ''}` },
      ];
    }
    const startBtn = footer.querySelector('#ml-studio-rec-start');
    if (startBtn) {
      const ok = pf.chosen > 0 && !!state.targetDatasetId && state.datasets.length > 0;
      if (ok) startBtn.removeAttribute('disabled');
      else startBtn.setAttribute('disabled', '');
    }
  };

  const renderTableRows = () => {
    const table = body.querySelector('#ml-studio-rec-table');
    if (!table) return;
    const vis = visibleRecordings();
    table.rows = vis.map((r) => {
      const ref = refKey(r);
      const dur = durationOf(r);
      const durText = dur == null ? tr('rec.unknown_length') : formatDuration(dur);
      const f = estFrames(r, state.fps);
      const framesText = f == null ? tr('rec.unknown_length') : `~${formatNumber(f)}`;
      const plate = r.plateText;
      const adr = r.adrText;
      const thumbUrl = r.thumbUrl ?? '';
      const preview = thumbUrl
        ? `<img src="${escapeAttr(thumbUrl)}" loading="lazy" alt="" style="width:72px;height:44px;object-fit:cover;border-radius:6px;display:block;background:var(--surface-2)">`
        : `<div style="width:72px;height:44px;border-radius:6px;background:var(--surface-2);display:flex;align-items:center;justify-content:center;color:var(--text-3,#888);font-size:10px">${trh('rec.no_preview')}</div>`;
      return {
        recordingRef: ref,
        sel: checkCell(selected.has(ref)),
        preview,
        camera: cameraLabel(r),
        created: recordedAt(r),
        duration: durText,
        frames: framesText,
        size: formatFileSize(r.fileSizeBytes),
        plate: plate ? String(plate) : '-',
        adr: adr ? String(adr) : '-',
      };
    });
    const cbAll = body.querySelector('#ml-studio-rec-selectall');
    if (cbAll) {
      const visRefs = vis.map(refKey);
      const selCount = visRefs.filter((ref) => selected.has(ref)).length;
      cbAll.indeterminate = selCount > 0 && selCount < visRefs.length;
      cbAll.checked = visRefs.length > 0 && selCount === visRefs.length;
    }
    updatePreflight();
  };

  const renderError = (message) => {
    body.innerHTML = `<div class="ml-studio-export-error">${sprite('alert')} <span>${escapeHtml(message || tr('rec.import_failed'))}</span></div>`;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  const renderProgress = () => {
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:10px;padding:6px 0">
        <div id="ml-studio-rec-phase" style="text-align:left">${trh('rec.phase_extracting')}</div>
        <tf-progress-bar id="ml-studio-rec-bar" value="0" tone="accent"></tf-progress-bar>
        <tf-key-value id="ml-studio-rec-counts"></tf-key-value>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  // Per-recording outcomes on completion (and on failure). A skipped clip (missing
  // or purged file) stays visible with its verbatim reason - never collapsed away.
  const renderOutcomes = (st) => {
    const failed = String(st.status || '') === 'failed';
    const outcomes = Array.isArray(st.outcomes) ? st.outcomes : [];
    const framesExtracted = Number(st.framesExtracted ?? 0);
    const framesLabeled = Number(st.framesLabeled ?? 0);
    const imagesAdded = Number(st.imagesAdded ?? 0);
    const detections = Number(st.detections ?? 0);
    const errMsg = mlProblem(st.error, '');
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:12px">
        <div style="display:flex;align-items:center;gap:8px">
          ${failed ? sprite('alert') : sprite('check')}
          <strong>${trh(failed ? 'rec.done_failed' : 'rec.done')}</strong>
          <tf-badge tone="${failed ? 'danger' : 'success'}" value="${escapeAttr(I18n.t(failed ? 'common.error' : 'common.ok'))}"></tf-badge>
        </div>
        ${failed && errMsg ? `<tf-alert tone="danger" title="${trh('server_error')}" message="${escapeAttr(errMsg)}"></tf-alert>` : ''}
        <tf-key-value id="ml-studio-rec-summary"></tf-key-value>
        <div id="ml-studio-rec-outcomes-host"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="primary" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());

    const sum = body.querySelector('#ml-studio-rec-summary');
    if (sum) {
      sum.entries = [
        { key: tr('rec.frames_extracted'), value: formatNumber(framesExtracted) },
        { key: tr('rec.frames_labeled'), value: formatNumber(framesLabeled) },
        { key: tr('rec.images_added_unapproved'), value: formatNumber(imagesAdded) },
        { key: tr('rec.detections'), value: formatNumber(detections) },
      ];
    }
    const host = body.querySelector('#ml-studio-rec-outcomes-host');
    if (host) {
      if (!outcomes.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'info');
        empty.setAttribute('title', tr('rec.no_breakdown'));
        empty.setAttribute('message', tr('rec.no_breakdown_message'));
        host.appendChild(empty);
      } else {
        const table = document.createElement('tf-table');
        table.setAttribute('variant', 'lined');
        table.innerHTML = `
          <tf-column key="stan" label="${trh('rec.col_state')}" renderer="chip"></tf-column>
          <tf-column key="recording" label="${trh('rec.col_recording')}"></tf-column>
          <tf-column key="frames" label="${trh('rec.col_frames')}" renderer="num"></tf-column>
          <tf-column key="detections" label="${trh('rec.detections')}" renderer="num"></tf-column>
          <tf-column key="skippedFrames" label="${trh('rec.col_skipped_frames')}" renderer="num"></tf-column>
          <tf-column key="reason" label="${trh('rec.col_skip_reason')}"></tf-column>
        `;
        table.rows = outcomes.map((o) => {
          const skipped = o.skipped ?? null;
          const recording = state.recordings.find((r) => refKey(r) === o.recordingRef);
          return {
            stan: skipped ? { status: 'warn', label: tr('rec.skipped') } : { status: 'ok', label: 'ok' },
            recording: recording ? `${cameraLabel(recording)} · ${recordedAt(recording)}` : '-',
            frames: formatNumber(o.frames ?? 0),
            detections: formatNumber(o.detections ?? 0),
            skippedFrames: formatNumber(o.skippedFrames ?? 0),
            reason: skipped ? String(skipped) : '-',
          };
        });
        host.appendChild(table);
      }
    }
    // Odśwież galerię/statystyki zakładki „Dane" - doszły nowe obrazy do zbioru.
    loadDataPreview(pid);
  };

  const pollImport = (jobId) => {
    const tick = async () => {
      if (!modal.isConnected) return;
      let st;
      try {
        st = await ApiBinary.one('mlStudioRecogImportRecordingsStatusRequest', { jobId });
      } catch (err) {
        if (!modal.isConnected) return;
        renderError(mlProblem(err, tr('rec.protocol_error')));
        return;
      }
      if (!modal.isConnected) return;
      const status = String(st.status || 'running');
      if (status === 'succeeded' || status === 'failed') {
        renderOutcomes(st);
        return;
      }
      const phase = String(st.phase ?? '');
      const recTotal = Number(st.recordingsTotal ?? 0);
      const recDone = Number(st.recordingsDone ?? 0);
      const phaseEl = body.querySelector('#ml-studio-rec-phase');
      if (phaseEl) phaseEl.textContent = PHASE_LABELS[phase] || tr('processing');
      const bar = body.querySelector('#ml-studio-rec-bar');
      if (bar) bar.setAttribute('value', String(recTotal ? Math.min(100, Math.round((recDone / recTotal) * 100)) : 0));
      const kv = body.querySelector('#ml-studio-rec-counts');
      if (kv) {
        kv.entries = [
          { key: tr('rec.recordings'), value: `${formatNumber(recDone)} / ${formatNumber(recTotal)}` },
          { key: tr('rec.frames_extracted'), value: formatNumber(st.framesExtracted ?? 0) },
          { key: tr('rec.frames_labeled'), value: formatNumber(st.framesLabeled ?? 0) },
          { key: tr('rec.images_added'), value: formatNumber(st.imagesAdded ?? 0) },
          { key: tr('rec.detections'), value: formatNumber(st.detections ?? 0) },
        ];
      }
      setTimeout(tick, PROJECT_TRANSFER_POLL_MS);
    };
    tick();
  };

  const startImport = async () => {
    const refs = Array.from(selected);
    if (!refs.length) { toast(tr('rec.select_one'), 'error'); return; }
    if (!state.targetDatasetId) { toast(tr('rec.select_target'), 'error'); return; }
    const autolabel = modal.querySelector('#ml-studio-rec-autolabel')?.checked === true;
    const startBtn = footer.querySelector('#ml-studio-rec-start');
    if (startBtn) startBtn.setAttribute('disabled', '');
    let jobId;
    try {
      const resp = await ApiBinary.one('mlStudioRecogImportRecordingsRequest', {
        projectId: pid,
        datasetId: state.targetDatasetId,
        recordingRefs: refs,
        fps: state.fps,
        autolabel,
        collision: state.collision,
        sourceNodeId: state.sourceNodeId,
      });
      jobId = resp.jobId;
    } catch (err) {
      if (startBtn) startBtn.removeAttribute('disabled');
      toast(mlProblem(err, tr('rec.start_failed')), 'error');
      return;
    }
    if (!jobId) {
      renderError(tr('rec.no_job_id'));
      return;
    }
    renderProgress();
    pollImport(jobId);
  };

  // Rebuild the camera filter options from the currently loaded recordings.
  // Called on first render and after a source-node reload (cameras differ per node).
  const applyCameraOptions = () => {
    const camSel = body.querySelector('#ml-studio-rec-camera');
    if (!camSel?.setOptions) return;
    const cams = new Map(state.recordings.filter((r) => r.cameraId).map((r) => [String(r.cameraId), cameraLabel(r)]));
    const opts = [
      { value: '', label: tr('rec.all_cameras') },
      ...distinctOptions([...cams].map(([value, label]) => ({ value, label }))),
    ];
    camSel.setOptions(opts, state.cameraFilter || '');
  };

  // Reload the recordings table from the chosen source node (empty = local).
  // Selection refs from one node do not apply to another, so the Set is cleared.
  const reloadRecordingsFromSource = async () => {
    const errHost = body.querySelector('#ml-studio-rec-source-error');
    if (errHost) errHost.innerHTML = '';
    selected.clear();
    state.recordings = [];
    // Fetch the full list from the chosen node; camera/date stay client-side filters
    // (visibleRecordings) so the camera dropdown keeps every camera of that node.
    const payload = { limit: 500 };
    if (state.sourceNodeId) payload.sourceNodeId = state.sourceNodeId;
    try {
      const recResp = await ApiBinary.one('mlStudioRecordingsListRequest', payload);
      if (!modal.isConnected) return;
      state.recordings = Array.isArray(recResp.items) ? recResp.items : [];
    } catch (err) {
      if (!modal.isConnected) return;
      // Node unreachable / not trusted / timeout - show the server error verbatim
      // and leave the table empty instead of crashing the modal.
      if (errHost) {
        errHost.innerHTML = `<tf-alert tone="danger" title="${trh('rec.node_load_failed')}" message="${escapeAttr(mlProblem(err, tr('protocol_error_short')))}"></tf-alert>`;
      }
    }
    applyCameraOptions();
    renderTableRows();
  };

  const renderForm = () => {
    const noDatasets = state.datasets.length === 0;
    const noRecordings = state.recordings.length === 0;
    body.innerHTML = `
      <p class="ml-studio-export-intro">${tr('rec.intro')}</p>
      ${noDatasets ? `<tf-alert tone="warning" title="${trh('rec.no_target_title')}" message="${trh('rec.no_target_message')}"></tf-alert>` : ''}
      <div style="display:flex;flex-direction:column;gap:14px;margin-top:12px">
        <tf-select id="ml-studio-rec-dataset" label="${trh('rec.target_dataset')}" placeholder="${trh('rec.target_dataset_placeholder')}"></tf-select>
        <tf-select id="ml-studio-rec-source" label="${trh('rec.source')}"></tf-select>
        <div id="ml-studio-rec-source-hint"></div>
        <div id="ml-studio-rec-source-error"></div>
        <div style="display:flex;gap:10px;flex-wrap:wrap;align-items:flex-end">
          <tf-select id="ml-studio-rec-camera" label="${trh('rec.camera')}" style="min-width:180px"></tf-select>
          <tf-input id="ml-studio-rec-from" type="date" label="${trh('rec.date_from')}" style="min-width:150px"></tf-input>
          <tf-input id="ml-studio-rec-to" type="date" label="${trh('rec.date_to')}" style="min-width:150px"></tf-input>
        </div>
        <div style="display:flex;align-items:center;gap:12px">
          <tf-checkbox id="ml-studio-rec-selectall" label="${trh('rec.select_all_visible')}"></tf-checkbox>
          <span id="ml-studio-rec-selcount" style="font-size:12px;color:var(--text-3,#888)"></span>
        </div>
        ${noRecordings && !state.sourceNodeId ? `<tf-alert tone="info" message="${trh('rec.no_recordings')}"></tf-alert>` : ''}
        <div id="ml-studio-rec-table-host" style="overflow-x:auto"></div>
        <div style="display:flex;gap:24px;flex-wrap:wrap">
          <div>
            <div style="font-size:12px;font-weight:600;margin-bottom:4px">${trh('rec.fps_label')}</div>
            <tf-segmented id="ml-studio-rec-fps" value="5">
              <option value="1">1</option>
              <option value="3">3</option>
              <option value="5">5</option>
              <option value="10">10</option>
            </tf-segmented>
          </div>
          <div>
            <div style="font-size:12px;font-weight:600;margin-bottom:4px">${trh('rec.autolabel')}</div>
            <div style="display:flex;align-items:center;gap:8px">
              <tf-toggle id="ml-studio-rec-autolabel" checked></tf-toggle>
              <span style="font-size:12px;color:var(--text-3,#888)">${trh('rec.autolabel_hint')}</span>
            </div>
          </div>
          <div>
            <div style="font-size:12px;font-weight:600;margin-bottom:4px">${trh('rec.collision')}</div>
            <tf-segmented id="ml-studio-rec-collision" value="suffix">
              <option value="suffix">${trh('rec.collision_suffix')}</option>
              <option value="skip">${trh('rec.collision_skip')}</option>
            </tf-segmented>
            <div style="font-size:11px;color:var(--text-3,#888);max-width:280px;margin-top:4px">${trh('rec.collision_hint')}</div>
          </div>
        </div>
        <tf-key-value id="ml-studio-rec-preflight"></tf-key-value>
        <tf-alert tone="info" message="${trh('rec.unapproved_note')}"></tf-alert>
      </div>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="download" id="ml-studio-rec-start" disabled>${trh('rec.import_frames')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    footer.querySelector('#ml-studio-rec-start')?.addEventListener('click', startImport);

    const dsSel = body.querySelector('#ml-studio-rec-dataset');
    if (dsSel?.setOptions) {
      const opts = state.datasets.map((d) => ({
        value: String(d.datasetId ?? ''),
        label: d.name || tr('unnamed'),
      }));
      dsSel.setOptions(opts, opts.length ? opts[0].value : null);
      state.targetDatasetId = opts.length ? opts[0].value : '';
      dsSel.addEventListener('change', (e) => { state.targetDatasetId = e.detail?.value || ''; updatePreflight(); });
    }

    const srcSel = body.querySelector('#ml-studio-rec-source');
    const srcHint = body.querySelector('#ml-studio-rec-source-hint');
    const renderSourceHint = () => {
      if (!srcHint) return;
      srcHint.innerHTML = state.sourceNodeId
        ? `<tf-alert tone="info" message="${trh('rec.source_hint')}"></tf-alert>`
        : '';
    };
    if (srcSel?.setOptions) {
      const opts = [
        { value: '', label: tr('rec.source_local') },
        ...nodeOptions(state.nodes.filter((n) => n.source === 'trusted')),
      ];
      srcSel.setOptions(opts, state.sourceNodeId || '');
      srcSel.addEventListener('change', async (e) => {
        state.sourceNodeId = e.detail?.value || '';
        // A camera id from the previous node may not exist on the new one; reset the
        // client-side camera filter so a stale value cannot hide the whole list.
        state.cameraFilter = '';
        renderSourceHint();
        await reloadRecordingsFromSource();
      });
    }
    renderSourceHint();

    const camSel = body.querySelector('#ml-studio-rec-camera');
    if (camSel?.setOptions) {
      applyCameraOptions();
      camSel.addEventListener('change', (e) => { state.cameraFilter = e.detail?.value || ''; renderTableRows(); });
    }

    body.querySelector('#ml-studio-rec-from')?.addEventListener('change', (e) => {
      state.dateFrom = (e.detail?.value ?? e.target?.value) || '';
      renderTableRows();
    });
    body.querySelector('#ml-studio-rec-to')?.addEventListener('change', (e) => {
      state.dateTo = (e.detail?.value ?? e.target?.value) || '';
      renderTableRows();
    });
    body.querySelector('#ml-studio-rec-fps')?.addEventListener('change', (e) => {
      state.fps = parseInt(e.detail?.value || '5', 10) || 5;
      renderTableRows();
    });
    body.querySelector('#ml-studio-rec-collision')?.addEventListener('change', (e) => {
      state.collision = e.detail?.value === 'skip' ? 'skip' : 'suffix';
    });
    body.querySelector('#ml-studio-rec-selectall')?.addEventListener('change', (e) => {
      const on = e.detail?.checked;
      const vis = visibleRecordings();
      if (on) vis.forEach((r) => selected.add(refKey(r)));
      else vis.forEach((r) => selected.delete(refKey(r)));
      renderTableRows();
    });

    const host = body.querySelector('#ml-studio-rec-table-host');
    if (host) {
      const table = document.createElement('tf-table');
      table.id = 'ml-studio-rec-table';
      table.setAttribute('variant', 'lined');
      table.innerHTML = `
        <tf-column key="sel" label="" renderer="html"></tf-column>
        <tf-column key="preview" label="${escapeAttr(I18n.t('common.preview'))}" renderer="html"></tf-column>
        <tf-column key="camera" label="${trh('rec.camera')}"></tf-column>
        <tf-column key="created" label="${trh('rec.col_datetime')}"></tf-column>
        <tf-column key="duration" label="${trh('rec.col_duration')}"></tf-column>
        <tf-column key="frames" label="${trh('rec.col_frames_est')}"></tf-column>
        <tf-column key="size" label="${trh('col_size')}" renderer="num"></tf-column>
        <tf-column key="plate" label="${trh('rec.col_plate')}"></tf-column>
        <tf-column key="adr" label="ADR"></tf-column>
      `;
      table.addEventListener('row-click', (e) => {
        const ref = e.detail?.row?.recordingRef;
        if (!ref) return;
        if (selected.has(ref)) selected.delete(ref);
        else selected.add(ref);
        renderTableRows();
      });
      host.appendChild(table);
    }
    renderTableRows();
  };

  const loadInitial = async () => {
    body.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    try {
      // Nodes are optional context for the source picker: a failed call or an empty
      // mesh must not break the modal - we just fall back to the local-only option.
      const [datasets, recResp, nodes] = await Promise.all([
        listDatasets(pid),
        ApiBinary.one('mlStudioRecordingsListRequest', { limit: 500 }),
        ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }).catch(() => []),
      ]);
      if (!modal.isConnected) return;
      state.datasets = datasets.filter((d) => (d.kind ?? '') === 'coco_path');
      state.recordings = Array.isArray(recResp.items) ? recResp.items : [];
      state.nodes = nodes;
    } catch (err) {
      if (!modal.isConnected) return;
      renderError(mlProblem(err, tr('rec.load_failed')));
      return;
    }
    renderForm();
  };

  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  loadInitial();
}

// Zakładka "Anotacje" - edytor bboxów COCO: galeria obrazów + płótno z rysowaniem,
// przesuwaniem, resize (uchwyty), zmianą klasy, usuwaniem; zapis do COCO.
// Zakładka "Anotacje" rozpoznawania - układ 3-kolumnowy (port z mockupu
// r02-anotacja.html, namespaced prefiksami ml-studio-annotate-):
//   LEWA   - postęp datasetu + lista obrazów ze statusem ramek,
//   CENTRUM- płótno z edytowalnymi ramkami (rysowanie/przesuwanie/skala),
//   PRAWA  - pre-label modelem (RF-DETR działa, OWLv2/Qwen3-VL „wkrótce"),
//            klasy ze schematu (kolor + skrót cyfrowy) oraz panel atrybutów
//            zaznaczonej ramki generowany z atrybutów klasy w schemacie.
// Klasy i atrybuty pochodzą ze schematu projektu (mlStudioSchemaGetRequest);
// gdy schemat jest pusty, klasy spadają do kategorii COCO datasetu.
function renderRecogAnnotateTab(panel, p) {
  const pid = projectId(p);
  const editor = canEditProject(p);
  // Stan edytora. `boxes[i]` niesie też `score`/`predicted` (ramki z pre-labelu)
  // oraz `attributes` (wartości atrybutów ze schematu) - round-trip przez COCO.
  const S = {
    datasetId: '', images: [], categories: [], curIdx: -1,
    origW: 0, origH: 0, boxes: [], sel: -1, dirty: false,
    drag: null, // {mode:'new'|'move'|'resize', handle, startX, startY, orig}
    schemaClasses: [], dicts: [], prelabelModel: 'rf-detr', threshold: 0.5,
  };

  // Modele pre-label: tylko RF-DETR jest podpięty pod wbudowany autolabel.
  // OWLv2 i Qwen3-VL pojawiają się w pickerze (zgodnie z mockupem), ale są
  // oznaczone „wkrótce" i wyłączone - żaden klik nie udaje działania.
  const PRELABEL_MODELS = [
    { id: 'rf-detr', name: 'RF-DETR', meta: tr('annotate.model_rfdetr'), ready: true },
    { id: 'owlv2', name: 'OWLv2', meta: tr('annotate.model_owlv2'), ready: false },
    { id: 'qwen3-vl', name: 'Qwen3-VL', meta: tr('annotate.model_qwen3vl'), ready: false },
  ];

  panel.innerHTML = `
    <div class="ml-studio-annotate">
      <div class="ml-studio-annotate-layout">

        <aside class="ml-studio-annotate-tasks">
          <div class="ml-studio-annotate-progress-row">
            <tf-progress-bar id="ml-studio-annotate-progress" value="0"></tf-progress-bar>
            <span class="ml-studio-annotate-pct" id="ml-studio-annotate-pct">0%</span>
          </div>
          <div class="ml-studio-annotate-progress-meta" id="ml-studio-annotate-progress-meta">${trh('annotate.progress_meta', { labeled: 0, total: 0, approved: 0 })}</div>
          <tf-select id="ml-studio-annotate-dataset" label="${trh('annotate.dataset_coco')}"></tf-select>
          <div class="ml-studio-annotate-task-list" id="ml-studio-annotate-task-list"></div>
        </aside>

        <section class="ml-studio-annotate-canvas">
          <div class="ml-studio-annotate-toolbar" id="ml-studio-annotate-toolbar"></div>
          <div class="ml-studio-annotate-stage" id="ml-studio-annotate-stage"></div>
        </section>

        <aside class="ml-studio-annotate-side" id="ml-studio-annotate-side">
          <tf-button class="ml-studio-prelabel-btn" id="ml-studio-annotate-prelabel" variant="primary" icon="zap" data-editor-only>${trh('annotate.prelabel')}</tf-button>
          <span class="ml-studio-data-hint" id="ml-studio-annotate-prelabel-prog"></span>

          <div class="ml-studio-annotate-card" data-editor-only>
            <div class="ml-studio-annotate-card-title">${trh('annotate.prelabel_model')}</div>
            <div class="ml-studio-annotate-models" id="ml-studio-annotate-models"></div>
            <tf-input id="ml-studio-annotate-threshold" type="number" label="${trh('annotate.threshold')}" value="0.5" min="0.5" max="1" step="0.05"></tf-input>
            <p class="ml-studio-annotate-card-note">${trh('annotate.prelabel_note')}</p>
          </div>

          <div class="ml-studio-annotate-card">
            <div class="ml-studio-annotate-card-title">${sprite('grid-2x2')} ${trh('annotate.classes_title')}</div>
            <div class="ml-studio-annotate-classes" id="ml-studio-annotate-classes"></div>
          </div>

          <div class="ml-studio-annotate-card" id="ml-studio-annotate-attrs">
            <div class="ml-studio-annotate-card-title">${trh('annotate.attrs_title')}</div>
            <div id="ml-studio-annotate-attrs-body"></div>
          </div>
        </aside>

      </div>
    </div>
  `;

  keepOnlyLooking(panel, p);
  renderModelPicker();
  byId('ml-studio-annotate-threshold')?.addEventListener('change', (e) => {
    const v = Number(e.detail?.value ?? 0.5);
    S.threshold = v >= 0.5 && v <= 1 ? v : 0.5;
  });

  // Lista datasetów coco_path do selecta + ładowanie schematu/słowników raz.
  (async () => {
    await Promise.all([loadSchema(), loadDicts()]);
    const sel = byId('ml-studio-annotate-dataset');
    try {
      const list = (await listDatasets(pid)).filter((d) => (d.kind || '') === 'coco_path');
      const opts = list.map((d) => ({ value: d.datasetId, label: tr('annotate.dataset_option', { name: d.name, count: d.rowCount ?? 0 }) }));
      if (sel?.setOptions) sel.setOptions(opts, opts.length ? opts[0].value : null);
      if (opts.length) { S.datasetId = opts[0].value; await loadImages(); }
      sel?.addEventListener('change', async (e) => { S.datasetId = e.detail?.value || sel.value; await loadImages(); });
    } catch (err) { byId('ml-studio-annotate-task-list').innerHTML = `<div class="ml-studio-ft-done-msg error">${escapeHtml(mlProblem(err))}</div>`; }
  })();

  async function loadSchema() {
    try {
      const resp = await ApiBinary.one('mlStudioSchemaGetRequest', { projectId: pid });
      const schema = JSON.parse(resp.schemaJson ?? '{}');
      S.schemaClasses = Array.isArray(schema.classes) ? schema.classes : [];
    } catch { S.schemaClasses = []; }
  }

  async function loadDicts() {
    try {
      const resp = await ApiBinary.one('mlStudioLookupDictsListRequest', { projectId: pid });
      S.dicts = JSON.parse(resp.dictsJson ?? '[]');
    } catch { S.dicts = []; }
  }

  // Klasy do panelu prawego + mapy nazwa↔kolor: ze schematu, a gdy pusty -
  // z kategorii COCO datasetu (zgodnie z zasiewem zakładki Schemat).
  function effectiveClasses() {
    if (S.schemaClasses.length) {
      return S.schemaClasses.map((c, i) => ({
        name: c.name, color: c.color || RECOG_SCHEMA_PALETTE[i % RECOG_SCHEMA_PALETTE.length],
        attributes: Array.isArray(c.attributes) ? c.attributes : [],
      }));
    }
    const cats = S.categories.length > 1 ? S.categories.filter((c) => c.id !== 0) : S.categories;
    return cats.map((c, i) => ({ name: c.name, color: RECOG_SCHEMA_PALETTE[i % RECOG_SCHEMA_PALETTE.length], attributes: [] }));
  }

  function schemaClassFor(box) {
    const name = catName(box.category_id);
    return effectiveClasses().find((c) => c.name === name) || null;
  }

  function classColor(name) {
    const c = effectiveClasses().find((x) => x.name === name);
    return c ? c.color : null;
  }

  // ----- Picker modeli pre-label -----
  function renderModelPicker() {
    const host = byId('ml-studio-annotate-models');
    if (!host) return;
    host.innerHTML = PRELABEL_MODELS.map((m) => `
      <div class="ml-studio-model-pick${m.id === S.prelabelModel ? ' selected' : ''}${m.ready ? '' : ' disabled'}" data-model="${escapeAttr(m.id)}">
        <div>
          <div class="m-name">${escapeHtml(m.name)}</div>
          <div class="m-meta">${escapeHtml(m.meta)}</div>
        </div>
        ${m.ready
          ? (m.id === S.prelabelModel ? `<span class="m-check">${sprite('check')}</span>` : '')
          : `<tf-chip status="warning" label="${trh('soon')}"></tf-chip>`}
      </div>`).join('');
    host.querySelectorAll('.ml-studio-model-pick').forEach((el) => {
      const id = el.getAttribute('data-model');
      const model = PRELABEL_MODELS.find((m) => m.id === id);
      if (!model?.ready) return;
      el.addEventListener('click', () => { S.prelabelModel = id; renderModelPicker(); });
    });
  }

  // ----- Pre-label (RF-DETR) -----
  byId('ml-studio-annotate-prelabel')?.addEventListener('click', async () => {
    if (S.prelabelModel !== 'rf-detr') { toast(tr('annotate.model_not_wired'), 'error'); return; }
    if (!S.datasetId) { toast(tr('annotate.select_dataset'), 'error'); return; }
    const btn = byId('ml-studio-annotate-prelabel');
    const prog = byId('ml-studio-annotate-prelabel-prog');
    btn.setAttribute('disabled', '');
    try {
      const resp = await ApiBinary.one('mlStudioRecogAutolabelRequest', { datasetId: S.datasetId, threshold: S.threshold, mode: 'only_empty' });
      if (resp.status === 'failed' || resp.error) throw new Error(resp.error || tr('annotate.start_failed'));
      const jobId = resp.jobId;
      if (prog) prog.textContent = tr('annotate.prelabeling');
      await pollRecogAutolabel(jobId, prog, async () => {
        await loadImages();
        if (S.curIdx >= 0) await selectImage(S.curIdx);
      });
    } catch (err) {
      if (prog) prog.textContent = '';
      toast(tr('annotate.prelabel_failed', { error: mlProblem(err) }), 'error');
    } finally {
      btn.removeAttribute('disabled');
    }
  });

  async function loadImages() {
    const host = byId('ml-studio-annotate-task-list');
    host.innerHTML = '<tf-spinner></tf-spinner>';
    try {
      const resp = await ApiBinary.one('mlStudioRecogImagesListRequest', { datasetId: S.datasetId });
      S.images = JSON.parse(resp.imagesJson ?? '[]');
      S.categories = JSON.parse(resp.categoriesJson ?? '[]');
      renderProgress();
      renderTaskList();
      renderClassPanel();
      if (S.images.length) selectImage(0);
      else { byId('ml-studio-annotate-stage').innerHTML = `<div class="ml-studio-ft-chart-empty">${trh('annotate.no_images')}</div>`; }
    } catch (err) { host.innerHTML = `<div class="ml-studio-ft-done-msg error">${escapeHtml(mlProblem(err))}</div>`; }
  }

  function renderProgress() {
    const total = S.images.length;
    const labeled = S.images.filter((im) => (im.ann_count || 0) > 0).length;
    const approved = S.images.filter((im) => im.approved === true).length;
    const pct = total ? Math.round((labeled / total) * 100) : 0;
    byId('ml-studio-annotate-progress')?.setAttribute('value', String(pct));
    byId('ml-studio-annotate-pct').textContent = `${pct}%`;
    byId('ml-studio-annotate-progress-meta').textContent = tr('annotate.progress_meta', { labeled, total, approved });
  }

  function imageStatus(im, i) {
    if (i === S.curIdx && editor) {
      const n = S.boxes.length ? S.boxes.length : (im.ann_count || 0);
      return `${tr('annotate.editing_now')}${n ? ` · ${boxCount(n)}` : ''}`;
    }
    const n = im.ann_count || 0;
    if (im.approved) return `${tr('annotate.approved')}${n ? ` · ${boxCount(n)}` : ''}`;
    return n > 0 ? boxCount(n) : tr('annotate.unlabeled');
  }

  function boxCount(n) {
    return tr('annotate.box_count', { n });
  }

  function renderTaskList() {
    const host = byId('ml-studio-annotate-task-list');
    host.innerHTML = S.images.map((im, i) => {
      const labeled = (im.ann_count || 0) > 0;
      const approved = im.approved === true;
      const active = i === S.curIdx;
      const metaClass = approved && !active ? ' approved' : (labeled && !active ? ' ok' : '');
      return `
        <div class="ml-studio-task-item${active ? ' active' : ''}${approved ? ' approved' : ''}" data-idx="${i}">
          <div class="t-thumb">${sprite('image')}</div>
          <div class="t-body">
            <div class="t-name">${escapeHtml(im.file_name)}</div>
            <div class="t-meta${metaClass}">${active ? '' : (approved || labeled ? sprite('check') : '')}${escapeHtml(imageStatus(im, i))}</div>
          </div>
        </div>`;
    }).join('');
    host.querySelectorAll('.ml-studio-task-item').forEach((el) => {
      el.addEventListener('click', () => maybeLeave(() => selectImage(Number(el.getAttribute('data-idx')))));
    });
  }

  // ----- Panel klas (prawa kolumna) ze skrótami 1-9 -----
  function renderClassPanel() {
    const host = byId('ml-studio-annotate-classes');
    if (!host) return;
    const classes = effectiveClasses();
    host.innerHTML = classes.map((c, i) => `
      <div class="ml-studio-class-row" data-class="${escapeAttr(c.name)}">
        <span class="c-swatch" style="background:${escapeAttr(c.color)}"></span>
        <span class="c-name">${escapeHtml(c.name)}</span>
        ${i < 9 && editor ? `<span class="c-key">${i + 1}</span>` : ''}
      </div>`).join('')
      + (editor ? `<a class="ml-studio-class-add" href="#/ml-studio/${escapeAttr(pid)}?tab=schemat">${sprite('plus')} ${trh('annotate.add_class')}</a>` : '');
    if (!editor) return;
    host.querySelectorAll('.ml-studio-class-row').forEach((el) => {
      el.addEventListener('click', () => assignClass(el.getAttribute('data-class')));
    });
  }

  // Przypisuje klasę o danej nazwie zaznaczonej ramce (po cat_id z kategorii COCO).
  function assignClass(name) {
    if (S.sel < 0) { toast(tr('annotate.select_box_first'), 'error'); return; }
    const cat = S.categories.find((c) => c.name === name);
    if (!cat) { toast(tr('annotate.class_not_in_dataset'), 'error'); return; }
    S.boxes[S.sel].category_id = cat.id; S.dirty = true;
    drawBoxes(); renderAttrPanel();
  }

  async function maybeLeave(fn) {
    if (S.dirty && !(await confirmDialog({
      title: tr('annotate.discard_title'),
      lead: tr('annotate.discard_confirm'),
      confirmLabel: tr('annotate.discard'),
    }))) return;
    fn();
  }

  async function selectImage(idx) {
    if (idx < 0 || idx >= S.images.length) return;
    S.curIdx = idx; S.sel = -1; S.dirty = false;
    renderTaskList();
    const stage = byId('ml-studio-annotate-stage');
    stage.innerHTML = '<tf-spinner></tf-spinner>';
    try {
      const im = S.images[idx];
      const resp = await ApiBinary.one('mlStudioRecogImageRequest', { datasetId: S.datasetId, imageId: im.image_id });
      if (resp.error) throw new Error(resp.error);
      S.origW = resp.origWidth ?? im.width;
      S.origH = resp.origHeight ?? im.height;
      const anns = JSON.parse(resp.annotationsJson ?? '[]');
      S.boxes = anns.map((a) => ({
        category_id: a.category_id, x: a.bbox[0], y: a.bbox[1], w: a.bbox[2], h: a.bbox[3],
        score: typeof a.score === 'number' ? a.score : null,
        predicted: a.predicted === true,
        attributes: a.attributes && typeof a.attributes === 'object' ? a.attributes : {},
      }));
      renderStage(`data:${resp.mime || 'image/jpeg'};base64,${resp.imageB64}`);
      renderToolbar();
      renderAttrPanel();
    } catch (err) { stage.innerHTML = `<div class="ml-studio-ft-done-msg error">${escapeHtml(mlProblem(err))}</div>`; }
  }

  function catName(id) { const c = S.categories.find((c) => c.id === id); return c ? c.name : String(id); }
  function catColor(id) {
    const col = classColor(catName(id));
    return col || `hsl(${(id * 67) % 360} 85% 55%)`;
  }
  function defaultCat() { return S.categories.length ? S.categories[S.categories.length > 1 && S.categories[0].id === 0 ? 1 : 0].id : 0; }

  function renderToolbar() {
    const tb = byId('ml-studio-annotate-toolbar');
    const im = S.images[S.curIdx];
    tb.innerHTML = `
      <tf-button id="ml-studio-annotate-prev" variant="ghost" icon="chevron-left"></tf-button>
      <span class="ml-studio-annotate-pos">${S.curIdx + 1}/${S.images.length}</span>
      <tf-button id="ml-studio-annotate-next" variant="ghost" icon="chevron-right"></tf-button>
      <span class="ml-studio-annotate-filemeta">${escapeHtml(im?.file_name || '')} · ${S.origW}×${S.origH}</span>
      <div class="ml-studio-annotate-save-group" data-editor-only>
        <tf-button id="ml-studio-annotate-save" variant="secondary" icon="download">${trh('annotate.save')}</tf-button>
        <tf-button id="ml-studio-annotate-save-approve" variant="primary" icon="check">${trh('annotate.save_and_approve')}</tf-button>
      </div>`;
    byId('ml-studio-annotate-prev').addEventListener('click', () => maybeLeave(() => selectImage(S.curIdx - 1)));
    byId('ml-studio-annotate-next').addEventListener('click', () => maybeLeave(() => selectImage(S.curIdx + 1)));
    keepOnlyLooking(tb, p);
    byId('ml-studio-annotate-save')?.addEventListener('click', () => saveAnns(false));
    byId('ml-studio-annotate-save-approve')?.addEventListener('click', () => saveAnns(true));
  }

  function renderStage(src) {
    const stage = byId('ml-studio-annotate-stage');
    // The SVG overlay must cover the image's RENDERED rectangle exactly, not the
    // whole stage - otherwise letterboxing (which changes on window resize) shifts
    // and scales the boxes off the picture. A shrink-to-image wrapper makes the SVG
    // share the image's box, so boxes stay pinned to the picture at any size.
    stage.innerHTML = `
      <div class="ml-studio-annotate-imgwrap">
        <img id="annot-img" src="${src}" class="ml-studio-annotate-img"/>
        <svg id="annot-svg" viewBox="0 0 ${S.origW} ${S.origH}" preserveAspectRatio="none" class="ml-studio-annotate-svg"></svg>
      </div>`;
    const svg = byId('annot-svg');
    // Property assignment (NOT addEventListener) so re-rendering the stage can never
    // stack duplicate handlers - stacked pointerdown listeners would create one box
    // per past render on a single click. Pointer capture routes move/up back to the
    // svg even when the pointer leaves it, so no leaky global window listener is needed.
    svg.onpointerdown = (ev) => { try { svg.setPointerCapture(ev.pointerId); } catch (_) {} onDown(ev); };
    svg.onpointermove = onMove;
    svg.onpointerup = onUp;
    svg.onpointercancel = onUp;
    drawBoxes();
  }

  // Konwersja: klient px → współrzędne oryginału (viewBox).
  function toOrig(ev) {
    const svg = byId('annot-svg'); const r = svg.getBoundingClientRect();
    return { x: ((ev.clientX - r.left) / r.width) * S.origW, y: ((ev.clientY - r.top) / r.height) * S.origH };
  }

  function drawBoxes() {
    const svg = byId('annot-svg'); if (!svg) return;
    const hs = Math.max(6, S.origW / 120); // rozmiar uchwytu w jednostkach oryginału
    let html = '';
    S.boxes.forEach((b, i) => {
      const col = catColor(b.category_id); const seld = i === S.sel;
      // Stroke widths are in SCREEN pixels (vector-effect: non-scaling-stroke) so a thin
      // 2px outline stays 2px on any image resolution. Predicted (autolabeled) boxes are
      // dashed with a confidence label until accepted; confirmed boxes are solid. A viewer
      // gets no corner handles, so the box they clicked is drawn thicker instead.
      const dash = b.predicted ? ' stroke-dasharray="6 4"' : '';
      html += `<rect data-box="${i}" x="${b.x}" y="${b.y}" width="${Math.max(0, b.w)}" height="${Math.max(0, b.h)}"
        fill="transparent" stroke="${col}" stroke-width="${seld && !editor ? 4 : 2}"${dash} vector-effect="non-scaling-stroke" style="pointer-events:all;cursor:${editor ? 'move' : 'pointer'}"/>`;
      const label = b.predicted && typeof b.score === 'number'
        ? `${catName(b.category_id)} ${b.score.toFixed(2)}`
        : catName(b.category_id);
      html += `<text x="${b.x}" y="${Math.max(hs, b.y - 4)}" fill="${col}" font-size="${Math.max(11, S.origW / 55)}" font-weight="700" style="pointer-events:none">${escapeHtml(label)}</text>`;
      if (seld && editor) {
        const corners = [[b.x, b.y, 'nw'], [b.x + b.w, b.y, 'ne'], [b.x, b.y + b.h, 'sw'], [b.x + b.w, b.y + b.h, 'se']];
        for (const [cx, cy, h] of corners) {
          html += `<rect class="annot-handle" data-box="${i}" data-handle="${h}" x="${cx - hs / 2}" y="${cy - hs / 2}" width="${hs}" height="${hs}" fill="#fff" stroke="${col}" stroke-width="2" vector-effect="non-scaling-stroke" style="cursor:nwse-resize"/>`;
        }
      }
    });
    svg.innerHTML = html;
  }

  function onDown(ev) {
    ev.preventDefault();
    const t = ev.target;
    if (!editor) {
      // A viewer clicks a box to read its class and attributes.
      S.sel = t.hasAttribute?.('data-box') ? Number(t.getAttribute('data-box')) : -1;
      drawBoxes(); renderAttrPanel();
      return;
    }
    const p0 = toOrig(ev);
    if (t.classList && t.classList.contains('annot-handle')) {
      S.sel = Number(t.getAttribute('data-box'));
      S.drag = { mode: 'resize', handle: t.getAttribute('data-handle'), orig: { ...S.boxes[S.sel] } };
    } else if (t.hasAttribute && t.hasAttribute('data-box')) {
      S.sel = Number(t.getAttribute('data-box'));
      // Klik w predykcję akceptuje ją (solid) - pierwszy klik zaznacza, akceptacja
      // dzieje się przy zwolnieniu bez przeciągnięcia (onUp).
      S.drag = { mode: 'move', startX: p0.x, startY: p0.y, orig: { ...S.boxes[S.sel] }, wasPredicted: S.boxes[S.sel].predicted };
      renderAttrPanel();
    } else {
      // Nowa ramka.
      const b = { category_id: Number(byId('annot-cat')?.value ?? defaultCat()), x: p0.x, y: p0.y, w: 0, h: 0, score: null, predicted: false, attributes: {} };
      S.boxes.push(b); S.sel = S.boxes.length - 1;
      S.drag = { mode: 'new', startX: p0.x, startY: p0.y };
    }
    drawBoxes();
  }

  function onMove(ev) {
    if (!S.drag) return;
    const p1 = toOrig(ev); const b = S.boxes[S.sel]; if (!b) return;
    if (S.drag.mode === 'new') {
      b.x = Math.min(S.drag.startX, p1.x); b.y = Math.min(S.drag.startY, p1.y);
      b.w = Math.abs(p1.x - S.drag.startX); b.h = Math.abs(p1.y - S.drag.startY);
    } else if (S.drag.mode === 'move') {
      const dx = p1.x - S.drag.startX, dy = p1.y - S.drag.startY;
      b.x = clamp(S.drag.orig.x + dx, 0, S.origW - b.w); b.y = clamp(S.drag.orig.y + dy, 0, S.origH - b.h);
    } else if (S.drag.mode === 'resize') {
      const o = S.drag.orig; const h = S.drag.handle;
      let x1 = o.x, y1 = o.y, x2 = o.x + o.w, y2 = o.y + o.h;
      if (h.includes('w')) x1 = p1.x; if (h.includes('e')) x2 = p1.x;
      if (h.includes('n')) y1 = p1.y; if (h.includes('s')) y2 = p1.y;
      b.x = Math.min(x1, x2); b.y = Math.min(y1, y2); b.w = Math.abs(x2 - x1); b.h = Math.abs(y2 - y1);
    }
    S.dirty = true; drawBoxes();
  }

  function onUp(ev) {
    if (!S.drag) return;
    const b = S.boxes[S.sel];
    if (S.drag.mode === 'new' && b && (b.w < 3 || b.h < 3)) { S.boxes.splice(S.sel, 1); S.sel = -1; } // za mała = anuluj
    else if (S.drag.mode === 'move' && b && S.drag.wasPredicted) {
      // Klik bez przeciągnięcia w ramkę-predykcję = akceptacja (staje się solid).
      const moved = ev && (Math.abs((toOrig(ev).x) - S.drag.startX) > 2 || Math.abs((toOrig(ev).y) - S.drag.startY) > 2);
      if (!moved) { b.predicted = false; b.score = null; S.dirty = true; toast(tr('annotate.box_accepted'), 'success'); }
    }
    S.drag = null; drawBoxes(); renderAttrPanel();
  }

  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }

  // ----- Panel atrybutów zaznaczonej ramki (z atrybutów klasy ze schematu) -----
  function renderAttrPanel() {
    const host = byId('ml-studio-annotate-attrs-body');
    if (!host) return;
    if (S.sel < 0 || !S.boxes[S.sel]) {
      host.innerHTML = `<p class="ml-studio-annotate-card-note">${trh(editor ? 'annotate.select_box_hint' : 'annotate.select_box_view')}</p>`;
      return;
    }
    const box = S.boxes[S.sel];
    const cls = schemaClassFor(box);
    const swatch = catColor(box.category_id);
    const catOpts = S.categories.map((c) => `<option value="${c.id}"${c.id === box.category_id ? ' selected' : ''}>${escapeHtml(c.name)}</option>`).join('');
    const attrs = cls?.attributes || [];
    const fieldsHtml = attrs.map((a, ai) => recogAttrFieldHtml(a, ai, box)).join('')
      || `<p class="ml-studio-annotate-card-note">${trh('annotate.class_no_attrs')}</p>`;
    host.innerHTML = `
      <div class="ml-studio-annotate-attr-head">
        <span class="c-swatch" style="background:${escapeAttr(swatch)}"></span>
        <span>${trh('annotate.box_prefix')} <strong>${escapeHtml(catName(box.category_id))}</strong>${box.predicted ? ` <tf-chip status="warning" label="${trh('annotate.prediction')}"></tf-chip>` : ''}</span>
        <tf-button id="ml-studio-annotate-del" variant="ghost" icon="trash" class="ml-studio-annotate-attr-del" data-editor-only></tf-button>
      </div>
      <tf-select id="ml-studio-annot-cat" label="${trh('annotate.box_class')}" data-editor-only>${catOpts}</tf-select>
      <div class="ml-studio-annotate-attr-fields">${fieldsHtml}</div>
      <tf-button id="ml-studio-annotate-confirm" variant="primary" icon="check" class="ml-studio-annotate-confirm" data-editor-only>${trh('annotate.confirm_box')}</tf-button>`;
    keepOnlyLooking(host, p);
    byId('ml-studio-annot-cat')?.addEventListener('change', (e) => {
      const v = Number(e.detail?.value ?? box.category_id);
      box.category_id = v; box.attributes = {}; S.dirty = true; drawBoxes(); renderAttrPanel();
    });
    byId('ml-studio-annotate-del')?.addEventListener('click', () => {
      S.boxes.splice(S.sel, 1); S.sel = -1; S.dirty = true; drawBoxes(); renderAttrPanel();
    });
    byId('ml-studio-annotate-confirm')?.addEventListener('click', () => {
      box.predicted = false; box.score = null; S.dirty = true; drawBoxes(); renderAttrPanel();
      toast(tr('annotate.box_confirmed'), 'success');
    });
    bindAttrFields(attrs, box);
  }

  // Pole atrybutu wg typu (list/text/number/classifier/ocr). Atrybut OCR ma
  // dodatkowo żywy lookup ze słownika (gdy attr.ocr.lookup_dict_id wskazuje słownik).
  function recogAttrFieldHtml(a, ai, box) {
    const v = box.attributes?.[a.name] ?? '';
    const typeBadge = `<span class="ml-studio-annotate-attr-type ${escapeAttr(a.type)}">${escapeHtml(recogAttrTypeLabel(a.type))}</span>`;
    const locked = editor ? '' : ' disabled';
    let field = '';
    if (a.type === 'list') {
      const opts = (a.list?.values || []).map((o) => `<option value="${escapeAttr(o)}"${o === v ? ' selected' : ''}>${escapeHtml(o)}</option>`).join('');
      field = `<tf-select data-attr="${escapeAttr(a.name)}"${locked}><option value="">-</option>${opts}</tf-select>`;
    } else if (a.type === 'classifier') {
      const opts = (a.classifier?.values || []).map((o) => `<option value="${escapeAttr(o)}"${o === v ? ' selected' : ''}>${escapeHtml(o)}</option>`).join('');
      field = `<tf-select data-attr="${escapeAttr(a.name)}"${locked}><option value="">-</option>${opts}</tf-select>`;
    } else if (a.type === 'number') {
      const n = a.number || {};
      const minA = n.min != null && n.min !== '' ? ` min="${escapeAttr(n.min)}"` : '';
      const maxA = n.max != null && n.max !== '' ? ` max="${escapeAttr(n.max)}"` : '';
      const unit = n.unit ? ` <span class="ml-studio-annotate-attr-unit">${escapeHtml(n.unit)}</span>` : '';
      field = `<tf-input type="number" data-attr="${escapeAttr(a.name)}" value="${escapeAttr(v)}"${minA}${maxA}${locked}></tf-input>${unit}`;
    } else { // text + ocr
      field = `<tf-input data-attr="${escapeAttr(a.name)}" value="${escapeAttr(v)}"${locked}></tf-input>`;
    }
    const lookup = a.type === 'ocr' ? `<div class="ml-studio-annotate-attr-lookup" data-lookup="${escapeAttr(a.name)}"></div>` : '';
    return `
      <div class="ml-studio-annotate-attr-field">
        <div class="ml-studio-annotate-attr-label">${escapeHtml(a.name)} ${typeBadge}</div>
        ${field}
        ${lookup}
      </div>`;
  }

  function bindAttrFields(attrs, box) {
    byId('ml-studio-annotate-attrs-body')?.querySelectorAll('[data-attr]').forEach((el) => {
      const name = el.getAttribute('data-attr');
      const attr = attrs.find((a) => a.name === name);
      // Capture on both input and change so live typing is persisted even if the
      // user never blurs the field (tf-input emits detail.value; native bubbling
      // events without detail fall back to the element's value getter).
      const capture = (e) => {
        box.attributes = box.attributes || {};
        box.attributes[name] = e.detail?.value ?? el.value ?? '';
        S.dirty = true;
        if (attr?.type === 'ocr') renderOcrLookup(attr, box.attributes[name]);
      };
      el.addEventListener('change', capture);
      el.addEventListener('input', capture);
    });
    // Wyrenderuj istniejący wynik lookup dla wartości wczytanych z zapisu.
    attrs.filter((a) => a.type === 'ocr').forEach((a) => renderOcrLookup(a, box.attributes?.[a.name] ?? ''));
  }

  // Żywy lookup OCR: gdy wpisana wartość pasuje do klucza wiersza słownika,
  // pokaż zmapowane pola (np. 33 → UN1203 · Benzyna).
  function renderOcrLookup(attr, value) {
    const host = byId('ml-studio-annotate-attrs-body')?.querySelector(`[data-lookup="${CSS.escape(attr.name)}"]`);
    if (!host) return;
    const dictId = attr.ocr?.lookup_dict_id;
    if (!dictId || !value) { host.innerHTML = ''; return; }
    const dict = S.dicts.find((d) => d.dictId === dictId);
    if (!dict) { host.innerHTML = ''; return; }
    let body; try { body = JSON.parse(dict.rowsJson || '{}'); } catch { body = {}; }
    const cols = body.columns || []; const rows = body.rows || [];
    if (!cols.length) { host.innerHTML = ''; return; }
    const keyCol = cols[0].key;
    const row = rows.find((r) => String(r[keyCol] ?? '').trim() === String(value).trim());
    if (!row) { host.innerHTML = `<span class="ml-studio-annotate-attr-lookup-miss">${trh('annotate.lookup_miss', { name: dict.name })}</span>`; return; }
    const mapped = cols.slice(1).map((c) => escapeHtml(String(row[c.key] ?? ''))).filter(Boolean).join(' · ');
    host.innerHTML = `<span class="ml-studio-annotate-attr-lookup-hit">${sprite('check')} ${escapeHtml(String(value))} → ${mapped}</span>`;
  }

  async function saveAnns(approve = false) {
    const btn = byId('ml-studio-annotate-save');
    const btnApprove = byId('ml-studio-annotate-save-approve');
    btn?.setAttribute('disabled', ''); btnApprove?.setAttribute('disabled', '');
    try {
      const anns = S.boxes.filter((b) => b.w >= 3 && b.h >= 3).map((b) => {
        const out = {
          category_id: b.category_id, bbox: [Math.round(b.x), Math.round(b.y), Math.round(b.w), Math.round(b.h)],
        };
        if (b.predicted) { out.predicted = true; if (typeof b.score === 'number') out.score = b.score; }
        if (b.attributes && Object.keys(b.attributes).length) out.attributes = b.attributes;
        return out;
      });
      const resp = await ApiBinary.one('mlStudioRecogSaveAnnotationsRequest', {
        datasetId: S.datasetId, imageId: S.images[S.curIdx].image_id, annotationsJson: JSON.stringify(anns), approve,
      });
      if (!resp.ok) throw new Error(resp.error || tr('annotate.save_failed'));
      S.dirty = false;
      S.images[S.curIdx].ann_count = anns.length;
      if (approve) S.images[S.curIdx].approved = true;
      renderProgress(); renderTaskList();
      toast(tr(approve ? 'annotate.saved_approved' : 'annotate.saved'), 'success');
    } catch (err) { toast(`${tr('annotate.save')}: ${mlProblem(err)}`, 'error'); }
    finally { btn?.removeAttribute('disabled'); btnApprove?.removeAttribute('disabled'); }
  }

  // Skróty klawiszowe: Delete usuwa zaznaczoną ramkę, 1-9 przypisuje klasę.
  // Ignorowane gdy fokus jest w polu formularza (wpisywanie wartości atrybutu).
  const keyHandler = (e) => {
    if (!editor || !byId('annot-svg')) return;
    const tag = (e.target?.tagName || '').toLowerCase();
    if (tag === 'input' || tag === 'textarea' || tag === 'select' || e.target?.isContentEditable) return;
    if ((e.key === 'Delete' || e.key === 'Backspace') && S.sel >= 0) {
      S.boxes.splice(S.sel, 1); S.sel = -1; S.dirty = true; drawBoxes(); renderAttrPanel(); e.preventDefault();
    } else if (/^[1-9]$/.test(e.key) && S.sel >= 0) {
      const classes = effectiveClasses(); const idx = Number(e.key) - 1;
      if (idx < classes.length) { assignClass(classes[idx].name); e.preventDefault(); }
    }
  };
  document.addEventListener('keydown', keyHandler);
}

// Zakładka "Schemat" dla recognition: edytor klas i atrybutów rozpoznawania.
// Lewa kolumna to lista klas (kolor/kształt/liczba atrybutów), prawa to edytor
// wybranej klasy + jej atrybuty (lista/tekst/OCR/liczba/klasyfikator). Schemat
// jest opakiem w backendzie (CBOR string) - frontend jest jego właścicielem i
// serializuje go do `schemaJson`. Gdy schemat jest pusty, klasy są zasiewane z
// istniejących kategorii COCO projektu, żeby użytkownik od razu widział swoje
// realne klasy (zasiew żyje w pamięci do kliknięcia "Zapisz schemat").
//
// Słowniki lookup (OCR) są osobnym zasobem backendu i edytowane przez modal:
// nazwa + tabela kolumn/wierszy zapisywana jako `rowsJson`.

// Stała paleta kolorów klas - zgodna z mockupem r01-schemat. Cyklowana przy
// zasiewie z kategorii COCO, oferowana jako szybki wybór w edytorze klasy.
const RECOG_SCHEMA_PALETTE = ['#a78bfa', '#60a5fa', '#22c55e', '#f59e0b', '#ef4444'];

// Typy atrybutów: id + etykieta + ikona + krótki opis (dla pickera) oraz ton
// badge'a (klasa CSS .ml-studio-attr-type-badge.<id>) używanego w wierszu atrybutu.
const RECOG_ATTR_TYPES = [
  { id: 'list', labelKey: 'schema.type_list', icon: 'list', descKey: 'schema.type_list_desc' },
  { id: 'text', labelKey: 'schema.type_text', icon: 'file-text', descKey: 'schema.type_text_desc' },
  { id: 'ocr', labelKey: 'schema.type_ocr', icon: 'search', descKey: 'schema.type_ocr_desc' },
  { id: 'number', labelKey: 'schema.type_number', icon: 'pi', descKey: 'schema.type_number_desc' },
  { id: 'classifier', labelKey: 'schema.type_classifier', icon: 'model', descKey: 'schema.type_classifier_desc' },
];

// Wyprowadza z schematu projektu listę CELÓW treningu - w jednym projekcie może
// powstać wiele modeli. Zawsze zwraca detekcję, a dodatkowo po jednym celu na
// każdy atrybut nadający się do osobnego modelu:
//   - klasyfikator: atrybut typu `list` lub `classifier` o ≥2 wartościach,
//   - OCR: atrybut typu `ocr` (faza 2 - w UI element może być disabled).
// Atrybut o tej samej nazwie może wystąpić w wielu klasach - agregujemy jego
// klasy źródłowe (cropy trenujemy z ramek tych klas) i sumę wartości.
// `cocoCategories` (opcjonalne) zawęża klasy źródłowe do realnie istniejących
// kategorii datasetu; gdy puste - bierzemy wszystkie klasy schematu.
function deriveTrainTargets(schema, cocoCategories) {
  const targets = [{ task: 'detection' }];
  const classes = (schema && Array.isArray(schema.classes)) ? schema.classes : [];
  const cocoNames = Array.isArray(cocoCategories)
    ? new Set(cocoCategories.map((c) => (typeof c === 'string' ? c : c && c.name)).filter(Boolean))
    : null;
  const byAttr = new Map();
  for (const c of classes) {
    const attrs = Array.isArray(c.attributes) ? c.attributes : [];
    for (const a of attrs) {
      if (!a || !a.name || !a.type) continue;
      let entry = byAttr.get(a.name);
      if (!entry) { entry = { name: a.name, type: a.type, values: [], sourceClasses: new Set() }; byAttr.set(a.name, entry); }
      if (!cocoNames || cocoNames.has(c.name)) entry.sourceClasses.add(c.name);
      const vals = a.type === 'list' ? (a.list?.values || [])
        : a.type === 'classifier' ? (a.classifier?.values || []) : [];
      for (const v of vals) if (!entry.values.includes(v)) entry.values.push(v);
    }
  }
  for (const entry of byAttr.values()) {
    const sourceClasses = [...entry.sourceClasses];
    if ((entry.type === 'list' || entry.type === 'classifier') && entry.values.length >= 2) {
      targets.push({ task: 'classifier', attribute: entry.name, sourceClasses, values: entry.values });
    } else if (entry.type === 'ocr') {
      targets.push({ task: 'ocr', attribute: entry.name, sourceClasses });
    }
  }
  return targets;
}

// Kształt ramki klasy → ikona (segmented control + ikona przy wierszu klasy).
const RECOG_SHAPES = [
  { id: 'box', labelKey: 'schema.shape_box', icon: 'grid-2x2' },
  { id: 'polygon', labelKey: 'schema.shape_polygon', icon: 'branch' },
  { id: 'point', labelKey: 'schema.shape_point', icon: 'record-dot' },
];

function recogShapeIcon(shape) {
  const s = RECOG_SHAPES.find((x) => x.id === shape);
  return s ? s.icon : 'grid-2x2';
}

function recogAttrTypeLabel(type) {
  const t = RECOG_ATTR_TYPES.find((x) => x.id === type);
  return t ? tr(t.labelKey) : type;
}

// Krótki opis atrybutu dla wiersza (preview) - zależny od typu, bez OCR słownika
// (ten dostaje osobny blok detail + podgląd tabeli).
function recogAttrSummary(attr) {
  switch (attr.type) {
    case 'list':
      return (attr.list?.values || []).join(' / ') || '-';
    case 'classifier': {
      const vals = (attr.classifier?.values || []).join(' / ');
      const m = attr.classifier?.model || '';
      return [m && `${tr('distill.meta_model')} ${m}`, vals].filter(Boolean).join(' · ') || '-';
    }
    case 'number': {
      const n = attr.number || {};
      const range = [n.min, n.max].every((v) => v != null && v !== '') ? `${n.min}…${n.max}` : '';
      return [range, n.unit].filter(Boolean).join(' ') || '-';
    }
    case 'text':
      return tr('schema.any_text');
    default:
      return '';
  }
}

function renderRecogSchemaTab(panel, p, { selectTab }) {
  const pid = projectId(p);
  const editor = canEditProject(p);
  // Stan edytora schematu - żyje w domknięciu zakładki. `classes` jest in-memory
  // do zapisu; `selected` to indeks wybranej klasy; `dicts`/`models` to cache
  // zasobów backendu; `adding` przechowuje roboczy stan formularza atrybutu.
  const S = {
    classes: [], selected: 0, dirty: false,
    dicts: [], ocrModels: [], classifierModels: [],
    adding: null, // {name, type, ocr:{...}, list:{values}, classifier:{...}, number:{...}}
  };

  panel.innerHTML = `
    <div class="ml-studio-schema">
      <div class="ml-studio-schema-toolbar" data-editor-only>
        <span class="ml-studio-schema-toolbar-hint" id="ml-studio-schema-dirty"></span>
        <tf-button variant="primary" icon="download" id="ml-studio-schema-save">${trh('schema.save')}</tf-button>
      </div>
      <div class="ml-studio-schema-layout">
        <aside class="ml-studio-schema-classes">
          <div class="ml-studio-schema-classes-head" id="ml-studio-schema-classes-head">${trh('schema.classes_count', { count: 0 })}</div>
          <div id="ml-studio-schema-class-list"></div>
          <button type="button" class="ml-studio-schema-add-class" id="ml-studio-schema-add-class" data-editor-only>
            ${sprite('plus')} ${trh('schema.add_class')}
          </button>
          <p class="ml-studio-schema-classes-note" data-editor-only>${trh('schema.add_class_note')}</p>
        </aside>
        <div class="ml-studio-schema-editor" id="ml-studio-schema-editor"></div>
      </div>
    </div>
  `;

  keepOnlyLooking(panel, p);

  const markDirty = () => {
    S.dirty = true;
    const el = byId('ml-studio-schema-dirty');
    if (el) el.textContent = tr('schema.unsaved');
  };

  function renderClassList() {
    const head = byId('ml-studio-schema-classes-head');
    if (head) head.textContent = tr('schema.classes_count', { count: S.classes.length });
    const host = byId('ml-studio-schema-class-list');
    if (!host) return;
    host.innerHTML = S.classes.map((c, i) => `
      <button type="button" class="ml-studio-schema-class${i === S.selected ? ' active' : ''}" data-idx="${i}">
        <span class="ml-studio-schema-class-swatch" style="background:${escapeAttr(c.color)}"></span>
        <span class="ml-studio-schema-class-name">${escapeHtml(c.name)}</span>
        <span class="ml-studio-schema-class-shape">${sprite(recogShapeIcon(c.shape))}</span>
        <span class="ml-studio-schema-class-attrs">${trh('schema.attr_count', { count: (c.attributes || []).length })}</span>
      </button>`).join('');
    host.querySelectorAll('.ml-studio-schema-class').forEach((el) => {
      el.addEventListener('click', () => {
        S.selected = Number(el.getAttribute('data-idx'));
        S.adding = null;
        renderClassList();
        renderEditor();
      });
    });
  }

  function renderEditor() {
    const host = byId('ml-studio-schema-editor');
    if (!host) return;
    const c = S.classes[S.selected];
    if (!c) {
      host.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'grid-2x2');
      empty.setAttribute('title', tr('schema.empty'));
      empty.setAttribute('message', tr(editor ? 'schema.empty_message' : 'schema.empty_view'));
      host.appendChild(empty);
      return;
    }

    const colorPicks = RECOG_SCHEMA_PALETTE.map((col) => `
      <button type="button" class="ml-studio-color-pick${c.color === col ? ' active' : ''}"
              data-color="${escapeAttr(col)}" style="background:${escapeAttr(col)}" aria-label="${escapeAttr(col)}"></button>`).join('');

    const attrRows = (c.attributes || []).map((a, ai) => recogAttrRowHtml(a, ai)).join('')
      || `<p class="ml-studio-schema-classes-note" style="padding:4px 2px">${trh('schema.no_attrs')}</p>`;

    host.innerHTML = `
      <section class="ml-studio-data-card">
        <div class="ml-studio-schema-editor-head">
          <div class="ml-studio-schema-editor-title">
            <span class="ml-studio-schema-class-swatch" style="background:${escapeAttr(c.color)}"></span>
            ${trh('schema.class_prefix')} <span class="mono" style="color:var(--accent-2)">${escapeHtml(c.name)}</span>
          </div>
          <tf-button variant="danger" icon="trash" id="ml-studio-schema-del-class" data-editor-only>${trh('schema.delete_class')}</tf-button>
        </div>
        <div class="ml-studio-schema-class-props" data-editor-only>
          <tf-input id="ml-studio-schema-class-name" class="mono" label="${trh('schema.class_name')}" value="${escapeAttr(c.name)}"
                    hint="${trh('schema.class_name_hint')}"></tf-input>
          <div class="ml-studio-schema-field">
            <label class="ml-studio-schema-label">${trh('schema.box_color')}</label>
            <div class="ml-studio-color-swatches">${colorPicks}</div>
          </div>
          <div class="ml-studio-schema-field">
            <label class="ml-studio-schema-label">${trh('schema.shape')}</label>
            <tf-segmented id="ml-studio-schema-shape" value="${escapeAttr(c.shape)}">
              ${RECOG_SHAPES.map((s) => `<option value="${escapeAttr(s.id)}">${trh(s.labelKey)}</option>`).join('')}
            </tf-segmented>
          </div>
        </div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-schema-editor-head">
          <div class="ml-studio-schema-editor-title">${sprite('list')} ${trh('schema.attrs_title')}
            <span class="text-3" style="font-weight:400">${trh('schema.attrs_sub')}</span>
          </div>
          <tf-button variant="outline" icon="plus" id="ml-studio-schema-add-attr" data-editor-only>${trh('schema.add_attr')}</tf-button>
        </div>
        <div id="ml-studio-schema-attr-list">${attrRows}</div>
        <div id="ml-studio-schema-attr-form"></div>
      </section>
    `;

    keepOnlyLooking(host, p);
    byId('ml-studio-schema-del-class')?.addEventListener('click', async () => {
      if (!(await confirmDialog({
        title: tr('schema.delete_class_confirm', { name: c.name }),
        confirmLabel: tr('schema.delete_class'),
        confirmIcon: 'trash',
      }))) return;
      S.classes.splice(S.selected, 1);
      S.selected = Math.max(0, S.selected - 1);
      S.adding = null;
      markDirty();
      renderClassList();
      renderEditor();
    });

    const nameInput = byId('ml-studio-schema-class-name');
    nameInput?.addEventListener('change', () => {
      const v = String(nameInput.value || '').trim();
      if (v) { c.name = v; markDirty(); renderClassList(); }
    });

    host.querySelectorAll('.ml-studio-color-pick').forEach((el) => {
      el.addEventListener('click', () => {
        c.color = el.getAttribute('data-color');
        markDirty();
        renderClassList();
        renderEditor();
      });
    });

    byId('ml-studio-schema-shape')?.addEventListener('change', (e) => {
      c.shape = e.detail?.value || 'box';
      markDirty();
      renderClassList();
      renderEditor();
    });

    bindAttrRowActions(c);

    byId('ml-studio-schema-add-attr')?.addEventListener('click', () => {
      S.adding = { name: '', type: 'list', ocr: { model: '', format_regex: '', lookup_dict_id: '', on_missing: 'keep_raw', lookup_enabled: false }, list: { values: [] }, classifier: { model: '', values: [] }, number: { min: '', max: '', unit: '' } };
      renderAttrForm(c);
    });
  }

  // Wiersz istniejącego atrybutu: nazwa + badge typu + (dla OCR) detale modelu/
  // regexu/słownika i podgląd tabeli lookup. Edytuj/usuń obsługiwane delegacją.
  function recogAttrRowHtml(a, ai) {
    const typeMeta = RECOG_ATTR_TYPES.find((t) => t.id === a.type) || RECOG_ATTR_TYPES[0];
    let detail = '';
    if (a.type === 'ocr') {
      const o = a.ocr || {};
      const dict = o.lookup_dict_id ? S.dicts.find((d) => d.dictId === o.lookup_dict_id) : null;
      detail = `
        <div class="ml-studio-attr-detail">
          <span class="dk">${trh('schema.ocr_model')}</span><span class="dv mono">${escapeHtml(o.model || '-')}</span>
          <span class="dk">${trh('schema.format_validation')}</span><span class="dv mono">${escapeHtml(o.format_regex || '-')}</span>
          <span class="dk">${trh('schema.lookup_dict')}</span><span class="dv">${dict ? escapeHtml(dict.name) : trh('schema.none')}${dict ? ` · ${trh(o.on_missing === 'reject' ? 'schema.missing_reject' : 'schema.missing_keep_raw')}` : ''}</span>
        </div>
        ${dict ? recogLookupPreviewHtml(dict) : ''}`;
    } else {
      const summary = recogAttrSummary(a);
      if (summary) {
        detail = `<div class="ml-studio-attr-detail"><span class="dk">${trh(a.type === 'number' ? 'schema.detail_range' : a.type === 'classifier' ? 'schema.detail_classifier' : a.type === 'list' ? 'schema.detail_values' : 'schema.detail_value')}</span><span class="dv">${escapeHtml(summary)}</span></div>`;
      }
    }
    return `
      <div class="ml-studio-attr-row" data-attr-idx="${ai}">
        <div class="ml-studio-attr-head">
          <span class="ml-studio-attr-name">${escapeHtml(a.name)}</span>
          <span class="ml-studio-attr-type-badge ${escapeAttr(a.type)}">${sprite(typeMeta.icon)}${trh(typeMeta.labelKey)}</span>
          <span class="ml-studio-attr-actions" data-editor-only>
            <tf-button variant="ghost" icon="trash" data-attr-del="${ai}" aria-label="${trh('schema.delete_attr')}"></tf-button>
          </span>
        </div>
        ${detail}
      </div>`;
  }

  function recogLookupPreviewHtml(dict) {
    let body;
    try { body = JSON.parse(dict.rowsJson || '{}'); } catch { body = {}; }
    const cols = body.columns || [];
    const rows = body.rows || [];
    if (!cols.length) return '';
    const head = cols.map((col) => `<th>${escapeHtml(col.label || col.key)}</th>`).join('');
    const preview = rows.slice(0, 4).map((r) =>
      `<tr>${cols.map((col) => `<td>${escapeHtml(String(r[col.key] ?? ''))}</td>`).join('')}</tr>`).join('');
    return `
      <div class="ml-studio-lookup-wrap">
        <div class="ml-studio-lookup-head">${sprite('catalog')} ${trh('schema.lookup_preview', { name: dict.name, shown: Math.min(4, rows.length), total: rows.length })}</div>
        <table class="ml-studio-lookup-table"><thead><tr>${head}</tr></thead><tbody>${preview}</tbody></table>
      </div>`;
  }

  function bindAttrRowActions(c) {
    byId('ml-studio-schema-attr-list')?.querySelectorAll('[data-attr-del]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const ai = Number(btn.getAttribute('data-attr-del'));
        c.attributes.splice(ai, 1);
        markDirty();
        renderClassList();
        renderEditor();
      });
    });
  }

  // Formularz dodawania atrybutu - nazwa + picker typu + pola zależne od typu.
  function renderAttrForm(c) {
    const host = byId('ml-studio-schema-attr-form');
    if (!host || !S.adding) { if (host) host.innerHTML = ''; return; }
    const a = S.adding;

    const typeOpts = RECOG_ATTR_TYPES.map((t) => `
      <button type="button" class="ml-studio-attr-type-opt${a.type === t.id ? ' selected' : ''}" data-type="${escapeAttr(t.id)}">
        <span class="ato-ico">${sprite(t.icon)}</span>
        <span class="ato-name">${trh(t.labelKey)}</span>
        <span class="ato-desc">${trh(t.descKey)}</span>
      </button>`).join('');

    host.innerHTML = `
      <div class="ml-studio-attr-add">
        <h4 class="ml-studio-attr-add-title">${sprite('plus')} ${trh('schema.new_attr')}</h4>
        <p class="ml-studio-schema-classes-note" style="margin:0 0 12px">${trh('schema.new_attr_note')}</p>
        <tf-input id="ml-studio-schema-attr-name" class="mono" label="${trh('schema.attr_name')}" value="${escapeAttr(a.name)}"
                  placeholder="${trh('schema.attr_name_placeholder')}" hint="${trh('schema.attr_name_hint')}"></tf-input>
        <div class="ml-studio-schema-field">
          <label class="ml-studio-schema-label">${trh('schema.attr_type')}</label>
          <div class="ml-studio-attr-type-pick">${typeOpts}</div>
        </div>
        <div id="ml-studio-schema-attr-config"></div>
        <div class="ml-studio-attr-add-foot">
          <tf-button variant="ghost" id="ml-studio-schema-attr-cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
          <tf-button variant="primary" icon="check" id="ml-studio-schema-attr-confirm">${trh('schema.add_attr_to_class')}</tf-button>
        </div>
      </div>
    `;

    const nameEl = byId('ml-studio-schema-attr-name');
    nameEl?.addEventListener('input', () => { a.name = String(nameEl.value || '').trim(); });

    host.querySelectorAll('.ml-studio-attr-type-opt').forEach((el) => {
      el.addEventListener('click', () => {
        a.type = el.getAttribute('data-type');
        renderAttrForm(c);
      });
    });

    byId('ml-studio-schema-attr-cancel')?.addEventListener('click', () => {
      S.adding = null;
      renderEditor();
    });

    byId('ml-studio-schema-attr-confirm')?.addEventListener('click', () => {
      if (!a.name) { toast(tr('schema.attr_name_required'), 'error'); return; }
      if ((c.attributes || []).some((x) => x.name === a.name)) { toast(tr('schema.attr_exists'), 'error'); return; }
      c.attributes = c.attributes || [];
      c.attributes.push(buildAttrFromForm(a));
      S.adding = null;
      markDirty();
      renderClassList();
      renderEditor();
    });

    renderAttrConfig(c);
  }

  function buildAttrFromForm(a) {
    const out = { name: a.name, type: a.type };
    if (a.type === 'ocr') {
      out.ocr = {
        model: a.ocr.model || '',
        format_regex: a.ocr.format_regex || '',
        lookup_dict_id: a.ocr.lookup_enabled ? (a.ocr.lookup_dict_id || '') : '',
        on_missing: a.ocr.on_missing || 'keep_raw',
      };
    } else if (a.type === 'classifier') {
      out.classifier = { model: a.classifier.model || '', values: a.classifier.values.slice() };
    } else if (a.type === 'list') {
      out.list = { values: a.list.values.slice() };
    } else if (a.type === 'number') {
      const n = a.number;
      out.number = {
        min: n.min === '' ? null : Number(n.min),
        max: n.max === '' ? null : Number(n.max),
        unit: n.unit || '',
      };
    } else {
      out.text = {};
    }
    return out;
  }

  // Pola zależne od typu w formularzu dodawania. Renderowane do osobnego kontenera,
  // żeby zmiana typu nie gubiła już wpisanej nazwy atrybutu.
  function renderAttrConfig(c) {
    const host = byId('ml-studio-schema-attr-config');
    if (!host || !S.adding) return;
    const a = S.adding;

    if (a.type === 'text') { host.innerHTML = `<p class="ml-studio-schema-classes-note" style="margin:0">${trh('schema.text_no_fields')}</p>`; return; }

    if (a.type === 'list') {
      host.innerHTML = `
        <div class="ml-studio-schema-field">
          <label class="ml-studio-schema-label">${trh('schema.list_values')}</label>
          <tf-tag-input id="ml-studio-schema-list-values" placeholder="${trh('schema.tag_placeholder')}"></tf-tag-input>
        </div>`;
      const ti = byId('ml-studio-schema-list-values');
      if (ti) { ti.tags = a.list.values; ti.addEventListener('change', (e) => { a.list.values = e.detail?.tags || []; }); }
      return;
    }

    if (a.type === 'number') {
      const n = a.number;
      host.innerHTML = `
        <div class="ml-studio-schema-config-grid">
          <tf-input id="ml-studio-schema-num-min" type="number" label="Min" value="${escapeAttr(String(n.min))}"></tf-input>
          <tf-input id="ml-studio-schema-num-max" type="number" label="Max" value="${escapeAttr(String(n.max))}"></tf-input>
          <tf-input id="ml-studio-schema-num-unit" label="${trh('schema.unit')}" value="${escapeAttr(n.unit)}" placeholder="${trh('example_value', { value: '°C' })}"></tf-input>
        </div>`;
      byId('ml-studio-schema-num-min')?.addEventListener('input', (e) => { n.min = e.target?.value ?? e.detail?.value ?? ''; });
      byId('ml-studio-schema-num-max')?.addEventListener('input', (e) => { n.max = e.target?.value ?? e.detail?.value ?? ''; });
      byId('ml-studio-schema-num-unit')?.addEventListener('input', (e) => { n.unit = e.target?.value ?? e.detail?.value ?? ''; });
      return;
    }

    if (a.type === 'classifier') {
      host.innerHTML = `
        <div class="ml-studio-schema-config-card">
          <div class="ml-studio-schema-config-grid two">
            <tf-select id="ml-studio-schema-cls-model" label="${trh('schema.classifier_model')}"></tf-select>
            <div class="ml-studio-schema-field">
              <label class="ml-studio-schema-label">${trh('schema.classifier_values')}</label>
              <tf-tag-input id="ml-studio-schema-cls-values" placeholder="${trh('schema.tag_placeholder')}"></tf-tag-input>
            </div>
          </div>
        </div>`;
      const sel = byId('ml-studio-schema-cls-model');
      const opts = [{ value: '', label: tr('schema.select_model') }].concat(S.classifierModels.map((m) => ({ value: m.id, label: `${m.name} (${m.source || tr('schema.source_service')})` })));
      sel?.setOptions(opts, a.classifier.model || '');
      sel?.addEventListener('change', (e) => { a.classifier.model = e.detail?.value || ''; });
      const ti = byId('ml-studio-schema-cls-values');
      if (ti) { ti.tags = a.classifier.values; ti.addEventListener('change', (e) => { a.classifier.values = e.detail?.tags || []; }); }
      return;
    }

    // OCR
    const o = a.ocr;
    const dictOpts = [{ value: '', label: tr('schema.select_dict') }]
      .concat(S.dicts.map((d) => ({ value: d.dictId, label: d.name })))
      .concat([{ value: '__new__', label: tr('schema.create_dict') }]);
    host.innerHTML = `
      <div class="ml-studio-schema-config-card">
        <div class="ml-studio-schema-config-badge"><span class="ml-studio-attr-type-badge ocr">${sprite('search')}${trh('schema.ocr_config')}</span></div>
        <div class="ml-studio-schema-config-grid two">
          <tf-select id="ml-studio-schema-ocr-model" label="${trh('schema.ocr_model')}"></tf-select>
          <tf-input id="ml-studio-schema-ocr-regex" class="mono" label="${trh('schema.format_validation_optional')}" value="${escapeAttr(o.format_regex)}" placeholder="^\\d{2,3}$"></tf-input>
        </div>
        <div class="ml-studio-schema-toggle-row">
          <tf-toggle id="ml-studio-schema-ocr-lookup"${o.lookup_enabled ? ' checked' : ''}></tf-toggle>
          <span>${tr('schema.lookup_toggle')}</span>
        </div>
        <div id="ml-studio-schema-ocr-lookup-fields"></div>
      </div>`;

    const modelSel = byId('ml-studio-schema-ocr-model');
    const modelOpts = [{ value: '', label: tr('schema.select_model') }].concat(S.ocrModels.map((m) => ({ value: m.id, label: `${m.name} (${m.source || tr('schema.source_service')})` })));
    modelSel?.setOptions(modelOpts, o.model || '');
    modelSel?.addEventListener('change', (e) => { o.model = e.detail?.value || ''; });
    byId('ml-studio-schema-ocr-regex')?.addEventListener('input', (e) => { o.format_regex = e.target?.value ?? e.detail?.value ?? ''; });
    byId('ml-studio-schema-ocr-lookup')?.addEventListener('change', (e) => {
      o.lookup_enabled = !!e.detail?.checked;
      renderOcrLookupFields(o);
    });
    renderOcrLookupFields(o);

    function renderOcrLookupFields(ocr) {
      const lh = byId('ml-studio-schema-ocr-lookup-fields');
      if (!lh) return;
      if (!ocr.lookup_enabled) { lh.innerHTML = ''; return; }
      lh.innerHTML = `
        <div class="ml-studio-schema-config-grid two" style="margin-top:10px">
          <tf-select id="ml-studio-schema-ocr-dict" label="${trh('schema.dict_table')}"></tf-select>
          <tf-select id="ml-studio-schema-ocr-onmissing" label="${trh('schema.on_missing')}">
            <option value="keep_raw">${trh('schema.on_missing_keep_raw')}</option>
            <option value="reject">${trh('schema.on_missing_reject')}</option>
          </tf-select>
        </div>`;
      const dictSel = byId('ml-studio-schema-ocr-dict');
      dictSel?.setOptions(dictOpts, ocr.lookup_dict_id || '');
      dictSel?.addEventListener('change', (e) => {
        const v = e.detail?.value || '';
        if (v === '__new__') { openDictEditor(null, (newId) => { ocr.lookup_dict_id = newId; renderAttrConfig(c); }); return; }
        ocr.lookup_dict_id = v;
      });
      const omSel = byId('ml-studio-schema-ocr-onmissing');
      if (omSel) { omSel.value = ocr.on_missing || 'keep_raw'; omSel.addEventListener('change', (e) => { ocr.on_missing = e.detail?.value || 'keep_raw'; }); }
    }
  }

  // Modal edytora słownika lookup: nazwa + edytowalna tabela kolumn/wierszy.
  // Po zapisie woła mlStudioLookupDictSave, odświeża cache i wraca dictId.
  function openDictEditor(existing, onSaved) {
    const dict = existing
      ? { dictId: existing.dictId, name: existing.name, body: safeParse(existing.rowsJson) }
      : { dictId: '', name: '', body: { columns: [{ key: 'code', label: tr('dict.col_code') }, { key: 'un', label: tr('dict.col_un') }, { key: 'material', label: tr('dict.col_material') }], rows: [] } };

    const modal = document.createElement('tf-modal');
    modal.setAttribute('open', '');
    modal.setAttribute('title', tr(existing ? 'dict.edit_title' : 'dict.new_title'));
    modal.innerHTML = `
      <div slot="body" class="ml-studio-dict-editor">
        <tf-input id="ml-studio-dict-name" label="${trh('dict.name')}" value="${escapeAttr(dict.name)}" placeholder="${trh('example_value', { value: 'un_codes' })}"></tf-input>
        <div class="ml-studio-schema-field">
          <label class="ml-studio-schema-label">${trh('dict.columns')}</label>
          <div id="ml-studio-dict-cols"></div>
          <tf-button variant="ghost" icon="plus" id="ml-studio-dict-add-col">${trh('dict.add_column')}</tf-button>
        </div>
        <div class="ml-studio-schema-field">
          <label class="ml-studio-schema-label">${trh('data.col_rows')}</label>
          <div id="ml-studio-dict-rows"></div>
          <tf-button variant="ghost" icon="plus" id="ml-studio-dict-add-row">${trh('dict.add_row')}</tf-button>
        </div>
      </div>
      <div slot="footer">
        <tf-button variant="ghost" id="ml-studio-dict-cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
        <tf-button variant="primary" icon="download" id="ml-studio-dict-save">${trh('dict.save')}</tf-button>
      </div>
    `;
    document.body.appendChild(modal);

    const renderCols = () => {
      const h = modal.querySelector('#ml-studio-dict-cols');
      h.innerHTML = dict.body.columns.map((col, i) => `
        <div class="ml-studio-dict-col-row" data-col="${i}">
          <tf-input class="mono ml-studio-dict-col-key" value="${escapeAttr(col.key)}" placeholder="${trh('dict.key_placeholder')}"></tf-input>
          <tf-input class="ml-studio-dict-col-label" value="${escapeAttr(col.label)}" placeholder="${trh('dict.label_placeholder')}"></tf-input>
          <tf-button variant="ghost" icon="trash" data-del-col="${i}" aria-label="${trh('dict.delete_column')}"></tf-button>
        </div>`).join('');
      h.querySelectorAll('[data-del-col]').forEach((b) => b.addEventListener('click', () => {
        dict.body.columns.splice(Number(b.getAttribute('data-del-col')), 1); renderCols(); renderRows();
      }));
      h.querySelectorAll('.ml-studio-dict-col-row').forEach((row) => {
        const i = Number(row.getAttribute('data-col'));
        row.querySelector('.ml-studio-dict-col-key')?.addEventListener('input', (e) => { dict.body.columns[i].key = (e.target?.value ?? '').trim(); });
        row.querySelector('.ml-studio-dict-col-label')?.addEventListener('input', (e) => { dict.body.columns[i].label = e.target?.value ?? ''; });
      });
    };
    const renderRows = () => {
      const h = modal.querySelector('#ml-studio-dict-rows');
      h.innerHTML = dict.body.rows.map((r, ri) => `
        <div class="ml-studio-dict-data-row" data-row="${ri}" style="grid-template-columns:repeat(${dict.body.columns.length}, 1fr) auto">
          ${dict.body.columns.map((col) => `<tf-input class="mono" data-key="${escapeAttr(col.key)}" value="${escapeAttr(String(r[col.key] ?? ''))}" placeholder="${escapeAttr(col.label || col.key)}"></tf-input>`).join('')}
          <tf-button variant="ghost" icon="trash" data-del-row="${ri}" aria-label="${trh('distill.delete_row')}"></tf-button>
        </div>`).join('');
      h.querySelectorAll('[data-del-row]').forEach((b) => b.addEventListener('click', () => {
        dict.body.rows.splice(Number(b.getAttribute('data-del-row')), 1); renderRows();
      }));
      h.querySelectorAll('.ml-studio-dict-data-row').forEach((row) => {
        const ri = Number(row.getAttribute('data-row'));
        row.querySelectorAll('tf-input[data-key]').forEach((inp) => {
          inp.addEventListener('input', (e) => { dict.body.rows[ri][inp.getAttribute('data-key')] = e.target?.value ?? ''; });
        });
      });
    };
    renderCols();
    renderRows();

    modal.querySelector('#ml-studio-dict-add-col')?.addEventListener('click', () => { dict.body.columns.push({ key: '', label: '' }); renderCols(); renderRows(); });
    modal.querySelector('#ml-studio-dict-add-row')?.addEventListener('click', () => {
      const row = {}; dict.body.columns.forEach((c) => { row[c.key] = ''; }); dict.body.rows.push(row); renderRows();
    });
    const close = () => modal.remove();
    modal.querySelector('#ml-studio-dict-cancel')?.addEventListener('click', close);
    modal.addEventListener('close', close);
    modal.querySelector('#ml-studio-dict-save')?.addEventListener('click', async () => {
      const name = String(modal.querySelector('#ml-studio-dict-name')?.value || '').trim();
      if (!name) { toast(tr('dict.name_required'), 'error'); return; }
      try {
        const resp = await ApiBinary.one('mlStudioLookupDictSaveRequest', {
          projectId: pid, dictId: dict.dictId || '', name, rowsJson: JSON.stringify(dict.body),
        });
        const newId = resp.dictId ?? dict.dictId;
        await loadDicts();
        toast(tr('dict.saved'), 'success');
        close();
        if (onSaved) onSaved(newId);
      } catch (err) { toast(tr('dict.save_failed', { error: mlProblem(err) }), 'error'); }
    });
  }

  function safeParse(s) {
    try { const v = JSON.parse(s || '{}'); return (v && v.columns) ? v : { columns: [], rows: [] }; }
    catch { return { columns: [], rows: [] }; }
  }

  async function loadDicts() {
    try {
      const resp = await ApiBinary.one('mlStudioLookupDictsListRequest', { projectId: pid });
      S.dicts = JSON.parse(resp.dictsJson ?? '[]');
    } catch { S.dicts = []; }
  }

  async function loadModels() {
    try {
      const ocr = await ApiBinary.one('mlStudioServiceModelsListRequest', { capability: 'ocr' });
      S.ocrModels = JSON.parse(ocr.modelsJson ?? '[]');
    } catch { S.ocrModels = []; }
    try {
      const cls = await ApiBinary.one('mlStudioServiceModelsListRequest', { capability: 'classifier' });
      S.classifierModels = JSON.parse(cls.modelsJson ?? '[]');
    } catch { S.classifierModels = []; }
  }

  // Zasiew klas z istniejących kategorii COCO projektu, gdy schemat jest pusty.
  // Pomija kategorię id 0 jeśli istnieje więcej niż jedna (placeholder/tło) -
  // zgodnie z logiką defaultCat w zakładce Anotacje.
  async function seedClassesFromCoco() {
    try {
      const list = (await listDatasets(pid)).filter((d) => (d.kind || '') === 'coco_path');
      if (!list.length) return [];
      const datasetId = list[0].datasetId;
      const imgResp = await ApiBinary.one('mlStudioRecogImagesListRequest', { datasetId });
      const cats = JSON.parse(imgResp.categoriesJson ?? '[]');
      const usable = cats.length > 1 ? cats.filter((c) => c.id !== 0) : cats;
      return usable.map((cat, i) => ({
        name: cat.name, color: RECOG_SCHEMA_PALETTE[i % RECOG_SCHEMA_PALETTE.length],
        shape: 'box', attributes: [],
      }));
    } catch { return []; }
  }

  byId('ml-studio-schema-add-class')?.addEventListener('click', () => {
    const idx = S.classes.length;
    S.classes.push({ name: `${tr('schema.default_class_name')}_${idx + 1}`, color: RECOG_SCHEMA_PALETTE[idx % RECOG_SCHEMA_PALETTE.length], shape: 'box', attributes: [] });
    S.selected = idx;
    S.adding = null;
    markDirty();
    renderClassList();
    renderEditor();
  });

  byId('ml-studio-schema-save')?.addEventListener('click', async () => {
    const btn = byId('ml-studio-schema-save');
    btn?.setAttribute('disabled', '');
    try {
      await ApiBinary.one('mlStudioSchemaSaveRequest', { projectId: pid, schemaJson: JSON.stringify({ classes: S.classes }) });
      S.dirty = false;
      const el = byId('ml-studio-schema-dirty');
      if (el) el.textContent = I18n.t('common.saved');
      toast(tr('schema.saved'), 'success');
    } catch (err) { toast(tr('schema.save_failed', { error: mlProblem(err) }), 'error'); }
    finally { btn?.removeAttribute('disabled'); }
  });

  (async () => {
    // The model lists feed the form of a new attribute.
    await Promise.all([loadDicts(), editor ? loadModels() : null]);
    let schema = {};
    try {
      const resp = await ApiBinary.one('mlStudioSchemaGetRequest', { projectId: pid });
      schema = JSON.parse(resp.schemaJson ?? '{}');
    } catch { schema = {}; }
    if (Array.isArray(schema.classes) && schema.classes.length) {
      S.classes = schema.classes.map((c) => ({
        name: c.name || tr('schema.default_class_name'), color: c.color || RECOG_SCHEMA_PALETTE[0], shape: c.shape || 'box',
        attributes: Array.isArray(c.attributes) ? c.attributes : [],
      }));
    } else {
      S.classes = await seedClassesFromCoco();
    }
    S.selected = 0;
    renderClassList();
    renderEditor();
  })();
}

// Label keys of a training track: the target segmented control (order as in
// deriveTrainTargets) and the run history share them.
const TRAIN_KIND_LABEL_KEY = {
  detection: 'train.kind_detection',
  classifier: 'schema.type_classifier',
  ocr: 'schema.type_ocr',
  llm: 'train.kind_llm',
};

function trainKindLabel(kind) {
  return TRAIN_KIND_LABEL_KEY[kind] ? tr(TRAIN_KIND_LABEL_KEY[kind]) : kind;
}

// Statusy runu, przy których trening jeszcze żyje (transfer datasetu przez mesh
// liczy się jako trwający - job na węźle B jeszcze nie wystartował).
const ACTIVE_RUN_STATUSES = ['running', 'syncing'];

// Tor treningu runu: z `config_json.kind` (recognition|classifier|ocr). Dostrajanie
// LLM nie ma `kind`, ale ma `method`; reszta wpisów bez `kind` to stare runy
// detekcji, sprzed rozbicia na tory.
function runKind(run) {
  try {
    const cfg = JSON.parse(run.configJson ?? '{}');
    if (cfg.kind && cfg.kind !== 'recognition') return String(cfg.kind);
    return cfg.method ? 'llm' : 'detection';
  } catch (_) {
    return 'detection';
  }
}

// A run has no name of its own: people know it by the model it made or, until
// there is one, by the dataset it learns from.
function runName(run) {
  return run.modelName || datasetName(run.datasetName) || trainKindLabel(runKind(run));
}

// Detection models trained on another node were stored with that node's id
// behind the name of the base model.
function baseModelName(m) {
  return String(m.baseModel ?? '').replace(/ @[0-9a-f]{64}$/, '').trim();
}

// Opcje widoku LIVE per tor: detekcja ma własny status (mAP@50), pozostałe tory
// raportują przez status generyczny z inną metryką główną.
function liveOptsForKind(kind, selectTab) {
  const k = String(kind || '').toLowerCase();
  if (k === 'classifier' || k.includes('klas')) {
    return {
      selectTab,
      metricLabel: 'macro-F1',
      statusRequest: 'mlStudioGenericTrainStatusRequest',
      liveTitle: tr('train.live_classifier'),
    };
  }
  if (k === 'ocr') {
    return {
      selectTab,
      metricLabel: tr('train.metric_exact_real'),
      metricKey: 'val_exact_real',
      extraMetrics: [{ key: 'val_exact_synth', label: tr('train.metric_exact_synth') }],
      statusRequest: 'mlStudioGenericTrainStatusRequest',
      liveTitle: tr('train.live_ocr'),
    };
  }
  return { selectTab, liveTitle: tr('train.live_detection') };
}

// The training that is running right now, or null.
async function activeRun(pid) {
  try {
    const resp = await ApiBinary.one('mlStudioTrainingRunsListRequest', { projectId: pid });
    const runs = Array.isArray(resp.runs) ? resp.runs : [];
    return runs.find((r) => ACTIVE_RUN_STATUSES.includes(String(r.status || ''))) || null;
  } catch (_) {
    return null;
  }
}

// What a viewer gets in the "Trening" tab: a running training live, without the
// form that starts one and without the button that stops it.
async function watchRecogTraining(panel, p, { selectTab, focusRunId, focusKind }) {
  panel.innerHTML = '<div class="ml-studio-ft"><div id="ml-studio-recog-live"></div></div>';
  const live = byId('ml-studio-recog-live');
  const active = focusRunId ? null : await activeRun(projectId(p));
  // The user may have left the tab in the meantime.
  if (!live?.isConnected) return;
  const runId = focusRunId || active?.runId;
  if (runId) {
    const kind = focusRunId ? focusKind : runKind(active);
    startRecogLive(live, runId, { ...liveOptsForKind(kind, selectTab), cancellable: false });
    return;
  }
  const empty = document.createElement('tf-empty-state');
  empty.setAttribute('icon', 'brain');
  empty.setAttribute('title', tr('train.idle_title'));
  empty.setAttribute('message', tr('train.idle_message'));
  live.appendChild(empty);
}

// Zakładka "Trening" dla recognition: wybór CELU (detekcja / klasyfikator / OCR)
// wyprowadzonego ze schematu projektu, potem wybór datasetu + wariantu +
// hiperparametry + start treningu. Po starcie przechodzi w widok LIVE.
function renderRecogTrainTab(panel, p, { selectTab, focusRunId = '', focusKind = '' } = {}) {
  const pid = projectId(p);
  if (!canEditProject(p)) {
    void watchRecogTraining(panel, p, { selectTab, focusRunId, focusKind });
    return;
  }
  const cfg = getRecogCfg(pid);
  // Cele wyprowadzone ze schematu; wypełniane asynchronicznie. Do czasu wczytania
  // dostępna jest tylko detekcja (zawsze obecna).
  let trainTargets = [{ task: 'detection' }];
  let datasetList = [];

  panel.innerHTML = `
    <div class="ml-studio-ft">
      <div id="ml-studio-recog-setup">
        <section class="ml-studio-data-card">
          <div class="ml-studio-data-head">${sprite('model')} ${trh('train.target_title')}
            <span class="ml-studio-data-hint">${trh('train.target_hint')}</span>
          </div>
          <div class="ml-studio-target-seg" id="ml-studio-train-target" role="tablist"></div>
        </section>
        <section class="ml-studio-data-card">
          <div class="ml-studio-data-head">${sprite('database')} ${trh('train.dataset_coco')}</div>
          <tf-select id="ml-studio-recog-dataset" label="${trh('col_dataset')}" placeholder="${trh('train.dataset_coco_placeholder')}"></tf-select>
          <div id="ml-studio-recog-classes" class="ml-studio-data-origin-text" style="margin-top:8px"></div>
        </section>
        <section class="ml-studio-data-card">
          <div class="ml-studio-data-head">${sprite('services')} ${trh('train.node_mesh')}
            <span class="ml-studio-data-hint">${trh('train.node_mesh_hint')}</span>
          </div>
          <tf-select id="ml-studio-recog-node" label="${trh('col_node')}"></tf-select>
        </section>
        <div id="ml-studio-train-form"></div>
        <div class="ml-studio-ft-actions">
          <tf-button variant="primary" icon="play" id="ml-studio-recog-run">${trh('train.start')}</tf-button>
        </div>
      </div>
      <div id="ml-studio-recog-live"></div>
    </div>
  `;

  // Wznowienie widoku LIVE dla joba wybranego w panelu „Joby": chowamy formularz
  // startu i od razu podłączamy polling.
  if (focusRunId) {
    const setup = byId('ml-studio-recog-setup');
    if (setup) setup.hidden = true;
    startRecogLive(byId('ml-studio-recog-live'), focusRunId, liveOptsForKind(focusKind, selectTab));
    return;
  }

  // Bez wskazanego runu: sprawdź, czy w tym projekcie NIE biegnie już trening.
  // Wyjście z zakładki nie zabija joba, więc bez tego powrót pokazywałby formularz
  // startu i podglądu trwającego treningu nie dałoby się już otworzyć.
  (async () => {
    const active = await activeRun(pid);
    if (!active) return;
    const setup = byId('ml-studio-recog-setup');
    // Użytkownik mógł w tym czasie wystartować własny trening - wtedy widok live
    // już stoi i nie wolno go podmieniać.
    if (!setup || setup.hidden) return;
    setup.hidden = true;
    startRecogLive(
      byId('ml-studio-recog-live'),
      active.runId,
      liveOptsForKind(runKind(active), selectTab),
    );
  })();

  // Segmented control celu: detekcja zawsze aktywna, klasyfikator aktywny gdy
  // schemat ma nadający się atrybut, OCR na razie disabled (faza 2).
  function renderTargetSeg() {
    const host = byId('ml-studio-train-target');
    if (!host) return;
    const hasClassifier = trainTargets.some((t) => t.task === 'classifier');
    const hasOcr = trainTargets.some((t) => t.task === 'ocr');
    const avail = { detection: true, classifier: hasClassifier, ocr: hasOcr };
    host.innerHTML = ['detection', 'classifier', 'ocr'].map((task) => {
      const on = cfg.target === task;
      const dis = !avail[task];
      const suffix = '';
      return `<button type="button" role="tab" data-target="${task}"
        class="ml-studio-target-seg-btn${on ? ' selected' : ''}"
        aria-selected="${on}"${dis ? ' disabled' : ''}>${escapeHtml(trainKindLabel(task))}${suffix}</button>`;
    }).join('');
    host.querySelectorAll('.ml-studio-target-seg-btn').forEach((btn) => {
      btn.addEventListener('click', () => {
        if (btn.hasAttribute('disabled')) return;
        const task = btn.getAttribute('data-target');
        if (task === cfg.target) return;
        cfg.target = task;
        renderTargetSeg();
        renderTargetForm();
      });
    });
  }

  // Dynamiczny formularz zależny od celu. detection → dotychczasowe karty RF-DETR;
  // classifier → atrybut + klasa źródłowa + podgląd etykiet + warianty timm + HP.
  function renderTargetForm() {
    const host = byId('ml-studio-train-form');
    if (!host) return;
    if (cfg.target === 'classifier') {
      host.innerHTML = classifierFormHtml();
      bindClassifierForm();
    } else if (cfg.target === 'ocr') {
      host.innerHTML = ocrFormHtml();
      bindOcrForm();
    } else {
      host.innerHTML = detectionFormHtml();
      bindDetectionForm();
    }
  }

  function detectionFormHtml() {
    const variantCards = RECOG_VARIANTS.map((v) => `
      <button type="button" class="ml-studio-ft-axis-card${cfg.variant === v.id ? ' selected' : ''}"
              data-variant="${escapeAttr(v.id)}" aria-pressed="${cfg.variant === v.id}">
        <div class="ml-studio-ft-axis-name">${escapeHtml(v.name)}</div>
        <p class="ml-studio-ft-axis-desc">${trh(v.descKey)}</p>
      </button>`).join('');
    const hpInputs = RECOG_HP.map((h) => `
      <div class="ml-studio-ft-hp-field">
        <tf-input type="number" label="${escapeAttr(hpLabel(h))}" id="ml-studio-recog-hp-${escapeAttr(h.key)}"
                  value="${escapeAttr(String(cfg.hyperparams[h.key]))}" min="${escapeAttr(String(h.min))}" step="${escapeAttr(h.step)}"></tf-input>
      </div>`).join('');
    return `
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('image')} ${trh('train.rfdetr_variant')}</div>
        <div class="ml-studio-ft-axis-grid" id="ml-studio-recog-variants">${variantCards}</div>
      </section>
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('tune')} ${trh('hp.title')}</div>
        <div class="ml-studio-ft-hp-grid">${hpInputs}</div>
        <p class="ml-studio-ft-hp-hint">${trh('train.resolution_hint')}</p>
      </section>`;
  }

  function bindDetectionForm() {
    byId('ml-studio-recog-variants')?.querySelectorAll('.ml-studio-ft-axis-card').forEach((card) => {
      card.addEventListener('click', () => {
        cfg.variant = card.getAttribute('data-variant');
        panel.querySelectorAll('#ml-studio-recog-variants .ml-studio-ft-axis-card').forEach((c) => {
          const on = c === card;
          c.classList.toggle('selected', on);
          c.setAttribute('aria-pressed', String(on));
        });
      });
    });
    for (const h of RECOG_HP) {
      byId('ml-studio-recog-hp-' + h.key)?.addEventListener('input', (e) => {
        const v = Number(e.target.value);
        if (Number.isFinite(v)) cfg.hyperparams[h.key] = v;
      });
    }
  }

  function classifierFormHtml() {
    const variantCards = CLF_VARIANTS.map((v) => `
      <button type="button" class="ml-studio-ft-axis-card${cfg.clfVariant === v.id ? ' selected' : ''}"
              data-variant="${escapeAttr(v.id)}" aria-pressed="${cfg.clfVariant === v.id}">
        <div class="ml-studio-ft-axis-name">${escapeHtml(v.name)}</div>
        <p class="ml-studio-ft-axis-desc">${trh(v.descKey)}</p>
      </button>`).join('');
    const hpInputs = CLF_HP.map((h) => `
      <div class="ml-studio-ft-hp-field">
        <tf-input type="number" label="${escapeAttr(hpLabel(h))}" id="ml-studio-clf-hp-${escapeAttr(h.key)}"
                  value="${escapeAttr(String(cfg.clfHyperparams[h.key]))}" min="${escapeAttr(String(h.min))}" step="${escapeAttr(h.step)}"></tf-input>
      </div>`).join('');
    return `
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('model')} ${trh('train.clf_attr_title')}</div>
        <tf-select id="ml-studio-train-attr" label="${trh('train.attribute')}"></tf-select>
        <tf-select id="ml-studio-train-source-class" label="${trh('train.source_class')}" style="margin-top:8px"></tf-select>
        <div id="ml-studio-train-labels" class="ml-studio-data-origin-text" style="margin-top:8px"></div>
      </section>
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('image')} ${trh('train.clf_variant')}</div>
        <div class="ml-studio-ft-axis-grid" id="ml-studio-clf-variants">${variantCards}</div>
      </section>
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('tune')} ${trh('hp.title')}</div>
        <div class="ml-studio-ft-hp-grid">${hpInputs}</div>
        <div class="ml-studio-schema-toggle-row" style="margin-top:10px">
          <tf-toggle id="ml-studio-clf-freeze"${cfg.clfHyperparams.freezeBackbone ? ' checked' : ''}></tf-toggle>
          <span>${tr('train.freeze_backbone')}</span>
        </div>
      </section>`;
  }

  function ocrFormHtml() {
    const hpInputs = OCR_HP.map((h) => `
      <div class="ml-studio-ft-hp-field">
        <tf-input type="number" label="${escapeAttr(hpLabel(h))}" id="ml-studio-ocr-hp-${escapeAttr(h.key)}"
                  value="${escapeAttr(String(cfg.ocrHyperparams[h.key]))}" min="${escapeAttr(String(h.min))}" step="${escapeAttr(h.step)}"></tf-input>
      </div>`).join('');
    return `
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('search')} ${trh('train.ocr_attr_title')}
          <span class="ml-studio-data-hint">${trh('train.ocr_attr_hint')}</span>
        </div>
        <tf-select id="ml-studio-ocr-attr" label="${trh('train.attribute')}"></tf-select>
        <tf-select id="ml-studio-ocr-source-class" label="${trh('train.source_class')}" style="margin-top:8px"></tf-select>
        <div id="ml-studio-ocr-labels" class="ml-studio-data-origin-text" style="margin-top:8px"></div>
      </section>
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('tune')} ${trh('hp.title')}</div>
        <div class="ml-studio-ft-hp-grid">${hpInputs}</div>
        <p class="ml-studio-ft-hp-hint">${trh('train.ocr_hint')}</p>
      </section>`;
  }

  function ocrTargets() {
    return trainTargets.filter((t) => t.task === 'ocr');
  }

  function bindOcrForm() {
    const attrs = ocrTargets();
    if (!attrs.length) return;
    let current = attrs.find((t) => t.attribute === cfg.ocrAttribute) || attrs[0];
    cfg.ocrAttribute = current.attribute;

    const attrSel = byId('ml-studio-ocr-attr');
    const attrOpts = attrs.map((t) => ({ value: t.attribute, label: t.attribute }));
    if (attrSel?.setOptions) attrSel.setOptions(attrOpts, cfg.ocrAttribute);

    const syncSource = () => {
      current = attrs.find((t) => t.attribute === cfg.ocrAttribute) || attrs[0];
      const srcSel = byId('ml-studio-ocr-source-class');
      const srcOpts = [{ value: '', label: tr('train.all_classes') }, ...(current.sourceClasses || []).map((c) => ({ value: c, label: c }))];
      // Domyślnie pierwsza klasa niosąca ten atrybut: OCR ma sens dla KONKRETNEJ
      // tablicy, a nie dla wycinków wszystkich klas naraz.
      if (!srcOpts.some((o) => o.value === cfg.ocrSourceClass)) {
        cfg.ocrSourceClass = (current.sourceClasses || [])[0] || '';
      }
      if (srcSel?.setOptions) srcSel.setOptions(srcOpts, cfg.ocrSourceClass);
      const info = byId('ml-studio-ocr-labels');
      if (info) {
        info.innerHTML = tr('train.ocr_labels_info', {
          attr: escapeHtml(cfg.ocrAttribute),
          cls: escapeHtml(cfg.ocrSourceClass || tr('train.all_classes_of')),
        });
      }
    };

    attrSel?.addEventListener('change', (e) => {
      cfg.ocrAttribute = e.detail?.value || attrSel.value || '';
      syncSource();
    });
    byId('ml-studio-ocr-source-class')?.addEventListener('change', (e) => {
      cfg.ocrSourceClass = e.detail?.value ?? byId('ml-studio-ocr-source-class').value ?? '';
      syncSource();
    });
    for (const h of OCR_HP) {
      byId('ml-studio-ocr-hp-' + h.key)?.addEventListener('input', (e) => {
        const v = Number(e.target.value);
        if (Number.isFinite(v)) cfg.ocrHyperparams[h.key] = v;
      });
    }
    syncSource();
  }

  function clfTargets() {
    return trainTargets.filter((t) => t.task === 'classifier');
  }

  function bindClassifierForm() {
    const attrs = clfTargets();
    if (!attrs.length) return;
    // Utrzymaj wybór atrybutu w granicach dostępnych celów.
    let current = attrs.find((t) => t.attribute === cfg.attribute) || attrs[0];
    cfg.attribute = current.attribute;

    const attrSel = byId('ml-studio-train-attr');
    const attrOpts = attrs.map((t) => ({ value: t.attribute, label: t.attribute }));
    if (attrSel?.setOptions) attrSel.setOptions(attrOpts, cfg.attribute);
    else if (attrSel) attrSel.innerHTML = attrOpts.map((o) => `<option value="${escapeAttr(o.value)}"${o.value === cfg.attribute ? ' selected' : ''}>${escapeHtml(o.label)}</option>`).join('');

    const syncSourceAndLabels = () => {
      current = attrs.find((t) => t.attribute === cfg.attribute) || attrs[0];
      const srcSel = byId('ml-studio-train-source-class');
      // Opcja "Wszystkie klasy" (wartość "") na górze i domyślnie wybrana - serwis
      // traktuje pusty sourceClass jako dowolną kategorię i trenuje na cropach ze
      // wszystkich klas mających dany atrybut.
      const srcOpts = [{ value: '', label: tr('train.all_classes') }, ...(current.sourceClasses || []).map((c) => ({ value: c, label: c }))];
      if (!srcOpts.some((o) => o.value === cfg.sourceClass)) cfg.sourceClass = '';
      if (srcSel?.setOptions) srcSel.setOptions(srcOpts, cfg.sourceClass);
      else if (srcSel) srcSel.innerHTML = srcOpts.map((o) => `<option value="${escapeAttr(o.value)}"${o.value === cfg.sourceClass ? ' selected' : ''}>${escapeHtml(o.label)}</option>`).join('');
      renderClfLabels(current);
    };

    attrSel?.addEventListener('change', (e) => {
      cfg.attribute = e.detail?.value || attrSel.value || '';
      syncSourceAndLabels();
    });
    byId('ml-studio-train-source-class')?.addEventListener('change', (e) => {
      cfg.sourceClass = e.detail?.value || byId('ml-studio-train-source-class').value || '';
    });
    syncSourceAndLabels();

    byId('ml-studio-clf-variants')?.querySelectorAll('.ml-studio-ft-axis-card').forEach((card) => {
      card.addEventListener('click', () => {
        cfg.clfVariant = card.getAttribute('data-variant');
        panel.querySelectorAll('#ml-studio-clf-variants .ml-studio-ft-axis-card').forEach((c) => {
          const on = c === card;
          c.classList.toggle('selected', on);
          c.setAttribute('aria-pressed', String(on));
        });
      });
    });
    for (const h of CLF_HP) {
      byId('ml-studio-clf-hp-' + h.key)?.addEventListener('input', (e) => {
        const v = Number(e.target.value);
        if (Number.isFinite(v)) cfg.clfHyperparams[h.key] = v;
      });
    }
    byId('ml-studio-clf-freeze')?.addEventListener('change', (e) => {
      cfg.clfHyperparams.freezeBackbone = !!e.detail?.checked;
    });
  }

  // Podgląd etykiet klasyfikatora: liczba klas + wartości; jeśli profil datasetu
  // zawiera liczności per wartość - dokładamy je w nawiasie.
  function renderClfLabels(target) {
    const box = byId('ml-studio-train-labels');
    if (!box || !target) return;
    const values = target.values || [];
    const counts = attrCountsFromProfile(cfg.datasetId, target.attribute);
    const parts = values.map((v) => {
      const n = counts ? counts[v] : null;
      return n != null ? `${escapeHtml(v)} (${n})` : escapeHtml(v);
    });
    box.innerHTML = values.length
      ? `${sprite('info')} ${tr('train.classes_list', { count: values.length, list: parts.join(' / ') })}`
      : '';
  }

  // Liczności wartości atrybutu z profilu datasetu (gdy backend je udostępnia w
  // profileJson jako attributes[nazwa] = { wartość: liczba }). Brak → null.
  function attrCountsFromProfile(dsId, attribute) {
    const d = datasetList.find((x) => (x.datasetId) === dsId);
    if (!d) return null;
    let prof = d.profileJson;
    try { prof = typeof prof === 'string' ? JSON.parse(prof) : prof; } catch (_) { return null; }
    const c = prof && prof.attributes && prof.attributes[attribute];
    return c && typeof c === 'object' ? c : null;
  }

  // Lista datasetów COCO do selecta.
  (async () => {
    try {
      const list = (await listDatasets(pid)).filter((d) => (d.kind || '') === 'coco_path' || (d.kind || '') === 'coco');
      datasetList = list;
      const sel = byId('ml-studio-recog-dataset');
      if (sel) {
        sel.innerHTML = list.map((d) => `<option value="${escapeAttr(d.datasetId)}">${trh('train.dataset_option', { name: d.name, count: d.rowCount ?? 0 })}</option>`).join('');
        if (list.length) {
          cfg.datasetId = cfg.datasetId || (list[0].datasetId);
          sel.value = cfg.datasetId;
          showRecogClasses(list, cfg.datasetId);
        }
      }
      sel?.addEventListener('change', (e) => {
        cfg.datasetId = e.detail?.value || sel.value;
        showRecogClasses(list, cfg.datasetId);
        if (cfg.target === 'classifier') renderClfLabels(clfTargets().find((t) => t.attribute === cfg.attribute));
      });
    } catch (_) { /* brak datasetów - select pusty */ }
  })();

  function showRecogClasses(list, dsId) {
    const d = list.find((x) => (x.datasetId) === dsId);
    const box = byId('ml-studio-recog-classes');
    if (!box || !d) return;
    let prof = d.profileJson;
    try { prof = typeof prof === 'string' ? JSON.parse(prof) : prof; } catch (_) { prof = null; }
    const classes = (prof && prof.classes) || [];
    const splits = (prof && prof.splits) || [];
    box.innerHTML = classes.length
      ? `${sprite('info')} ${tr('train.classes_splits', { count: classes.length, list: classes.map(escapeHtml).join(', '), splits: splits.map(escapeHtml).join('/') })}`
      : '';
  }

  // Lista węzłów mesh do wyboru miejsca treningu (lokalnie / Node B).
  (async () => {
    const nodeSel = byId('ml-studio-recog-node');
    if (!nodeSel) return;
    const opts = [{ value: '', label: tr('train.node_local') }];
    try {
      const nodes = nodeOptions(await ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }));
      opts.push(...nodes.map((o) => ({ value: o.value, label: tr('train.node_remote', { name: o.label }) })));
    } catch (_) { /* brak mesh - tylko lokalnie */ }
    if (typeof nodeSel.setOptions === 'function') nodeSel.setOptions(opts, '');
    else nodeSel.innerHTML = opts.map((o) => `<option value="${escapeAttr(o.value)}">${escapeHtml(o.label)}</option>`).join('');
    nodeSel.addEventListener('change', (e) => { cfg.targetNodeId = e.detail?.value || nodeSel.value || ''; });
  })();

  // Wyprowadź cele ze schematu projektu + kategorii COCO datasetu.
  (async () => {
    let schema = {};
    let cocoCategories = [];
    try {
      const resp = await ApiBinary.one('mlStudioSchemaGetRequest', { projectId: pid });
      schema = JSON.parse(resp.schemaJson ?? '{}');
    } catch (_) { schema = {}; }
    try {
      const first = (await listDatasets(pid)).find((d) => (d.kind || '') === 'coco_path');
      if (first) {
        const imgResp = await ApiBinary.one('mlStudioRecogImagesListRequest', { datasetId: first.datasetId });
        cocoCategories = JSON.parse(imgResp.categoriesJson ?? '[]');
      }
    } catch (_) { cocoCategories = []; }
    trainTargets = deriveTrainTargets(schema, cocoCategories);
    // Jeśli zapamiętany cel nie ma już pokrycia, wróć do detekcji.
    if (cfg.target === 'classifier' && !trainTargets.some((t) => t.task === 'classifier')) cfg.target = 'detection';
    if (cfg.target === 'ocr' && !trainTargets.some((t) => t.task === 'ocr')) cfg.target = 'detection';
    renderTargetSeg();
    renderTargetForm();
  })();

  // Wstępny render (do wczytania schematu - tylko detekcja).
  renderTargetSeg();
  renderTargetForm();

  byId('ml-studio-recog-run')?.addEventListener('click', async () => {
    if (!cfg.datasetId) { toast(tr('train.coco_required'), 'error'); return; }
    const btn = byId('ml-studio-recog-run');
    btn?.setAttribute('disabled', '');
    try {
      let runId;
      let liveOpts = liveOptsForKind('detection', selectTab);
      if (cfg.target === 'classifier') {
        const target = clfTargets().find((t) => t.attribute === cfg.attribute);
        if (!target) throw new Error(tr('train.clf_attr_required'));
        const resp = await ApiBinary.one('mlStudioClassifierTrainStartRequest', {
          projectId: pid,
          datasetId: cfg.datasetId,
          attribute: cfg.attribute,
          sourceClass: cfg.sourceClass,
          variant: cfg.clfVariant,
          values: target.values || [],
          hyperparams: {
            epochs: cfg.clfHyperparams.epochs,
            batchSize: cfg.clfHyperparams.batchSize,
            learningRate: cfg.clfHyperparams.learningRate,
            imageSize: cfg.clfHyperparams.imageSize,
            freezeBackbone: cfg.clfHyperparams.freezeBackbone,
          },
          targetNodeId: cfg.targetNodeId || '',
        });
        runId = resp.runId;
        liveOpts = liveOptsForKind('classifier', selectTab);
      } else if (cfg.target === 'ocr') {
        if (!cfg.ocrAttribute) throw new Error(tr('train.ocr_attr_required'));
        const resp = await ApiBinary.one('mlStudioOcrTrainStartRequest', {
          projectId: pid,
          datasetId: cfg.datasetId,
          attribute: cfg.ocrAttribute,
          sourceClass: cfg.ocrSourceClass,
          hyperparams: {
            epochs: cfg.ocrHyperparams.epochs,
            batchSize: cfg.ocrHyperparams.batchSize,
            learningRate: cfg.ocrHyperparams.learningRate,
            syntheticPerEpoch: cfg.ocrHyperparams.syntheticPerEpoch,
            realRepeat: cfg.ocrHyperparams.realRepeat,
          },
          targetNodeId: cfg.targetNodeId || '',
        });
        runId = resp.runId;
        liveOpts = liveOptsForKind('ocr', selectTab);
      } else {
        const resp = await ApiBinary.one('mlStudioRecogTrainStartRequest', {
          projectId: pid,
          datasetId: cfg.datasetId,
          variant: cfg.variant,
          targetNodeId: cfg.targetNodeId || '',
          hyperparams: {
            epochs: cfg.hyperparams.epochs,
            batchSize: cfg.hyperparams.batchSize,
            gradAccum: cfg.hyperparams.gradAccum,
            learningRate: cfg.hyperparams.learningRate,
            resolution: cfg.hyperparams.resolution,
            earlyStopping: cfg.earlyStopping,
          },
        });
        runId = resp.runId;
      }
      if (!runId) throw new Error(tr('train.no_run_id'));
      const setup = byId('ml-studio-recog-setup');
      if (setup) setup.hidden = true;
      startRecogLive(byId('ml-studio-recog-live'), runId, liveOpts);
    } catch (err) {
      btn?.removeAttribute('disabled');
      toast(tr('train.start_failed', { error: mlProblem(err) }), 'error', 9000);
    }
  });
}

// Widok LIVE treningu detekcji + polling (reużywa ftPollTimer/stopFtPolling).
// Wczytuje plik obrazu i zmniejsza do maxDim (dłuższy bok) na canvasie, zwraca
// JPEG base64. Detekcja działa w niskiej rozdzielczości, więc nie ma sensu słać
// pełnego zdjęcia z aparatu (i tak przekroczyłoby limit ramki WS).
function downscaleImageToB64(file, maxDim) {
  return new Promise((resolve, reject) => {
    const url = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => {
      URL.revokeObjectURL(url);
      const scale = Math.min(1, maxDim / Math.max(img.width, img.height || 1));
      const w = Math.max(1, Math.round(img.width * scale));
      const h = Math.max(1, Math.round(img.height * scale));
      const canvas = document.createElement('canvas');
      canvas.width = w;
      canvas.height = h;
      canvas.getContext('2d').drawImage(img, 0, 0, w, h);
      const dataUrl = canvas.toDataURL('image/jpeg', 0.85);
      resolve({ b64: dataUrl.split(',')[1] || '', mime: 'image/jpeg' });
    };
    img.onerror = () => { URL.revokeObjectURL(url); reject(new Error(tr('detect.image_load_failed'))); };
    img.src = url;
  });
}

// Formatuje liczbę bajtów do czytelnej jednostki (B/KB/MB/GB).
function fmtBytes(n) {
  const b = Number(n) || 0;
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
  if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(1)} MB`;
  return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

// Prędkość transferu (bajty/s) → czytelne /s.
function fmtRate(bps) {
  const r = Number(bps) || 0;
  return r > 0 ? `${fmtBytes(r)}/s` : '-';
}

// Czas trwania w sekundach → mm:ss (poniżej godziny) lub hh:mm:ss (powyżej).
// Używane do „czasu trwania" (elapsed_s) w widoku LIVE.
function fmtDuration(seconds) {
  const s = Math.max(0, Math.floor(Number(seconds) || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  const pad = (n) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(sec)}` : `${pad(m)}:${pad(sec)}`;
}

// Szacowany czas do końca w sekundach → przyjazny opis („~12 min", „~45 s",
// „~1 h 5 min"). Zwraca '-' dla braku/wartości niedodatnich.
function fmtEta(seconds) {
  const s = Number(seconds);
  if (!Number.isFinite(s) || s <= 0) return '-';
  if (s < 90) return `~${Math.round(s)} s`;
  const totalMin = Math.round(s / 60);
  if (totalMin < 60) return `~${totalMin} min`;
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  return m > 0 ? `~${h} h ${m} min` : `~${h} h`;
}

// Pamięć GPU w MB → gigabajty z polskim przecinkiem („6,9 GB"). Poniżej 1 GB
// pokazuje pełne MB, żeby drobne joby nie wyświetlały „0,0 GB".
function fmtGb(mb) {
  const m = Number(mb);
  if (!Number.isFinite(m) || m <= 0) return '-';
  if (m < 1024) return `${Math.round(m)} MB`;
  return `${(m / 1024).toLocaleString(I18n.getLanguage(), { minimumFractionDigits: 1, maximumFractionDigits: 1 })} GB`;
}

// Etykiety etapów treningu (pole `stage` z backendu). Nieznany slug pokazujemy
// dosłownie, żeby nie ukrywać realnego stanu przekazanego przez Core.
const STAGE_LABEL_KEY = {
  init: 'stage.init',
  loading: 'stage.loading',
  warmup: 'stage.warmup',
  training: 'stage.training',
  validating: 'stage.validating',
  saving: 'stage.saving',
  exporting: 'stage.exporting',
  finalizing: 'stage.finalizing',
};

function stageLabel(stage) {
  const s = String(stage || '').toLowerCase();
  if (!s) return '';
  return STAGE_LABEL_KEY[s] ? tr(STAGE_LABEL_KEY[s]) : stage;
}

function startRecogLive(host, runId, { selectTab, metricLabel = 'mAP@50', statusRequest = 'mlStudioRecogTrainStatusRequest', liveTitle = '', metricKey = '', extraMetrics = [], cancellable = true } = {}) {
  if (!host) return;
  stopFtPolling();
  // Klasyfikator raportuje przez generyczny status (curve:[{epoch,metricName,value}])
  // i inną metrykę główną (macro-F1); detekcja zostaje przy mAP@50 + train loss.
  const isGeneric = statusRequest !== 'mlStudioRecogTrainStatusRequest';
  const headTitle = liveTitle || tr(isGeneric ? 'train.live_classifier' : 'train.live_detection');
  host.innerHTML = `
    <section class="ml-studio-data-card ml-studio-ft-live">
      <div class="ml-studio-data-head">${sprite('cpu')} ${escapeHtml(headTitle)}
        <span class="ml-studio-ft-status" id="ml-studio-recog-badge"><tf-badge tone="warning" value="${trh('train.badge_running')}"></tf-badge></span>
        <span class="tf-toolbar-spacer"></span>
        ${cancellable ? `<tf-button variant="danger" icon="close" id="ml-studio-recog-cancel">${trh('train.cancel')}</tf-button>` : ''}
      </div>
      <div class="ml-studio-ft-progress">
        <div class="ml-studio-ft-progress-meta" id="ml-studio-recog-meta">${trh('train.epoch_n', { epoch: 0 })}</div>
        <tf-progress-bar id="ml-studio-recog-bar" value="0" tone="accent"></tf-progress-bar>
        <div class="ml-studio-live-info" id="ml-studio-recog-info" hidden></div>
      </div>
      <div class="ml-studio-ft-kpi-grid" id="ml-studio-recog-kpi"></div>
      <div class="ml-studio-ft-chart-wrap">
        <div class="ml-studio-ft-chart-head">
          <span class="ml-studio-ft-chart-title">${trh('train.curve_title', { metric: metricLabel })}</span>
          <span class="ml-studio-ft-chart-legend">
            <span class="lg"><span class="sw train"></span>${trh('train.loss_train')}</span>
            <span class="lg"><span class="sw eval"></span>${escapeHtml(metricLabel)}</span>
          </span>
        </div>
        <div id="ml-studio-recog-chart"></div>
      </div>
      <div class="ml-studio-ft-done" id="ml-studio-recog-done" hidden></div>
    </section>
  `;

  // Stan do samodzielnego liczenia ETA, gdy backend nie poda `eta_s`: mierzymy
  // realny czas między zmianami epoki (delta czasu / delta epok) i wygładzamy,
  // po czym mnożymy przez liczbę pozostałych epok. `liveStartedAt` służy jako
  // zapasowe źródło „czasu trwania", gdy brak `elapsed_s`.
  const liveStartedAt = Date.now();
  const etaTracker = { lastEpoch: -1, lastTime: 0, secPerEpoch: 0 };

  const renderStatus = (st) => {
    const status = String(st.status || 'running');
    // Faza transferu datasetu przez mesh (trening na zdalnym węźle B): pasek
    // postępu z prędkością B/s. Błąd dopiero przy stallu (po stronie Core).
    if (status === 'syncing') {
      const syncPhase = String(st.syncPhase ?? 'syncing');
      const sent = Number(st.syncBytesSent ?? 0);
      const tot = Number(st.syncBytesTotal ?? 0);
      const rate = Number(st.syncRateBps ?? 0);
      const pct = tot > 0 ? Math.max(0, Math.min(100, Math.round((sent / tot) * 100))) : 0;
      const phaseLabel = escapeHtml(tr(syncPhase === 'zipping' ? 'train.sync_zipping'
        : syncPhase === 'starting' ? 'train.sync_starting'
        : 'train.sync_transfer'));
      const meta = byId('ml-studio-recog-meta');
      const bar = byId('ml-studio-recog-bar');
      if (meta) {
        meta.innerHTML = syncPhase === 'syncing'
          ? `${phaseLabel} · ${fmtBytes(sent)} / ${fmtBytes(tot)} · ${pct}% · ${fmtRate(rate)}`
          : `<tf-spinner size="sm"></tf-spinner> ${phaseLabel}`;
      }
      if (bar) bar.setAttribute('value', String(pct));
      const kpi = byId('ml-studio-recog-kpi');
      if (kpi) {
        kpi.innerHTML = `
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_sent')}</div><div class="val">${fmtBytes(sent)}</div></div>
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_size')}</div><div class="val">${fmtBytes(tot)}</div></div>
          <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_speed')}</div><div class="val">${fmtRate(rate)}</div></div>
        `;
      }
      const chart = byId('ml-studio-recog-chart');
      if (chart) chart.innerHTML = `<div class="ml-studio-ft-sync-note">${sprite('cloud')} ${trh('train.sync_note')}</div>`;
      const badge = byId('ml-studio-recog-badge');
      if (badge) badge.innerHTML = `<tf-badge tone="info" value="${trh('status.syncing')}"></tf-badge>`;
      return;
    }
    const epoch = Number(st.epoch ?? 0);
    const total = Number(st.totalEpochs ?? 0);
    // Znormalizuj krzywą do wspólnego kształtu {epoch, loss, metric}. Detekcja ma
    // pola per-punkt (trainLoss/map50); generyczny status ma [{epoch,metricName,value}]
    // - punkty z metricName zawierającym „loss" idą na oś strat, reszta na metrykę.
    const rawCurve = Array.isArray(st.curve) ? st.curve : [];
    let curve;
    let loss;
    let metricVal;
    // Ostatnia wartość każdej metryki po nazwie - dla dodatkowych kafli KPI toru
    // (np. OCR raportuje exact-match osobno na realnych i syntetycznych wierszach).
    const lastByName = new Map();
    if (isGeneric) {
      const byEpoch = new Map();
      for (const c of rawCurve) {
        const metricName = String(c.metricName ?? '').toLowerCase();
        if (metricName) lastByName.set(metricName, Number(c.value));
        const e = Number(c.epoch ?? 0);
        if (!byEpoch.has(e)) byEpoch.set(e, { epoch: e, trainLoss: undefined, map50: undefined });
        const slot = byEpoch.get(e);
        const name = String(c.metricName ?? '').toLowerCase();
        const val = Number(c.value);
        if (name.includes('loss')) slot.trainLoss = val;
        // Tor może raportować kilka metryk poza stratą (OCR: exact-match na
        // realnych i na syntetycznych wierszach). `metricKey` wskazuje TĘ, która
        // jest metryką główną - bez tego na krzywej lądowałaby przypadkowa
        // (ostatnia w kolejności zapisu).
        else if (metricKey) { if (name === metricKey.toLowerCase()) slot.map50 = val; }
        else slot.map50 = val;
      }
      curve = [...byEpoch.values()].sort((a, b) => a.epoch - b.epoch);
      const last = curve[curve.length - 1];
      loss = last?.trainLoss;
      metricVal = last?.map50;
    } else {
      curve = rawCurve;
      loss = st.trainLoss;
      metricVal = st.map50;
    }
    const meta = byId('ml-studio-recog-meta');
    const bar = byId('ml-studio-recog-bar');
    if (total > 0) {
      const pct = Math.max(0, Math.min(100, Math.round((epoch / total) * 100)));
      if (meta) meta.textContent = tr('train.epoch_of', { epoch, total, pct });
      if (bar) bar.setAttribute('value', String(pct));
    } else if (meta) {
      meta.innerHTML = `<tf-spinner size="sm"></tf-spinner> ${trh('train.running_epoch', { epoch })}`;
    }

    // Nowe pola statusu (backend doda; toleruj brak): etap, czas trwania, ETA i
    // pamięć GPU joba. ETA bierzemy z `eta_s`, a gdy go nie ma - liczymy sami z
    // tempa zmian epoki mierzonego między pollami.
    const stage = stageLabel(st.stage);
    const elapsedS = Number(st.elapsedS);
    const gpuMemMb = Number(st.gpuMemMb);
    let etaS = Number(st.etaS);
    if (epoch !== etaTracker.lastEpoch) {
      const now = Date.now();
      if (etaTracker.lastEpoch >= 0 && epoch > etaTracker.lastEpoch) {
        const perEpoch = ((now - etaTracker.lastTime) / 1000) / (epoch - etaTracker.lastEpoch);
        etaTracker.secPerEpoch = etaTracker.secPerEpoch > 0
          ? etaTracker.secPerEpoch * 0.6 + perEpoch * 0.4
          : perEpoch;
      }
      etaTracker.lastEpoch = epoch;
      etaTracker.lastTime = now;
    }
    if ((!Number.isFinite(etaS) || etaS <= 0) && etaTracker.secPerEpoch > 0 && total > 0) {
      etaS = etaTracker.secPerEpoch * Math.max(0, total - epoch);
    }
    const elapsedShown = Number.isFinite(elapsedS) && elapsedS > 0
      ? elapsedS
      : Math.floor((Date.now() - liveStartedAt) / 1000);
    const info = byId('ml-studio-recog-info');
    if (info) {
      const items = [];
      if (stage) items.push({ ico: 'zap', lbl: tr('train.info_stage'), val: stage });
      if (total > 0) items.push({ ico: 'clock', lbl: tr('train.kpi_epoch'), val: `${epoch} / ${total}` });
      items.push({ ico: 'clock', lbl: tr('train.info_time'), val: fmtDuration(elapsedShown) });
      items.push({ ico: 'clock', lbl: 'ETA', val: fmtEta(etaS) });
      if (Number.isFinite(gpuMemMb) && gpuMemMb > 0) {
        items.push({ ico: 'cpu', lbl: 'VRAM', val: fmtGb(gpuMemMb) });
      }
      info.hidden = false;
      info.innerHTML = items.map((it) => `
        <span class="ml-studio-live-info-item">${sprite(it.ico)}
          <span class="ml-studio-live-info-lbl">${escapeHtml(it.lbl)}</span>
          <span class="ml-studio-live-info-val">${escapeHtml(it.val)}</span>
        </span>`).join('');
    }
    const kpi = byId('ml-studio-recog-kpi');
    if (kpi) {
      const extra = extraMetrics.map((m) => {
        const v = lastByName.get(String(m.key).toLowerCase());
        return `<div class="ml-studio-ft-kpi"><div class="lbl">${escapeHtml(m.label)}</div><div class="val">${Number.isFinite(v) ? Number(v).toFixed(4) : '-'}</div></div>`;
      }).join('');
      kpi.innerHTML = `
        <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.loss_train')}</div><div class="val">${loss != null ? Number(loss).toFixed(4) : '-'}</div></div>
        <div class="ml-studio-ft-kpi"><div class="lbl">${escapeHtml(metricLabel)}</div><div class="val">${metricVal != null ? Number(metricVal).toFixed(4) : '-'}</div></div>
        ${extra}
        <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_epoch')}</div><div class="val">${epoch}${total > 0 ? ' / ' + total : ''}</div></div>
      `;
    }
    const chart = byId('ml-studio-recog-chart');
    if (chart) chart.innerHTML = renderRecogChart(curve);
    const badge = byId('ml-studio-recog-badge');
    if (badge) {
      if (status === 'succeeded') badge.innerHTML = `<tf-badge tone="success" value="${trh('train.badge_finished')}"></tf-badge>`;
      else if (status === 'failed') badge.innerHTML = `<tf-badge tone="danger" value="${trh('status.error')}"></tf-badge>`;
      else if (status === 'cancelled') badge.innerHTML = `<tf-badge tone="neutral" value="${trh('status.cancelled')}"></tf-badge>`;
      else if (status === 'cancelling') badge.innerHTML = `<tf-badge tone="warning" value="${trh('train.badge_cancelling')}"></tf-badge>`;
      else badge.innerHTML = `<tf-badge tone="warning" value="${trh('train.badge_running')}"></tf-badge>`;
    }
    // Job domknięty → nie ma czego anulować.
    const cancelBtn = byId('ml-studio-recog-cancel');
    if (cancelBtn && ['succeeded', 'failed', 'cancelled'].includes(status)) cancelBtn.hidden = true;
    if (status === 'cancelled') {
      stopFtPolling();
      const done = byId('ml-studio-recog-done');
      if (done) {
        done.hidden = false;
        done.innerHTML = `<div class="ml-studio-ft-done-msg">${sprite('close')} ${trh('train.cancelled_message')}</div>`;
      }
    }
    if (status === 'succeeded') {
      stopFtPolling();
      const done = byId('ml-studio-recog-done');
      if (done) {
        done.hidden = false;
        done.innerHTML = `<div class="ml-studio-ft-done-msg">${sprite('check')} ${trh('train.done_message')}</div>
          <tf-button variant="outline" icon="layers" id="ml-studio-recog-goto-models">${trh('train.goto_models')}</tf-button>`;
        byId('ml-studio-recog-goto-models')?.addEventListener('click', () => selectTab && selectTab('Modele'));
      }
      toast(tr(isGeneric ? 'train.finished_classifier' : 'train.finished_detection'), 'success');
    } else if (status === 'failed') {
      stopFtPolling();
      toast(tr('train.failed', { error: mlProblem(st.error) }), 'error', 9000);
      const done = byId('ml-studio-recog-done');
      if (done) { done.hidden = false; done.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${escapeHtml(mlProblem(st.error, tr('train.failed_generic')))}</div>`; }
    }
  };

  byId('ml-studio-recog-cancel')?.addEventListener('click', async () => {
    const btn = byId('ml-studio-recog-cancel');
    if (!(await confirmDialog({
      title: tr('train.cancel_title'),
      lead: tr('train.cancel_lead'),
      consequences: [tr('train.cancel_c1'), tr('train.cancel_c2'), tr('train.cancel_c3')],
      confirmLabel: tr('train.cancel'),
      cancelLabel: tr('train.cancel_keep'),
      variant: 'danger',
    }))) return;
    btn?.setAttribute('disabled', '');
    try {
      const resp = await ApiBinary.one('mlStudioTrainCancelRequest', { runId });
      if (resp.cancelled === false) {
        toast(tr('train.already_finished'), 'info');
      } else {
        toast(tr('train.cancel_requested'), 'success');
        const badge = byId('ml-studio-recog-badge');
        if (badge) badge.innerHTML = `<tf-badge tone="warning" value="${trh('train.badge_cancelling')}"></tf-badge>`;
      }
    } catch (err) {
      btn?.removeAttribute('disabled');
      toast(tr('train.cancel_failed', { error: mlProblem(err) }), 'error', 9000);
    }
  });

  const poll = async () => {
    try {
      const st = await ApiBinary.one(statusRequest, { runId });
      renderStatus(st);
    } catch (err) {
      stopFtPolling();
      toast(tr('train.poll_failed', { error: mlProblem(err) }), 'error');
    }
  };
  poll();
  ftPollTimer = setInterval(poll, 2500);
}

// Krzywa detekcji: oś X = epoka, lewa seria = train loss, prawa = mAP@50.
// Obie serie skalowane niezależnie do własnego min/max (różne jednostki).
function renderRecogChart(curve) {
  const points = (curve || [])
    .map((c) => ({ epoch: Number(c.epoch ?? 0), loss: c.trainLoss, map: c.map50 }))
    .filter((c) => Number.isFinite(c.epoch));
  if (points.length < 2) {
    return `<div class="ml-studio-ft-chart-empty">${trh('train.curve_empty_epochs')}</div>`;
  }
  const W = 600, H = 220, padX = 8, padY = 12;
  const epochs = points.map((p) => p.epoch);
  const minE = Math.min(...epochs), maxE = Math.max(...epochs);
  const spanE = maxE - minE || 1;
  const x = (e) => padX + ((e - minE) / spanE) * (W - 2 * padX);
  const scale = (vals) => {
    const fin = vals.filter(Number.isFinite);
    const lo = fin.length ? Math.min(...fin) : 0;
    const hi = fin.length ? Math.max(...fin) : 1;
    const span = hi - lo || 1;
    return (v) => padY + (1 - (v - lo) / span) * (H - 2 * padY);
  };
  const yLoss = scale(points.map((p) => p.loss));
  const yMap = scale(points.map((p) => p.map));
  const pathFor = (sel, yf) => {
    const segs = []; let started = false;
    for (const p of points) {
      const v = sel(p);
      if (!Number.isFinite(v)) continue;
      segs.push(`${started ? 'L' : 'M'}${x(p.epoch).toFixed(1)},${yf(v).toFixed(1)}`);
      started = true;
    }
    return segs.join(' ');
  };
  const lossPath = pathFor((p) => p.loss, yLoss);
  const mapPath = pathFor((p) => p.map, yMap);
  const grid = [40, 100, 160].map((gy) => `<line x1="0" y1="${gy}" x2="${W}" y2="${gy}" class="grid"/>`).join('');
  return `
    <svg class="ml-studio-ft-loss-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label="${trh('train.curve_aria')}">
      <g>${grid}</g>
      ${lossPath ? `<path class="line train" d="${lossPath}"/>` : ''}
      ${mapPath ? `<path class="line eval" d="${mapPath}"/>` : ''}
    </svg>
  `;
}

// =============================================================================
// Widok "Joby" - przegląd uruchomionych treningów w całym ML Studio.
// Woła mlStudioJobsOverviewRequest → { jobs:[...], gpu:{...} }, renderuje nagłówek
// GPU (VRAM + util) i tabelę jobów, auto-odświeżanie co ~3,5 s. Klik w job otwiera
// projekt i wznawia jego widok LIVE (Router → showDetail z runId).
// =============================================================================

// Etykieta typu joba (pole `kind`): tolerujemy warianty PL/EN z backendu.
function jobKindLabel(kind) {
  const k = String(kind || '').toLowerCase();
  if (k.includes('klas') || k === 'classifier') return tr('schema.detail_classifier');
  if (k.includes('detek') || k === 'detection') return tr('vision.op_detect');
  return kind || '-';
}

async function showJobsOverview() {
  const host = byId('ml-studio-jobs-view');
  if (!host) return;
  stopJobsPolling();

  host.innerHTML = `
    <div class="ml-studio-detail-top">
      <tf-button variant="ghost" icon="chevron-left" id="ml-studio-jobs-back">${trh('detail.back_projects')}</tf-button>
    </div>
    <div class="page-header">
      <div>
        <h1>${sprite('cpu')} ${trh('jobs.title')}</h1>
        <div class="sub">${trh('jobs.subtitle')}</div>
      </div>
      <div class="actions">
        <tf-button variant="ghost" icon="refresh" id="ml-studio-jobs-refresh">${trh('refresh')}</tf-button>
      </div>
    </div>
    <div id="ml-studio-jobs-gpu" class="ml-studio-jobs-gpu"></div>
    <div id="ml-studio-jobs-list" class="ml-studio-jobs-list">
      <div class="ml-studio-loading"><tf-spinner></tf-spinner></div>
    </div>
  `;

  byId('ml-studio-jobs-back')?.addEventListener('click', () => {
    stopJobsPolling();
    Router.navigate('ml-studio');
  });

  const renderGpu = (gpu) => {
    const box = byId('ml-studio-jobs-gpu');
    if (!box) return;
    if (!gpu || !(gpu.name || gpu.memTotalMb)) {
      box.innerHTML = '';
      return;
    }
    const name = gpu.name || 'GPU';
    const used = Number(gpu.memUsedMb ?? 0);
    const totalMem = Number(gpu.memTotalMb ?? 0);
    const util = Number(gpu.utilPct ?? 0);
    const memPct = totalMem > 0 ? Math.max(0, Math.min(100, Math.round((used / totalMem) * 100))) : 0;
    box.innerHTML = `
      <section class="ml-studio-gpu-card">
        <div class="ml-studio-gpu-head">${sprite('cpu')} <span class="ml-studio-gpu-name">${escapeHtml(name)}</span>
          <tf-badge tone="accent" value="util ${Number.isFinite(util) ? Math.round(util) : 0}%"></tf-badge>
        </div>
        <div class="ml-studio-gpu-metric">
          <div class="ml-studio-gpu-metric-row">
            <span class="ml-studio-gpu-metric-lbl">VRAM</span>
            <span class="ml-studio-gpu-metric-val">${fmtGb(used)} / ${fmtGb(totalMem)}</span>
          </div>
          <tf-progress-bar value="${memPct}" tone="accent"></tf-progress-bar>
        </div>
        <div class="ml-studio-gpu-metric">
          <div class="ml-studio-gpu-metric-row">
            <span class="ml-studio-gpu-metric-lbl">${trh('jobs.utilization')}</span>
            <span class="ml-studio-gpu-metric-val">${Number.isFinite(util) ? Math.round(util) : 0}%</span>
          </div>
          <tf-progress-bar value="${Number.isFinite(util) ? Math.max(0, Math.min(100, Math.round(util))) : 0}" tone="success"></tf-progress-bar>
        </div>
      </section>
    `;
  };

  const renderJobs = (jobs) => {
    const listBox = byId('ml-studio-jobs-list');
    if (!listBox) return;
    if (!jobs.length) {
      listBox.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'cpu');
      empty.setAttribute('title', tr('jobs.empty'));
      empty.setAttribute('message', tr('jobs.empty_message'));
      listBox.appendChild(empty);
      return;
    }

    listBox.innerHTML = '';
    const table = document.createElement('tf-table');
    table.setAttribute('variant', 'lined');
    table.innerHTML = `
      <tf-column key="project" label="${trh('col_project')}" renderer="html"></tf-column>
      <tf-column key="kind" label="${escapeAttr(I18n.t('common.type'))}"></tf-column>
      <tf-column key="variant" label="${trh('col_variant')}"></tf-column>
      <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="html"></tf-column>
      <tf-column key="progress" label="${trh('col_progress')}" renderer="html"></tf-column>
      <tf-column key="eta" label="ETA"></tf-column>
      <tf-column key="vram" label="VRAM"></tf-column>
    `;
    table.rows = jobs.map((j) => {
      const runId = String(j.runId ?? '');
      const pid = String(j.projectId ?? '');
      const kind = j.kind ?? '';
      const epoch = Number(j.epoch ?? 0);
      const total = Number(j.totalEpochs ?? 0);
      const etaS = Number(j.etaS);
      const gpuMemMb = Number(j.gpuMemMb);
      const b = runBadge(j.status);
      const stage = stageLabel(j.stage);
      const pct = total > 0 ? Math.max(0, Math.min(100, Math.round((epoch / total) * 100))) : 0;
      const progressHtml = total > 0
        ? `<div class="ml-studio-job-progress"><tf-progress-bar value="${pct}" tone="accent"></tf-progress-bar>
             <span class="ml-studio-job-progress-txt">${epoch} / ${total} · ${pct}%</span></div>`
        : `<span class="ml-studio-job-progress-txt">${stage || '-'}</span>`;
      return {
        runId,
        projectId: pid,
        kind: jobKindLabel(kind),
        // The wire value: the resumed live view picks its track from it, the label is display only.
        _kind: String(kind),
        project: `<div class="ml-studio-job-project"><span class="ml-studio-job-name">${escapeHtml(j.projectName ?? tr('jobs.project_fallback'))}</span>${stage ? `<span class="ml-studio-job-stage">${escapeHtml(stage)}</span>` : ''}</div>`,
        variant: escapeHtml(String(j.variant ?? '-')) || '-',
        status: `<tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge>`,
        progress: progressHtml,
        eta: fmtEta(etaS),
        vram: fmtGb(gpuMemMb),
      };
    });
    table.addEventListener('row-click', (e) => {
      const row = e.detail?.row;
      if (!row || !row.projectId) return;
      stopJobsPolling();
      Router.navigate('ml-studio', { projectId: row.projectId, runId: row.runId, kind: row._kind });
    });
    listBox.appendChild(table);
  };

  const poll = async () => {
    try {
      const resp = await ApiBinary.one('mlStudioJobsOverviewRequest', {});
      const jobs = Array.isArray(resp.jobs) ? resp.jobs : [];
      renderGpu(resp.gpu || null);
      renderJobs(jobs);
    } catch (err) {
      stopJobsPolling();
      const listBox = byId('ml-studio-jobs-list');
      if (listBox) {
        listBox.innerHTML = '';
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'alert');
        empty.setAttribute('title', tr('jobs.load_failed'));
        empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
        const retry = document.createElement('tf-button');
        retry.setAttribute('variant', 'primary');
        retry.textContent = tr('retry');
        retry.addEventListener('click', () => showJobsOverview());
        empty.appendChild(retry);
        listBox.appendChild(empty);
      }
    }
  };

  byId('ml-studio-jobs-refresh')?.addEventListener('click', poll);
  await poll();
  jobsPollTimer = setInterval(poll, 3500);
}

// =============================================================================
// Zakładka "Modele" - lista wytrenowanych modeli projektu (wszystkie typy).
// Pusto → tf-empty-state; inaczej tf-table z metrykami z metricsJson.
// =============================================================================

// Wyciąga skrótowe metryki z metricsJson modelu (np. "acc 0.94" / "loss 1.2").
// Zwraca pusty string, gdy JSON nie zawiera znanych pól - wtedy kolumna pokaże "-".
// Formatuje loss tak, by mikroskopijna niezerowa wartość (przeuczenie na małym
// zbiorze daje ~1e-6) nie zaokrąglała się do „0.00" - to myli z brakiem metryki
// albo zepsutym modelem. Bardzo małe wartości pokazujemy w notacji wykładniczej.
function formatLoss(n) {
  if (n !== 0 && Math.abs(n) < 0.005) return n.toExponential(1);
  return n.toFixed(2);
}

function modelMetricsSummary(metricsJson) {
  if (!metricsJson) return '';
  let m = metricsJson;
  if (typeof m === 'string') {
    try { m = JSON.parse(m); } catch (_) { return ''; }
  }
  if (!m || typeof m !== 'object') return '';
  const parts = [];
  const num = (v) => (Number.isFinite(Number(v)) ? Number(v) : null);
  const acc = num(m.accuracy ?? m.acc);
  const f1 = num(m.f1 ?? m.f1Score);
  const loss = num(m.train_loss ?? m.eval_loss ?? m.loss);
  if (acc != null) parts.push(`acc ${acc.toFixed(2)}`);
  if (f1 != null) parts.push(`f1 ${f1.toFixed(2)}`);
  if (loss != null) parts.push(`loss ${formatLoss(loss)}`);
  return parts.join(' · ');
}

// Etykieta silnika modelu (kolumna „Silnik" w tabeli Modele). Nieznany silnik
// pokazujemy surowo, żeby nie ukrywać nowych typów backendu.
const FRAMEWORK_LABEL_KEY = {
  rfdetr: 'models.fw_rfdetr',
  'classifier-timm': 'models.fw_classifier',
  'ocr-crnn': 'models.fw_ocr_crnn',
  'ocr-paddle': 'schema.type_ocr',
};
function frameworkLabel(fw) {
  const f = String(fw ?? '');
  return FRAMEWORK_LABEL_KEY[f] ? tr(FRAMEWORK_LABEL_KEY[f]) : (f || '-');
}

function renderModelsTab(panel, p) {
  const pid = projectId(p);
  const editor = canEditProject(p);
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  ApiBinary.one('mlStudioModelsListRequest', { projectId: pid })
    .then((resp) => {
      const models = Array.isArray(resp.models) ? resp.models : [];
      panel.innerHTML = '';
      if (!models.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'catalog');
        empty.setAttribute('title', tr('models.empty'));
        empty.setAttribute('message', tr('ov.models_empty_message'));
        panel.appendChild(empty);
        return;
      }
      const card = document.createElement('div');
      card.className = 'ml-studio-section-card';
      card.innerHTML = `
        <div class="ml-studio-section-card-head">
          <div class="title">${sprite('catalog')} ${trh('tab.models')} <span class="ml-studio-section-sub">${trh('models.sub')}</span></div>
        </div>
        <div id="ml-studio-models-table"></div>
      `;
      panel.appendChild(card);

      const table = document.createElement('tf-table');
      table.setAttribute('variant', 'lined');
      table.innerHTML = `
        <tf-column key="model" label="${trh('col_model')}"></tf-column>
        <tf-column key="framework" label="${trh('models.col_engine')}"></tf-column>
        <tf-column key="baseModel" label="${trh('tab.base_model')}"></tf-column>
        <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="html"></tf-column>
        <tf-column key="metrics" label="${trh('models.col_metrics')}"></tf-column>
        <tf-column key="createdAt" label="${trh('models.col_created')}"></tf-column>
      `;
      table.rows = models.map((m) => {
        const b = runBadge(m.status);
        const metrics = modelMetricsSummary(m.metricsJson);
        const modelId = String(m.modelId ?? '');
        const baseModel = baseModelName(m);
        const modelName = m.name || tr('unnamed');
        // Stan z metryk: wdrożony (`inference_model_name`) oraz wyeksportowany
        // do GGUF (`export_status=succeeded` + `gguf_path`).
        let deployed = false;
        let deploying = false;
        let exported = false;
        try {
          const mj = JSON.parse(m.metricsJson ?? '{}');
          // „Zapytaj" tylko gdy serwis REALNIE serwuje model - status jest
          // rekoncyliowany po żywym serwisie (patrz reconcile_local_inference_status).
          // Sama obecność `inference_model_name` nie wystarcza: serwis mógł paść
          // albo zostać usunięty (status → „failed") i czat by się wywalił.
          const infStatus = String(mj.inference_status ?? '');
          deployed = infStatus === 'deployed';
          deploying = infStatus === 'deploying' || infStatus === 'transferring';
          exported = mj.export_status === 'succeeded' && Boolean(mj.gguf_path);
        } catch (_) { deployed = false; deploying = false; exported = false; }
        const framework = String(m.framework ?? '');
        return {
          model: modelName,
          framework: frameworkLabel(framework),
          baseModel: baseModel || '-',
          status: `<tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge>`,
          metrics: metrics || '-',
          createdAt: formatRelative(m.createdAt),
          // Pola pomocnicze do buildera akcji (nie kolumny - tf-table ich nie renderuje).
          _modelId: modelId,
          _modelName: modelName,
          // Model detekcji (RF-DETR) → akcja „Wykryj"; model FT (adapter, niepuste
          // baseModel) → „Eksportuj GGUF"; klasyfikator timm → eksport ONNX;
          // wdrożony FT → też „Zapytaj".
          _isRecog: framework === 'rfdetr',
          _framework: framework,
          // Modele wizyjne (RF-DETR / klasyfikator timm) można opublikować do
          // rejestru vision_models - pipeline'y kamer użyją ich bez rekompilacji.
          _canPublishVision: Boolean(modelId && (framework === 'rfdetr' || framework === 'classifier-timm' || framework === 'ocr-crnn')),
          _canExport: Boolean(modelId && framework !== 'rfdetr' && (baseModel.length > 0 || framework === 'classifier-timm')),
          _canChat: Boolean(modelId && deployed),
          _deploying: Boolean(modelId && deploying),
          _canDeploy: Boolean(modelId && exported && !deployed && !deploying && String(m.framework ?? '') !== 'rfdetr'),
        };
      });
      // Per-wierszowy builder akcji tf-table: zwraca realny Element z własnym
      // handlerem klika - działa w shadow DOM (delegacja z light DOM by nie złapała).
      if (editor) table.rowActions = (row, idx, currentRow) => {
        if (!row) return null;
        // Handlers must read the row that occupies this slot at event time: an
        // identical-markup actions cell is kept across re-renders, so `row` can
        // be stale. Markup below may still use `row` - it renders immediately.
        const live = () => currentRow?.() ?? row;
        const publishBtn = () => {
          const pub = document.createElement('tf-button');
          pub.setAttribute('size', 'sm');
          pub.setAttribute('variant', 'outline');
          pub.setAttribute('icon', 'eye');
          // Czytnik OCR nie trafia do rejestru kamer, tylko podmienia czytnik
          // ADR węzła - przycisk nie może obiecywać czegoś innego.
          pub.textContent = tr(row._framework === 'ocr-crnn' ? 'vision.set_adr_reader' : 'vision.publish_to_cameras');
          pub.addEventListener('click', () => openVisionPublishPanel(p, live(), () => renderModelsTab(panel, p)));
          return pub;
        };
        if (row._isRecog) {
          const wrap = document.createElement('div');
          wrap.style.cssText = 'display:flex;gap:6px;flex-wrap:wrap';
          const btn = document.createElement('tf-button');
          btn.setAttribute('size', 'sm');
          btn.setAttribute('variant', 'outline');
          btn.setAttribute('icon', 'image');
          btn.textContent = tr('detect.button');
          btn.addEventListener('click', () => { const r = live(); openRecogDetectPanel(p, r._modelId, r._modelName); });
          wrap.appendChild(btn);
          wrap.appendChild(publishBtn());
          return wrap;
        }
        if (row._canPublishVision && !row._canChat && !row._canDeploy && !row._deploying && !row._canExport) {
          return publishBtn();
        }
        if (row._canPublishVision && row._canExport && !row._canChat && !row._canDeploy && !row._deploying) {
          const wrap = document.createElement('div');
          wrap.style.cssText = 'display:flex;gap:6px;flex-wrap:wrap';
          wrap.appendChild(publishBtn());
          const exp = document.createElement('tf-button');
          exp.setAttribute('size', 'sm');
          exp.setAttribute('variant', 'outline');
          exp.setAttribute('icon', 'package');
          exp.textContent = tr('export.button');
          exp.addEventListener('click', () => { const r = live(); openFtExportPanel(p, r._modelId, r._modelName); });
          wrap.appendChild(exp);
          return wrap;
        }
        // Model FT: gdy wdrożony → przycisk „Zapytaj"; w przeciwnym razie eksport.
        if (row._canChat) {
          const wrap = document.createElement('div');
          wrap.style.cssText = 'display:flex;gap:6px;flex-wrap:wrap';
          const ask = document.createElement('tf-button');
          ask.setAttribute('size', 'sm');
          ask.setAttribute('variant', 'primary');
          ask.setAttribute('icon', 'sparkle');
          ask.textContent = tr('chat.ask');
          ask.addEventListener('click', () => { const r = live(); openFtChatPanel(r._modelId, r._modelName); });
          wrap.appendChild(ask);
          if (row._canExport) {
            const exp = document.createElement('tf-button');
            exp.setAttribute('size', 'sm');
            exp.setAttribute('variant', 'outline');
            exp.setAttribute('icon', 'package');
            exp.textContent = tr('export.button');
            exp.addEventListener('click', () => { const r = live(); openFtExportPanel(p, r._modelId, r._modelName); });
            wrap.appendChild(exp);
          }
          return wrap;
        }
        // Wyeksportowany, ale niewdrożony → bezpośredni „Wdróż" (bez ponownego eksportu).
        if (row._canDeploy) {
          const wrap = document.createElement('div');
          wrap.style.cssText = 'display:flex;gap:6px;flex-wrap:wrap';
          const dep = document.createElement('tf-button');
          dep.setAttribute('size', 'sm');
          dep.setAttribute('variant', 'primary');
          dep.setAttribute('icon', 'cpu');
          dep.textContent = tr('deploy.button');
          dep.addEventListener('click', () => { const r = live(); deployFtModel(r._modelId, r._modelName, () => renderModelsTab(panel, p), p); });
          wrap.appendChild(dep);
          return wrap;
        }
        // Deploy w toku - nie oferuj równoległego eksportu/wdrożenia; pokaż stan.
        if (row._deploying) {
          const dep = document.createElement('tf-button');
          dep.setAttribute('size', 'sm');
          dep.setAttribute('variant', 'outline');
          dep.setAttribute('icon', 'cpu');
          dep.setAttribute('disabled', '');
          dep.textContent = tr('deploy.deploying');
          return dep;
        }
        if (!row._canExport) return null;
        const btn = document.createElement('tf-button');
        btn.setAttribute('size', 'sm');
        btn.setAttribute('variant', 'outline');
        btn.setAttribute('icon', 'package');
        btn.textContent = tr('export.button');
        btn.addEventListener('click', () => { const r = live(); openFtExportPanel(p, r._modelId, r._modelName); });
        return btn;
      };
      const tableHost = byId('ml-studio-models-table');
      tableHost?.appendChild(table);
      renderVisionRegistrySection(panel, p);
    })
    .catch((err) => {
      panel.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('models.load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      panel.appendChild(empty);
    });
}

// Sekcja „Modele wizyjne" - rejestr vision_models (dynamiczne ONNX serwowane
// przez silnik onnx-cv w pipeline'ach kamer). Rejestr jest wspólny dla całej
// organizacji; publikacja z tabeli modeli powyżej dodaje tu wiersz.
function renderVisionRegistrySection(panel, p) {
  const editor = canEditProject(p);
  const card = document.createElement('div');
  card.className = 'ml-studio-section-card';
  card.innerHTML = `
    <div class="ml-studio-section-card-head">
      <div class="title">${sprite('eye')} ${trh('vision.title')} <span class="ml-studio-section-sub">${trh('vision.sub')}</span></div>
      <tf-button size="sm" variant="ghost" icon="share" data-vision-share data-editor-only>${trh('vision.share')}</tf-button>
    </div>
    <div data-vision-registry-body></div>
  `;
  panel.appendChild(card);
  keepOnlyLooking(card, p);
  card.querySelector('[data-vision-share]')?.addEventListener('click', openVisionShareModal);
  const body = card.querySelector('[data-vision-registry-body]');

  ApiBinary.one('mlStudioVisionModelsListRequest', {})
    .then((resp) => {
      const models = Array.isArray(resp.models) ? resp.models : [];
      if (!models.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'eye');
        empty.setAttribute('title', tr('vision.empty'));
        empty.setAttribute('message', tr(editor ? 'vision.empty_message' : 'vision.empty_view'));
        body.appendChild(empty);
        return;
      }
      const table = document.createElement('tf-table');
      table.setAttribute('variant', 'lined');
      table.innerHTML = `
        <tf-column key="name" label="${escapeAttr(I18n.t('common.name'))}"></tf-column>
        <tf-column key="op" label="${trh('vision.col_op')}"></tf-column>
        <tf-column key="source" label="${trh('vision.col_source')}"></tf-column>
        <tf-column key="classes" label="${trh('vision.col_classes')}"></tf-column>
        <tf-column key="createdAt" label="${trh('vision.col_added')}"></tf-column>
      `;
      table.rows = models.map((m) => ({
        name: String(m.modelName ?? ''),
        op: tr(String(m.op ?? '') === 'detect' ? 'vision.op_detect' : 'train.task_classification'),
        source: tr(`vision.origin.${m.source}`),
        classes: String((m.classes || []).length),
        // This registry counts in seconds, the rest of ML Studio in milliseconds.
        createdAt: formatRelative(Number(m.createdAt) * 1000),
        _modelName: String(m.modelName ?? ''),
      }));
      if (editor) table.rowActions = (row, idx, currentRow) => {
        if (!row) return null;
        // Read the row occupying this slot at event time - an identical-markup
        // actions cell survives re-renders, so `row` may point at a stale model.
        const live = () => currentRow?.() ?? row;
        const wrap = document.createElement('div');
        wrap.style.display = 'flex';
        wrap.style.gap = '6px';
        const share = document.createElement('tf-button');
        share.setAttribute('size', 'sm');
        share.setAttribute('variant', 'ghost');
        share.setAttribute('icon', 'share');
        share.textContent = tr('vision.share');
        share.addEventListener('click', () => openVisionShareModal(live()._modelName));
        const del = document.createElement('tf-button');
        del.setAttribute('size', 'sm');
        del.setAttribute('variant', 'danger');
        del.setAttribute('icon', 'trash');
        del.textContent = I18n.t('common.delete');
        del.addEventListener('click', async () => {
          const modelName = live()._modelName;
          if (!(await confirmDialog({
            title: tr('vision.delete_confirm', { name: modelName }),
            confirmLabel: I18n.t('common.delete'),
            confirmIcon: 'trash',
          }))) return;
          try {
            const resp = await ApiBinary.one('mlStudioVisionModelDeleteRequest', { modelName });
            if (!resp.ok) throw new Error(resp.error || tr('vision.delete_rejected'));
            toast(tr('vision.deleted', { name: modelName }), 'success');
            renderModelsTab(panel, p);
          } catch (err) {
            toast(tr('vision.delete_failed', { error: mlProblem(err) }), 'error');
          }
        });
        wrap.appendChild(share);
        wrap.appendChild(del);
        return wrap;
      };
      body.appendChild(table);
    })
    .catch((err) => {
      body.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${trh('vision.registry_error', { error: mlProblem(err) })}</div>`;
    });
}

// Udostępnianie modeli wizyjnych innej instancji TentaFlow (bez parowania):
// pokazuje gotowy do wklejenia URL manifestu /models/manifest/<ref>. `bundleRef`
// to nazwa modelu z rejestru (pojedynczy model) albo `vision-all` (całość gdy
// wywołane z przycisku sekcji). Druga instancja wkleja URL w kreatorze deployu
// (zakładka „Własny") razem z kluczem API utworzonym TUTAJ (Dostęp i klucze API
// → zakres model_bundle na ten sam ref).
function openVisionShareModal(bundleRef = 'vision-all') {
  const ref = String(bundleRef || 'vision-all');
  const manifestUrl = `${window.location.origin}/models/manifest/${ref}`;
  const single = ref !== 'vision-all';
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('title', single ? tr('vision.share_title_single', { name: ref }) : tr('vision.share_title_all'));
  modal.setAttribute('size', 'md');
  modal.innerHTML = `
    <div slot="body">
      <p class="ml-studio-export-intro">${trh(single ? 'vision.share_intro_single' : 'vision.share_intro_all')}</p>
      <div class="form-group">
        <tf-input id="ml-studio-vision-share-url" label="${trh('vision.share_url_label')}" value="${escapeAttr(manifestUrl)}" readonly></tf-input>
      </div>
      <p class="ml-studio-share-hint">${sprite('info')} ${tr('vision.share_hint', { ref: escapeHtml(ref) })}</p>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-vision-share-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
      <tf-button variant="primary" icon="copy" id="ml-studio-vision-share-copy">${trh('vision.copy_url')}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-vision-share-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);
  modal.querySelector('#ml-studio-vision-share-copy')?.addEventListener('click', () => {
    navigator.clipboard?.writeText(manifestUrl);
    toast(tr('vision.url_copied'), 'success');
  });
}

// Publikacja wytrenowanego modelu do rejestru vision_models. Dla RF-DETR bez
// wyeksportowanego ONNX Core sam uruchamia eksport na serwisie treningowym -
// to może potrwać kilka minut, więc modal pokazuje stan i nie polega na kliku.
function openVisionPublishPanel(p, row, onDone) {
  const modelId = row._modelId;
  if (!modelId) return;
  // Czytnik OCR nie idzie przez rejestr vision - runtime ładuje go po stałych
  // nazwach plików, więc nazwa/alias/próg/operacja są dla niego bez znaczenia.
  const isOcr = row._framework === 'ocr-crnn';
  const op = row._framework === 'rfdetr' ? 'detect' : 'classify';
  const suggested = String(row._modelName || '')
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '');
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('title', `${tr(isOcr ? 'vision.set_adr_reader' : 'vision.publish_to_cameras')} - ${row._modelName}`);
  modal.setAttribute('size', 'md');
  const bodyHtml = isOcr
    ? `<p class="ml-studio-export-intro">${tr('vision.publish_intro_ocr')}</p>`
    : `<p class="ml-studio-export-intro">${trh('vision.publish_intro')}</p>
      <tf-input id="ml-studio-vision-name" label="${trh('vision.registry_name')}" value="${escapeAttr(suggested)}"></tf-input>
      <tf-select id="ml-studio-vision-op" label="${trh('vision.col_op')}" value="${op}" disabled>
        <option value="${op}">${trh(op === 'detect' ? 'vision.op_detect_rfdetr' : 'vision.op_classify_softmax')}</option>
      </tf-select>
      ${op === 'detect' ? `<tf-input type="number" id="ml-studio-vision-threshold" label="${trh('vision.default_threshold')}" value="0.5" min="0" max="1" step="0.05"></tf-input>` : ''}
      <tf-input id="ml-studio-vision-alias" label="${trh('vision.alias_label')}"></tf-input>`;
  modal.innerHTML = `
    <div slot="body">
      ${bodyHtml}
      <div id="ml-studio-vision-publish-status" style="margin-top:10px"></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-vision-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="eye" id="ml-studio-vision-go">${trh(isOcr ? 'vision.set_reader' : 'vision.publish')}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-vision-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);

  const go = modal.querySelector('#ml-studio-vision-go');
  go?.addEventListener('click', async () => {
    const status = modal.querySelector('#ml-studio-vision-publish-status');
    // Dla OCR nazwa nie jest używana po stronie serwera (brak wpisu w rejestrze),
    // ale pole payloadu jest wymagane - wysyłamy stałą, czytelną w logach.
    const modelName = isOcr
      ? 'adr-ocr'
      : String(modal.querySelector('#ml-studio-vision-name')?.value || '').trim();
    if (!isOcr && !/^[a-z0-9-_]+$/.test(modelName)) {
      if (status) status.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${trh('vision.name_invalid')}</div>`;
      return;
    }
    const thresholdRaw = modal.querySelector('#ml-studio-vision-threshold')?.value;
    const alias = String(modal.querySelector('#ml-studio-vision-alias')?.value || '').trim();
    go.setAttribute('disabled', '');
    if (status) status.innerHTML = `<tf-spinner></tf-spinner> ${trh('vision.publishing')}`;
    try {
      const resp = await ApiBinary.action('mlStudioVisionModelPublishRequest', {
        modelId,
        modelName,
        op,
        threshold: op === 'detect' && thresholdRaw !== undefined && thresholdRaw !== '' ? Number(thresholdRaw) : null,
        alias: alias || null,
      }, { timeoutMs: 20 * 60 * 1000 });
      if (!resp.ok) throw new Error(resp.error || tr('vision.publish_rejected'));
      toast(isOcr ? tr('vision.adr_reader_updated') : tr('vision.published', { name: modelName }), 'success');
      close();
      if (typeof onDone === 'function') onDone();
    } catch (err) {
      go.removeAttribute('disabled');
      if (status) status.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${trh('vision.publish_failed', { error: mlProblem(err) })}</div>`;
    }
  });
}

// Detekcja na zdjęciu modelem RF-DETR (R4). Modal: upload małego obrazu +
// próg → mlStudioRecogDetectRequest → lista detekcji + nakładka bboxów na obraz.
function openRecogDetectPanel(p, modelId, modelName) {
  if (!modelId) return;
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('title', `${tr('train.kind_detection')} - ${modelName}`);
  modal.setAttribute('size', 'lg');
  modal.innerHTML = `
    <div slot="body">
      <p class="ml-studio-export-intro">${trh('detect.intro')}</p>
      <div style="display:flex;gap:8px;align-items:flex-end;flex-wrap:wrap;margin-bottom:10px">
        <tf-file-input id="ml-studio-detect-file" accept="image/*" label="${trh('detect.file_label')}" style="flex:1;min-width:240px"></tf-file-input>
        <tf-input type="number" id="ml-studio-detect-threshold" label="${trh('detect.threshold')}" value="0.5" min="0" max="1" step="0.05" style="width:140px"></tf-input>
      </div>
      <div id="ml-studio-detect-result"></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-detect-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  // tf-modal pokazuje backdrop/kartę tylko z atrybutem `open` (tf-modal.js:123).
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-detect-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);

  const fileInput = modal.querySelector('#ml-studio-detect-file');
  fileInput?.addEventListener('change', async (e) => {
    const files = e.detail?.files;
    const file = files && files.length ? files[0] : null;
    if (!file) return;
    const result = modal.querySelector('#ml-studio-detect-result');
    if (result) result.innerHTML = `<tf-spinner></tf-spinner> ${trh('detect.preparing')}`;
    try {
      // Detekcja działa w rozdzielczości ≤640 px, więc zmniejszamy zdjęcie po
      // stronie klienta (≤1280 px JPEG) - szybciej i nie przekracza limitu ramki WS.
      const { b64, mime } = await downscaleImageToB64(file, 1280);
      if (result) result.innerHTML = `<tf-spinner></tf-spinner> ${trh('detect.running')}`;
      const threshold = Number(modal.querySelector('#ml-studio-detect-threshold')?.value ?? 0.5);
      const resp = await ApiBinary.one('mlStudioRecogDetectRequest', { modelId, threshold, imageB64: b64 });
      if (resp.error) throw new Error(resp.error);
      let dets = [];
      try { dets = JSON.parse(resp.detectionsJson ?? '[]'); } catch (_) { dets = []; }
      renderDetections(result, b64, mime, dets, resp.width, resp.height);
    } catch (err) {
      if (result) result.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${trh('detect.failed', { error: mlProblem(err) })}</div>`;
    }
  });
}

// Render detekcji: obraz z nałożonymi ramkami (SVG overlay) + lista klas.
function renderDetections(host, b64, mime, dets, width, height) {
  if (!host) return;
  if (!dets.length) {
    host.innerHTML = `<div class="ml-studio-ft-done-msg">${trh('detect.none')}</div>`;
    return;
  }
  const W = width || 1000, H = height || 1000;
  const boxes = dets.map((d, i) => {
    const [x1, y1, x2, y2] = d.bbox_xyxy || [0, 0, 0, 0];
    const hue = (i * 67) % 360;
    return `<rect x="${x1}" y="${y1}" width="${Math.max(0, x2 - x1)}" height="${Math.max(0, y2 - y1)}"
      fill="none" stroke="hsl(${hue} 90% 55%)" stroke-width="${Math.max(2, W / 300)}"/>
      <text x="${x1}" y="${Math.max(12, y1 - 4)}" fill="hsl(${hue} 90% 55%)" font-size="${Math.max(12, W / 50)}" font-weight="700">${escapeHtml(d.class_name ?? '')} ${(Number(d.score) * 100).toFixed(0)}%</text>`;
  }).join('');
  const list = dets.map((d) => `<li><strong>${escapeHtml(d.class_name ?? '')}</strong> - ${(Number(d.score) * 100).toFixed(1)}%</li>`).join('');
  host.innerHTML = `
    <div style="position:relative;max-width:100%;border:1px solid var(--border);border-radius:var(--radius-sm);overflow:hidden">
      <img src="data:${mime || 'image/jpeg'};base64,${b64}" style="display:block;width:100%;height:auto"/>
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" style="position:absolute;inset:0;width:100%;height:100%">${boxes}</svg>
    </div>
    <div class="ml-studio-data-head" style="margin-top:10px">${sprite('check')} ${trh('detect.found', { count: dets.length })}</div>
    <ul class="ml-studio-detect-list">${list}</ul>
  `;
}

// Wdrożenie wyeksportowanego modelu FT do inferencji (bez ponownego eksportu).
// Deploy ZDALNY jest DETACHOWANY w Core: odpowiedź „deploying" wraca natychmiast,
// a transfer artefaktu + start serwisu biegnie w tle. Modal NIE polega na timeoucie
// requestu - po „deploying" odpytuje metryki modelu i pokazuje fazę/pasek B/s
// (transfer ma watchdog STALL: 0 B/s przez ~30s = błąd, ale aktywny transfer nigdy
// nie pada). Po „deployed" flip na „Zapytaj"; po „failed" pokaz błąd i wróć do „Wdróż".
// Wybór innego węzła → Core przenosi artefakt przez mesh (np. model MLX z B na Mac C).
async function deployFtModel(modelId, modelName, onDone, project) {
  if (!modelId) return;
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('title', tr('deploy.title', { name: modelName }));
  modal.setAttribute('size', 'md');
  modal.innerHTML = `
    <div slot="body">
      <p class="ml-studio-export-intro">${trh('deploy.intro')}</p>
      <tf-select id="ml-studio-deploy-node" label="${trh('deploy.target_node')}"></tf-select>
      <div id="ml-studio-deploy-status" style="margin-top:10px"></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-deploy-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="cpu" id="ml-studio-deploy-go">${trh('deploy.button')}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-deploy-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);

  let targetNodeId = '';
  const sel = modal.querySelector('#ml-studio-deploy-node');
  sel?.setOptions([{ value: '', label: tr('deploy.model_node_default') }], '');
  ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }).then((nodes) => {
    sel?.setOptions([{ value: '', label: tr('deploy.model_node_default') }, ...nodeOptions(nodes)], '');
  }).catch(() => {});
  sel?.addEventListener('change', (e) => { targetNodeId = e.detail?.value || sel.value || ''; });

  // Odpytuje metryki modelu (faza/postęp transferu) i renderuje status w modalu.
  // Zwraca obiekt metryk modelu lub null. NIE polega na timeoucie - czyta realny
  // stan zapisany przez detachowany deploy w tle (transferring→deploying→deployed/failed).
  const pollModelMetrics = async () => {
    const pid = project ? projectId(project) : '';
    if (!pid) return null;
    try {
      const resp = await ApiBinary.one('mlStudioModelsListRequest', { projectId: pid });
      const models = Array.isArray(resp.models) ? resp.models : [];
      const m = models.find((x) => String(x.modelId ?? '') === String(modelId));
      if (!m) return null;
      return JSON.parse(m.metricsJson ?? '{}');
    } catch (_) { return null; }
  };

  const renderDeployPhase = (st, mj) => {
    if (!st) return;
    const phase = String(mj?.inference_status ?? 'deploying');
    if (phase === 'transferring') {
      const sent = Number(mj.inference_transfer_sent ?? 0);
      const tot = Number(mj.inference_transfer_total ?? 0);
      const rate = Number(mj.inference_transfer_rate ?? 0);
      const pct = tot > 0 ? Math.max(0, Math.min(100, Math.round((sent / tot) * 100))) : 0;
      const detail = tot > 0
        ? `${fmtBytes(sent)} / ${fmtBytes(tot)} · ${pct}% · ${fmtRate(rate)}`
        : tr('deploy.transfer_pending');
      st.innerHTML = `<div class="ml-studio-export-deploy-progress"><tf-spinner size="sm"></tf-spinner><span>${trh('deploy.transfer', { detail })}</span></div>`;
    } else {
      st.innerHTML = `<div class="ml-studio-export-deploy-progress"><tf-spinner size="sm"></tf-spinner><span>${trh('deploy.starting_service')}</span></div>`;
    }
  };

  modal.querySelector('#ml-studio-deploy-go')?.addEventListener('click', async () => {
    const st = modal.querySelector('#ml-studio-deploy-status');
    modal.querySelector('#ml-studio-deploy-go')?.setAttribute('disabled', '');
    if (st) st.innerHTML = `<div class="ml-studio-export-deploy-progress"><tf-spinner size="sm"></tf-spinner><span>${trh('deploy.requesting')}</span></div>`;
    let resp;
    try {
      resp = await ApiBinary.one('mlStudioFtDeployRequest', { modelId, targetNodeId });
    } catch (err) {
      toast(tr('deploy.failed', { error: mlProblem(err) }), 'error');
      if (st) st.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${escapeHtml(mlProblem(err))}</div>`;
      modal.querySelector('#ml-studio-deploy-go')?.removeAttribute('disabled');
      return;
    }
    const status = String(resp?.status || '');
    // „deployed" = deploy lokalny (synchroniczny) zakończony od razu.
    if (status === 'deployed') {
      toast(tr('deploy.deployed', { name: resp?.modelName || modelName }), 'success');
      close();
      if (typeof onDone === 'function') onDone();
      return;
    }
    // „deploying" = deploy zdalny detachowany - polling fazy/postępu w tle.
    if (status !== 'deploying') {
      const msg = mlProblem(resp?.error, tr('deploy.unexpected_state'));
      toast(msg, 'error');
      if (st) st.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${escapeHtml(msg)}</div>`;
      modal.querySelector('#ml-studio-deploy-go')?.removeAttribute('disabled');
      return;
    }
    // Polling do skutku - transfer ma własny watchdog STALL po stronie Core,
    // więc tu NIE narzucamy sztywnego deadline; czekamy aż stan przejdzie w
    // „deployed" albo „failed". Pasek B/s aktualizowany z metryk modelu.
    if (st) renderDeployPhase(st, { inference_status: 'transferring' });
    const tick = async () => {
      if (!modal.isConnected) return;
      const mj = await pollModelMetrics();
      const phase = String(mj?.inference_status ?? 'deploying');
      if (phase === 'deployed') {
        toast(tr('deploy.deployed_ask', { name: resp?.modelName || modelName }), 'success');
        close();
        if (typeof onDone === 'function') onDone();
        return;
      }
      if (phase === 'failed') {
        const msg = String(mj?.inference_error ?? '') || tr('deploy.failed_generic');
        toast(msg, 'error');
        if (st) st.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${escapeHtml(msg)}</div>`;
        modal.querySelector('#ml-studio-deploy-go')?.removeAttribute('disabled');
        return;
      }
      renderDeployPhase(st, mj || { inference_status: phase });
      setTimeout(tick, 1500);
    };
    setTimeout(tick, 1200);
  });
}

// Czat z wdrożonym modelem FT (test/„użyj"). Modal: prompt → mlStudioFtChatRequest
// → odpowiedź. Gdy model żyje na innym węźle mesh, Core proxuje przez MlChat -
// dla UI to ta sama akcja. Pierwsze zapytanie może chwilę potrwać (ładowanie GGUF).
function openFtChatPanel(modelId, modelName) {
  if (!modelId) return;
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('title', `${tr('chat.ask_model')} - ${modelName}`);
  modal.setAttribute('size', 'lg');
  modal.innerHTML = `
    <div slot="body">
      <p class="ml-studio-export-intro">${trh('chat.intro')}</p>
      <tf-textarea id="ml-studio-chat-input" rows="3" placeholder="${trh('chat.placeholder')}"></tf-textarea>
      <div style="display:flex;gap:8px;align-items:center;margin:10px 0">
        <tf-input type="number" id="ml-studio-chat-maxtok" label="${trh('chat.max_tokens')}" value="256" min="1" max="2048" step="16" style="width:160px"></tf-input>
        <tf-button variant="primary" icon="sparkle" id="ml-studio-chat-send" style="align-self:flex-end">${trh('chat.ask')}</tf-button>
      </div>
      <div id="ml-studio-chat-answer"></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-chat-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-chat-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);

  const send = async () => {
    const input = modal.querySelector('#ml-studio-chat-input');
    const message = String(input?.value ?? '').trim();
    const answerHost = modal.querySelector('#ml-studio-chat-answer');
    if (!message) { toast(tr('chat.empty_prompt'), 'info'); return; }
    const maxTokens = Number(modal.querySelector('#ml-studio-chat-maxtok')?.value ?? 256);
    const btn = modal.querySelector('#ml-studio-chat-send');
    btn?.setAttribute('disabled', '');
    if (answerHost) answerHost.innerHTML = `<div class="ml-studio-export-deploy-progress"><tf-spinner size="sm"></tf-spinner><span>${trh('chat.generating')}</span></div>`;
    try {
      const resp = await ApiBinary.one('mlStudioFtChatRequest', { modelId, message, maxTokens });
      if (resp?.error) throw new Error(resp.error);
      const answer = String(resp?.answer ?? '').trim();
      if (answerHost) {
        answerHost.innerHTML = answer
          ? `<div class="ml-studio-data-head" style="margin-top:6px">${sprite('sparkle')} ${trh('chat.answer')}</div><pre class="ml-studio-chat-text" style="white-space:pre-wrap;word-break:break-word;background:var(--surface-2,#1a1f2b);border:1px solid var(--border);border-radius:var(--radius-sm);padding:10px;margin:6px 0 0;font-family:inherit"></pre>`
          : `<div class="ml-studio-ft-done-msg">${trh('chat.empty_answer')}</div>`;
        const pre = answerHost.querySelector('.ml-studio-chat-text');
        if (pre) pre.textContent = answer;
      }
    } catch (err) {
      if (answerHost) answerHost.innerHTML = `<div class="ml-studio-ft-done-msg error">${sprite('alert')} ${trh('chat.failed', { error: mlProblem(err) })}</div>`;
    } finally {
      btn?.removeAttribute('disabled');
    }
  };
  modal.querySelector('#ml-studio-chat-send')?.addEventListener('click', send);
}

// =============================================================================
// Eksport modelu FT do GGUF (f03). Modal: wybór outtype (f16 / q8_0), start
// async przez mlStudioFtExportRequest, polling co 2s mlStudioFtExportStatusRequest,
// na końcu ścieżka + rozmiar pliku. Interwał czyszczony przy zamknięciu modala
// oraz w unmount/przy zmianie zakładki (stopFtExportPolling).
// =============================================================================
function openFtExportPanel(p, modelId, modelName) {
  if (!modelId) return;
  stopFtExportPolling();

  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'md');
  modal.setAttribute('title', `${tr('export.title')} - ${modelName}`);

  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.className = 'ml-studio-export-body';

  const footer = document.createElement('div');
  footer.setAttribute('slot', 'footer');
  footer.className = 'ml-studio-export-footer';

  modal.appendChild(body);
  modal.appendChild(footer);

  // Sprzątanie pollingu przy każdym zamknięciu modala (ESC, backdrop, krzyżyk).
  modal.addEventListener('close', () => {
    stopFtExportPolling();
    modal.remove();
  }, { once: true });

  // Zamknięcie z przycisków footera - zdejmuje atrybut i emituje 'close',
  // żeby zadziałał wspólny handler sprzątający (tf-modal nie ma publicznego close()).
  const closeModal = () => {
    modal.removeAttribute('open');
    modal.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  };

  // Widok 1: wybór formatu kwantyzacji + akcja startu eksportu.
  const renderForm = () => {
    body.innerHTML = `
      <p class="ml-studio-export-intro">${tr('export.intro')}</p>
      <tf-radio-group id="ml-studio-export-outtype" name="ml-studio-export-outtype" value="q4_k_m">
        <tf-radio value="q4_k_m" label="GGUF Q4_K_M (4-bit)" hint="${trh('export.hint_q4')}"></tf-radio>
        <tf-radio value="q5_k_m" label="GGUF Q5_K_M (5-bit)" hint="${trh('export.hint_q5')}"></tf-radio>
        <tf-radio value="q6_k" label="GGUF Q6_K (6-bit)" hint="${trh('export.hint_q6')}"></tf-radio>
        <tf-radio value="q8_0" label="GGUF q8_0 (8-bit)" hint="${trh('export.hint_q8')}"></tf-radio>
        <tf-radio value="f16" label="${trh('export.label_f16')}" hint="${trh('export.hint_f16')}"></tf-radio>
        <tf-radio value="mlx" label="MLX (Apple safetensors)" hint="${trh('export.hint_mlx')}"></tf-radio>
      </tf-radio-group>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-export-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="package" id="ml-studio-export-start">${trh('export.start')}</tf-button>
    `;
    footer.querySelector('[data-export-close]')?.addEventListener('click', () => closeModal());
    byId('ml-studio-export-start')?.addEventListener('click', startExport);
  };

  // Widok 2: postęp scalania + konwersji (spinner), polling w tle.
  const renderProgress = () => {
    body.innerHTML = `
      <div class="ml-studio-export-progress">
        <tf-spinner size="md"></tf-spinner>
        <div class="ml-studio-export-progress-text">${trh('export.progress')}</div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-export-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-export-close]')?.addEventListener('click', () => closeModal());
  };

  // Widok 3: wynik - ścieżka pliku na węźle + rozmiar + akcja deployu do inferencji.
  const renderResult = (st) => {
    const ggufPath = String(st.ggufPath ?? '');
    const size = formatFileSize(st.sizeBytes);
    body.innerHTML = `
      <div class="ml-studio-export-result">
        <div class="ml-studio-export-result-head">
          ${sprite('check')} <span>${trh('export.finished')}</span>
          <tf-badge tone="success" value="${trh('export.badge_done')}"></tf-badge>
        </div>
        <div class="ml-studio-export-result-row">
          <span class="lbl">${trh('export.gguf_file')}</span>
          <span class="ml-studio-mono ml-studio-export-path">${escapeHtml(ggufPath || '-')}</span>
        </div>
        <div class="ml-studio-export-result-row">
          <span class="lbl">${trh('col_size')}</span>
          <span class="val">${size}</span>
        </div>
        <p class="ml-studio-export-note">${trh('export.saved_note')}</p>
        <div class="ml-studio-export-deploy" id="ml-studio-export-deploy"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="primary" data-export-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-export-close]')?.addEventListener('click', () => closeModal());
    renderDeployIdle();
  };

  // Sekcja deployu wewnątrz widoku wyniku - stan początkowy z przyciskiem.
  const renderDeployIdle = () => {
    const slot = byId('ml-studio-export-deploy');
    if (!slot) return;
    slot.innerHTML = `
      <tf-button variant="primary" icon="cpu" id="ml-studio-export-deploy-btn">${trh('export.deploy_button')}</tf-button>
    `;
    byId('ml-studio-export-deploy-btn')?.addEventListener('click', startDeploy);
  };

  // Stan w trakcie wdrażania - spinner, przycisk zablokowany przez podmianę widoku.
  const renderDeploying = () => {
    const slot = byId('ml-studio-export-deploy');
    if (!slot) return;
    slot.innerHTML = `
      <div class="ml-studio-export-deploy-progress">
        <tf-spinner size="sm"></tf-spinner>
        <span>${trh('export.deploying')}</span>
      </div>
    `;
  };

  // Sukces wdrożenia - nazwa modelu (mono) + jak go odpytać.
  const renderDeploySuccess = (name) => {
    const slot = byId('ml-studio-export-deploy');
    if (!slot) return;
    const safe = escapeHtml(name || modelName);
    slot.innerHTML = `
      <div class="ml-studio-export-deploy-ok">
        ${sprite('check')} <span>${tr('export.deployed_as', { name: safe })}</span>
      </div>
      <tf-button variant="primary" icon="sparkle" id="ml-studio-deploy-chat-btn" style="margin-top:8px">${trh('chat.ask_model')}</tf-button>
    `;
    byId('ml-studio-deploy-chat-btn')?.addEventListener('click', () => openFtChatPanel(modelId, name || modelName));
  };

  // Błąd wdrożenia - komunikat + ponowienie akcji.
  const renderDeployError = (message) => {
    const slot = byId('ml-studio-export-deploy');
    if (!slot) return;
    slot.innerHTML = `
      <div class="ml-studio-export-deploy-error">
        ${sprite('alert')} <span>${trh('deploy.failed', { error: message || tr('unknown_error') })}</span>
      </div>
      <tf-button variant="ghost" icon="cpu" id="ml-studio-export-deploy-btn">${trh('retry')}</tf-button>
    `;
    byId('ml-studio-export-deploy-btn')?.addEventListener('click', startDeploy);
  };

  // Wdrożenie wytrenowanego modelu jako serwis inferencji llama.cpp.
  // Deploy lokalny (z tego panelu) jest synchroniczny → status "deployed".
  // Deploy zdalny jest detachowany → status "deploying" (serwis wstaje w tle).
  const startDeploy = async () => {
    const btn = byId('ml-studio-export-deploy-btn');
    if (btn) btn.setAttribute('disabled', '');
    renderDeploying();
    try {
      const resp = await ApiBinary.one('mlStudioFtDeployRequest', { modelId });
      const status = String(resp?.status || '');
      if (status === 'deploying' || status === 'deployed') {
        renderDeploySuccess(resp?.modelName);
      } else {
        const msg = mlProblem(resp?.error, tr('deploy.unexpected_state'));
        toast(msg, 'error');
        renderDeployError(msg);
      }
    } catch (err) {
      const msg = mlProblem(err, tr('deploy.failed_generic'));
      toast(msg, 'error');
      renderDeployError(msg);
    }
  };

  const renderError = (message) => {
    body.innerHTML = `
      <div class="ml-studio-export-error">
        ${sprite('alert')} <span>${escapeHtml(message || tr('export.failed'))}</span>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-export-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-export-close]')?.addEventListener('click', () => closeModal());
  };

  // Polling statusu co 2s - kończy się na succeeded/failed (czyści interwał).
  const startPolling = () => {
    stopFtExportPolling();
    const poll = async () => {
      let st;
      try {
        st = await ApiBinary.one('mlStudioFtExportStatusRequest', { modelId });
      } catch (err) {
        stopFtExportPolling();
        renderError(mlProblem(err, tr('protocol_error')));
        return;
      }
      const status = String(st.status || 'running');
      if (status === 'succeeded') {
        stopFtExportPolling();
        renderResult(st);
      } else if (status === 'failed') {
        stopFtExportPolling();
        const msg = mlProblem(st.error, tr('export.failed'));
        toast(msg, 'error');
        renderError(msg);
      }
    };
    ftExportPollTimer = setInterval(poll, 2000);
    poll();
  };

  const startExport = async () => {
    const outtype = byId('ml-studio-export-outtype')?.value || 'q8_0';
    const startBtn = byId('ml-studio-export-start');
    if (startBtn) startBtn.setAttribute('disabled', '');
    try {
      const resp = await ApiBinary.one('mlStudioFtExportRequest', { modelId, outtype });
      if (String(resp?.status || '') === 'running') {
        renderProgress();
        startPolling();
      } else {
        renderError(tr('export.unexpected_state'));
      }
    } catch (err) {
      if (startBtn) startBtn.removeAttribute('disabled');
      toast(mlProblem(err, tr('export.start_failed')), 'error');
    }
  };

  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  renderForm();
}

// =============================================================================
// Przenoszenie projektu między węzłami spoza jednego meshu (przez pobrane/wgrane
// archiwum). Eksport pakuje projekt asynchronicznie i udostępnia jednorazowy
// signed URL do natywnego pobrania (streaming na dysk, wznawialne). Import
// strumieniuje archiwum chunkami z wznawianiem po zerwaniu połączenia, pokazuje
// pełen inwentarz paczki, a następnie tworzy nowy projekt albo scala z istniejącym.
// =============================================================================

// Interwał odpytywania statusu eksportu/importu. Każdy tick jest guardowany przez
// modal.isConnected - po zamknięciu modala pętla przestaje się wznawiać.
const PROJECT_TRANSFER_POLL_MS = 1500;

// Cztery próby wznowienia uploadu z rosnącym backoffem. Licznik prób jest zerowany
// po KAŻDYM udanym chunku, dzięki czemu długi transfer przeżywa wiele osobnych blipów.
const IMPORT_RETRY_DELAYS_MS = [1000, 3000, 8000, 20000];

function openProjectExportModal(project) {
  const pid = projectId(project);
  if (!pid) return;

  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'md');
  modal.setAttribute('title', `${tr('pexport.title')} - ${project.name || tr('unnamed')}`);

  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.className = 'ml-studio-export-body';

  const footer = document.createElement('div');
  footer.setAttribute('slot', 'footer');
  footer.className = 'ml-studio-export-footer';

  modal.appendChild(body);
  modal.appendChild(footer);
  modal.addEventListener('close', () => modal.remove(), { once: true });

  const closeModal = () => {
    modal.removeAttribute('open');
    modal.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  };

  // Widok 1: wybór zawartości archiwum + start eksportu.
  const renderForm = () => {
    body.innerHTML = `
      <p class="ml-studio-export-intro">${trh('pexport.intro')}</p>
      <div style="display:flex;flex-direction:column;gap:12px">
        <div class="ml-studio-transfer-opt" style="display:flex;align-items:flex-start;gap:12px">
          <tf-toggle id="ml-studio-export-models"></tf-toggle>
          <span class="ml-studio-transfer-opt-text" style="display:flex;flex-direction:column;gap:2px;cursor:pointer">
            <span style="font-size:13.5px;font-weight:600">${trh('pexport.include_models')}</span>
            <span style="font-size:12px;color:var(--text-3,#888)">${trh('pexport.include_models_hint')}</span>
          </span>
        </div>
        <div class="ml-studio-transfer-opt" style="display:flex;align-items:flex-start;gap:12px">
          <tf-toggle id="ml-studio-export-history"></tf-toggle>
          <span class="ml-studio-transfer-opt-text" style="display:flex;flex-direction:column;gap:2px;cursor:pointer">
            <span style="font-size:13.5px;font-weight:600">${trh('pexport.include_history')}</span>
            <span style="font-size:12px;color:var(--text-3,#888)">${trh('pexport.include_history_hint')}</span>
          </span>
        </div>
      </div>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="download" id="ml-studio-export-start">${trh('pexport.start')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    footer.querySelector('#ml-studio-export-start')?.addEventListener('click', startExport);
    // Kliknięcie opisu przy przełączniku przełącza sam tf-toggle (tf-toggle
    // renderuje tylko sam switch, więc etykieta musi ręcznie forwardować klik).
    body.querySelectorAll('.ml-studio-transfer-opt').forEach((row) => {
      row.querySelector('.ml-studio-transfer-opt-text')?.addEventListener('click', () => {
        const toggle = row.querySelector('tf-toggle');
        if (toggle) toggle.checked = !toggle.checked;
      });
    });
  };

  // Widok 2: skeleton postępu - patchowany co tick, żeby pasek nie migotał.
  const renderProgress = () => {
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:10px;padding:6px 0">
        <div class="ml-studio-export-progress-text" style="text-align:left" id="ml-studio-export-phase">${trh('pexport.packing')}</div>
        <tf-progress-bar id="ml-studio-export-bar" value="0" tone="accent"></tf-progress-bar>
        <div class="ml-studio-export-note" id="ml-studio-export-bytes"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  const updateProgress = (phase, pct, bytesText) => {
    const phaseEl = body.querySelector('#ml-studio-export-phase');
    if (phaseEl) phaseEl.textContent = phase;
    const bar = body.querySelector('#ml-studio-export-bar');
    if (bar) bar.setAttribute('value', String(pct));
    const bytesEl = body.querySelector('#ml-studio-export-bytes');
    if (bytesEl) bytesEl.textContent = bytesText;
  };

  // Widok 3: archiwum gotowe - rozmiar + akcja pobrania natywnym downloaderem.
  const renderResult = (st, signedUrl) => {
    const sizeText = formatFileSize(st.archiveBytes);
    body.innerHTML = `
      <div class="ml-studio-export-result">
        <div class="ml-studio-export-result-head">${sprite('check')} <span>${trh('pexport.ready')}</span> <tf-badge tone="success" value="${trh('export.badge_done')}"></tf-badge></div>
        <p class="ml-studio-export-note">${trh('pexport.ready_note')}</p>
        <div class="ml-studio-export-result-row"><span class="lbl">${trh('pexport.archive_size')}</span><span class="val">${escapeHtml(sizeText)}</span></div>
      </div>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
      <tf-button variant="primary" icon="download" id="ml-studio-export-download">${trh('pexport.download')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    footer.querySelector('#ml-studio-export-download')?.addEventListener('click', () => {
      // Natywny downloader: streaming na dysk, wznawialny. Signed URL niesie token
      // HMAC - nie logujemy go i nie umieszczamy w widocznym DOM.
      window.location.href = signedUrl;
    });
  };

  const renderError = (message) => {
    body.innerHTML = `<div class="ml-studio-export-error">${sprite('alert')} <span>${escapeHtml(message || tr('export.failed'))}</span></div>`;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  const pollExport = (jobId) => {
    const tick = async () => {
      if (!modal.isConnected) return;
      let st;
      try {
        st = await ApiBinary.one('mlStudioProjectExportStatusRequest', { jobId });
      } catch (err) {
        if (!modal.isConnected) return;
        renderError(mlProblem(err, tr('pexport.protocol_error')));
        return;
      }
      if (!modal.isConnected) return;
      const status = String(st.status || 'running');
      const phase = String(st.phase ?? '') || tr('pexport.packing');
      const bytesTotal = Number(st.bytesTotal ?? 0);
      const bytesDone = Number(st.bytesDone ?? 0);
      const filesTotal = Number(st.filesTotal ?? 0);
      const filesDone = Number(st.filesDone ?? 0);
      const pct = bytesTotal > 0
        ? Math.min(100, Math.round((bytesDone / bytesTotal) * 100))
        : (filesTotal > 0 ? Math.min(100, Math.round((filesDone / filesTotal) * 100)) : 0);
      const bytesText = bytesTotal > 0
        ? `${formatFileSize(bytesDone)} / ${formatFileSize(bytesTotal)}`
        : (filesTotal > 0 ? tr('pexport.files_progress', { done: filesDone, total: filesTotal }) : '');
      if (status === 'failed') {
        renderError(mlProblem(st.error, tr('export.failed')));
        return;
      }
      const signedUrl = st.signedUrl ?? '';
      if (signedUrl) {
        renderResult(st, signedUrl);
        return;
      }
      if (status === 'succeeded') {
        renderError(tr('pexport.no_link'));
        return;
      }
      updateProgress(phase, pct, bytesText);
      setTimeout(tick, PROJECT_TRANSFER_POLL_MS);
    };
    tick();
  };

  const startExport = async () => {
    const includeModels = modal.querySelector('#ml-studio-export-models')?.checked === true;
    const includeHistory = modal.querySelector('#ml-studio-export-history')?.checked === true;
    const startBtn = footer.querySelector('#ml-studio-export-start');
    if (startBtn) startBtn.setAttribute('disabled', '');
    let jobId;
    try {
      const resp = await ApiBinary.one('mlStudioProjectExportStartRequest', {
        projectId: pid, includeModels, includeHistory,
      });
      jobId = resp.jobId;
    } catch (err) {
      if (startBtn) startBtn.removeAttribute('disabled');
      toast(mlProblem(err, tr('export.start_failed')), 'error');
      return;
    }
    if (!jobId) {
      renderError(tr('pexport.no_job_id'));
      return;
    }
    renderProgress();
    pollExport(jobId);
  };

  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  renderForm();
}

function openProjectImportModal() {
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'lg');
  modal.setAttribute('title', tr('pimport.title'));

  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.className = 'ml-studio-export-body';

  const footer = document.createElement('div');
  footer.setAttribute('slot', 'footer');
  footer.className = 'ml-studio-export-footer';

  modal.appendChild(body);
  modal.appendChild(footer);

  // Stan współdzielony między etapami modala. `file` przeżywa restart uploadu
  // (plik pozostaje wybrany), `uploadId` bywa wymieniany przy restarcie od zera.
  const state = { file: null, uploadId: '', preview: null };

  modal.addEventListener('close', () => modal.remove(), { once: true });
  const closeModal = () => {
    modal.removeAttribute('open');
    modal.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  };

  const freshUploadId = () => (crypto.randomUUID && crypto.randomUUID())
    || `imp-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // Best-effort kasowanie odłożonego pliku po stronie serwera (zwolnienie stagingu).
  const cancelServerSide = async (uploadId) => {
    if (!uploadId) return;
    try { await ApiBinary.one('mlStudioProjectImportCancelRequest', { uploadId }); } catch (_) {}
  };

  // Etap 1: wybór pliku archiwum. `notice` (opcjonalny) tłumaczy, czemu wróciliśmy
  // tu z etapu uploadu - plik pozostaje wybrany, więc showPicked od razu go pokaże.
  const renderPick = (notice) => {
    body.innerHTML = `
      ${notice ? `<tf-alert tone="warning" message="${escapeAttr(notice)}"></tf-alert>` : ''}
      <p class="ml-studio-export-intro">${trh('pimport.intro')}</p>
      <tf-file-input id="ml-studio-import-file" accept=".zip" label="${trh('pimport.file_label')}"></tf-file-input>
      <div class="ml-studio-transfer-picked" id="ml-studio-import-picked" style="margin-top:10px;font-size:13px;color:var(--text-2,#aaa);display:flex;align-items:center;gap:6px"></div>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="cloud" id="ml-studio-import-upload" disabled>${trh('pimport.upload')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    const uploadBtn = footer.querySelector('#ml-studio-import-upload');
    const picked = body.querySelector('#ml-studio-import-picked');
    const showPicked = () => {
      if (state.file) {
        picked.innerHTML = `${sprite('file-text')} <span class="ml-studio-mono">${escapeHtml(state.file.name)}</span> · ${escapeHtml(formatFileSize(state.file.size))}`;
        uploadBtn?.removeAttribute('disabled');
      } else {
        picked.innerHTML = '';
        uploadBtn?.setAttribute('disabled', '');
      }
    };
    showPicked();
    body.querySelector('#ml-studio-import-file')?.addEventListener('change', (e) => {
      const files = e.detail?.files;
      state.file = files && files.length ? files[0] : null;
      showPicked();
    });
    uploadBtn?.addEventListener('click', () => { if (state.file) runUpload(); });
  };

  // Etap 2: skeleton postępu uploadu - patchowany, nie re-renderowany (bez migotania).
  const renderUploadProgress = () => {
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:10px;padding:6px 0">
        <div class="ml-studio-export-progress-text" style="text-align:left" id="ml-studio-import-phase">${trh('pimport.uploading')}</div>
        <tf-progress-bar id="ml-studio-import-bar" value="0" tone="accent"></tf-progress-bar>
        <div class="ml-studio-export-note" id="ml-studio-import-bytes"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" icon="close" id="ml-studio-import-cancel">${trh('pimport.cancel_upload')}</tf-button>`;
    footer.querySelector('#ml-studio-import-cancel')?.addEventListener('click', async () => {
      await cancelServerSide(state.uploadId);
      closeModal();
    });
  };
  const setUploadPhase = (text) => {
    const el = body.querySelector('#ml-studio-import-phase');
    if (el) el.textContent = text;
  };
  const setUploadProgress = (pct, bytesText) => {
    const bar = body.querySelector('#ml-studio-import-bar');
    if (bar) bar.setAttribute('value', String(pct));
    const bytesEl = body.querySelector('#ml-studio-import-bytes');
    if (bytesEl) bytesEl.textContent = bytesText;
  };

  const runUpload = async () => {
    const file = state.file;
    if (!file) return;
    renderUploadProgress();

    // Hoisted i identyczne przez cały transfer, także po wznowieniu - serwer
    // odrzuca wznowienie z inną nazwą/liczbą chunków/rozmiarem. uploadId wolno
    // wymienić TYLKO gdy odłożony plik przepadł (pełny restart od zera).
    const filename = file.name || 'projekt.zip';
    const totalChunks = Math.max(1, Math.ceil(file.size / CHUNK_SIZE));
    state.uploadId = freshUploadId();

    let seq = 0;
    let attempt = 0;
    let sentBytes = 0;
    let complete = false;

    const pct = () => (file.size > 0 ? Math.min(100, Math.round((sentBytes / file.size) * 100)) : 100);
    const bytesText = () => `${formatFileSize(sentBytes)} / ${formatFileSize(file.size)}`;

    // Potwierdza `complete` z endpointu statusu, gdy wysłano już wszystkie chunki,
    // ale ostatni ack nie przyniósł flagi (utracony ack != niekompletne archiwum).
    const confirmComplete = async () => {
      try {
        const st = await ApiBinary.one('mlStudioProjectImportUploadStatusRequest', { uploadId: state.uploadId });
        return st.complete === true;
      } catch (_) {
        return false;
      }
    };

    while (!complete) {
      if (!modal.isConnected) return;

      // Wszystkie chunki już po stronie serwera (np. po wznowieniu seq z
      // receivedChunks) - potwierdź finalizację zamiast wysyłać pusty fragment.
      if (seq >= totalChunks) {
        complete = await confirmComplete();
        if (!modal.isConnected) return;
        if (complete) break;
        if (attempt >= IMPORT_RETRY_DELAYS_MS.length) {
          await cancelServerSide(state.uploadId);
          if (!modal.isConnected) return;
          renderPick(tr('pimport.not_confirmed', { count: IMPORT_RETRY_DELAYS_MS.length }));
          return;
        }
        const delay = IMPORT_RETRY_DELAYS_MS[attempt];
        attempt += 1;
        setUploadPhase(tr('pimport.finalizing'));
        await sleep(delay);
        continue;
      }

      const start = seq * CHUNK_SIZE;
      const end = Math.min(start + CHUNK_SIZE, file.size);
      let chunkBytes;
      try {
        // Leniwy odczyt: do RAM trafia TYLKO bieżący fragment (nigdy cały plik).
        chunkBytes = new Uint8Array(await file.slice(start, end).arrayBuffer());
      } catch (err) {
        if (!modal.isConnected) return;
        renderPick(tr('pimport.read_failed', { error: mlProblem(err, tr('pimport.read_error')) }));
        return;
      }

      try {
        const resp = await ApiBinary.one('mlStudioProjectImportUploadChunkRequest', {
          uploadId: state.uploadId, seq, totalChunks, filename, bytes: chunkBytes,
        });
        if (!modal.isConnected) return;
        // Postęp z prawdy serwera, nie z lokalnego licznika (ten może wyprzedzać
        // to, co faktycznie wylądowało po stronie serwera).
        seq = resp.receivedChunks ?? (seq + 1);
        sentBytes = resp.receivedBytes ?? end;
        complete = resp.complete === true;
        attempt = 0; // reset po każdym udanym chunku
        setUploadPhase(tr('pimport.uploading'));
        setUploadProgress(pct(), bytesText());
        // Gdy to był ostatni chunk bez flagi `complete`, finalizację potwierdza
        // strażnik na górze pętli (confirmComplete), nie wysyłając pustego chunku.
      } catch (err) {
        if (!modal.isConnected) return;
        // NIE ponawiaj tego samego seq na ślepo - serwer mógł dopisać chunk, zanim
        // transport padł. Zapytaj o prawdę serwera i wznów od receivedChunks.
        let st = null;
        try {
          st = await ApiBinary.one('mlStudioProjectImportUploadStatusRequest', { uploadId: state.uploadId });
        } catch (_) {
          st = null;
        }
        if (!modal.isConnected) return;
        if (st && st.complete === true) {
          sentBytes = st.receivedBytes ?? file.size;
          setUploadProgress(pct(), bytesText());
          complete = true;
          break;
        }
        if (st && st.exists === false) {
          // Odłożony plik przepadł - transfer trzeba zacząć od nowa. Plik zostaje
          // wybrany; startujemy od seq 0 ze świeżym uploadId.
          state.uploadId = freshUploadId();
          seq = 0; sentBytes = 0; attempt = 0;
          setUploadPhase(tr('pimport.restarting'));
          setUploadProgress(0, bytesText());
          continue;
        }
        let resumed = false;
        if (st && (st.receivedChunks != null)) {
          // Serwer zna postęp - wznów od jego pozycji i pokaż to uczciwie.
          seq = st.receivedChunks ?? seq;
          sentBytes = st.receivedBytes ?? seq * CHUNK_SIZE;
          setUploadProgress(pct(), bytesText());
          resumed = true;
        }
        if (attempt >= IMPORT_RETRY_DELAYS_MS.length) {
          await cancelServerSide(state.uploadId);
          if (!modal.isConnected) return;
          renderPick(tr('pimport.upload_aborted', { count: IMPORT_RETRY_DELAYS_MS.length }));
          return;
        }
        const delay = IMPORT_RETRY_DELAYS_MS[attempt];
        attempt += 1;
        const secs = Math.round(delay / 1000);
        setUploadPhase(resumed
          ? tr('pimport.resuming', { pct: pct(), attempt, max: IMPORT_RETRY_DELAYS_MS.length, secs })
          : tr('pimport.retrying', { attempt, max: IMPORT_RETRY_DELAYS_MS.length, secs }));
        await sleep(delay);
        if (!modal.isConnected) return;
        continue;
      }
    }

    if (!modal.isConnected) return;
    setUploadPhase(tr('pimport.analysing'));
    setUploadProgress(100, bytesText());
    await loadPreview();
  };

  const loadPreview = async () => {
    body.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
    footer.innerHTML = '';
    let preview;
    try {
      preview = await ApiBinary.one('mlStudioProjectImportPreviewRequest', { uploadId: state.uploadId });
    } catch (err) {
      if (!modal.isConnected) return;
      renderPick(tr('pimport.preview_failed', { error: mlProblem(err, tr('protocol_error_short')) }));
      return;
    }
    if (!modal.isConnected) return;
    state.preview = preview;
    renderPreview(preview);
  };

  // Etap 3: inwentarz paczki + wybór trybu importu (nowy projekt / scalenie).
  const renderPreview = (preview) => {
    const projName = preview.projectName ?? tr('unnamed');
    const projTypeSlug = preview.projectType ?? '-';
    const datasets = Array.isArray(preview.datasets) ? preview.datasets : [];
    const classes = Array.isArray(preview.classes) ? preview.classes : [];
    const hasModels = preview.hasModels === true;
    const hasHistory = preview.hasHistory === true;
    const totalBytes = preview.totalUncompressedBytes ?? 0;
    const missing = Array.isArray(preview.missingArtifacts)
      ? (preview.missingArtifacts) : [];
    const archiveVersion = preview.archiveVersion ?? '-';

    const classChips = classes.length
      ? classes.map((c) => `<tf-chip label="${escapeAttr(String(c))}"></tf-chip>`).join('')
      : `<span class="ml-studio-section-sub">${trh('pimport.no_classes')}</span>`;

    const missingText = missing.map((m) => {
      const path = m.path ?? '';
      const reason = m.reason ?? '';
      return reason ? `${path} - ${reason}` : String(path);
    }).join(' · ');
    const missingAlert = missing.length
      ? `<tf-alert tone="warning" title="${trh('pimport.missing_artifacts')}" message="${escapeAttr(missingText)}"></tf-alert>`
      : '';

    body.innerHTML = `
      ${missingAlert}
      <div class="ml-studio-section-card">
        <div class="ml-studio-section-card-head">
          <div class="title">${sprite('catalog')} ${escapeHtml(String(projName))}</div>
        </div>
        <div style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px">
          <tf-chip status="accent" icon="brain" label="${trh('pimport.chip_type', { type: projTypeSlug })}"></tf-chip>
          <tf-chip icon="database" label="${trh('pimport.chip_datasets', { count: datasets.length })}"></tf-chip>
          <tf-chip icon="grid-2x2" label="${trh('pimport.chip_classes', { count: classes.length })}"></tf-chip>
          ${hasModels ? `<tf-chip status="ok" icon="catalog" label="${trh('pimport.chip_models')}"></tf-chip>` : ''}
          ${hasHistory ? `<tf-chip status="ok" icon="clock" label="${trh('pimport.chip_history')}"></tf-chip>` : ''}
          <tf-chip icon="info" label="${trh('pimport.chip_version', { version: archiveVersion })}"></tf-chip>
          <tf-chip icon="cloud" label="${trh('pimport.chip_size', { size: formatFileSize(totalBytes) })}"></tf-chip>
        </div>
        <div id="ml-studio-import-datasets"></div>
        <div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:10px">${classChips}</div>
      </div>

      <div class="ml-studio-section-card" style="margin-top:12px">
        <div class="ml-studio-section-card-head"><div class="title">${sprite('play')} ${trh('pimport.how')}</div></div>
        <tf-segmented id="ml-studio-import-mode" value="new_project">
          <option value="new_project">${trh('pimport.mode_new')}</option>
          <option value="merge">${trh('pimport.mode_merge')}</option>
        </tf-segmented>
        <div id="ml-studio-import-mode-body" style="display:flex;flex-direction:column;gap:10px;margin-top:12px"></div>
      </div>
    `;

    const dsHost = body.querySelector('#ml-studio-import-datasets');
    if (dsHost) {
      if (!datasets.length) {
        dsHost.innerHTML = `<span class="ml-studio-section-sub">${trh('pimport.no_datasets')}</span>`;
      } else {
        const table = document.createElement('tf-table');
        table.setAttribute('variant', 'lined');
        table.innerHTML = `
          <tf-column key="name" label="${trh('col_dataset')}"></tf-column>
          <tf-column key="images" label="${trh('pimport.col_images')}" renderer="num"></tf-column>
          <tf-column key="annotations" label="${trh('pimport.col_annotations')}" renderer="num"></tf-column>
        `;
        table.rows = datasets.map((d) => ({
          name: d.name ? datasetName(d.name) : tr('unnamed'),
          images: Number(d.imageCount ?? 0),
          annotations: Number(d.annotationCount ?? 0),
        }));
        dsHost.appendChild(table);
      }
    }

    const modeBody = body.querySelector('#ml-studio-import-mode-body');
    const renderModeBody = (mode) => {
      if (!modeBody) return;
      if (mode === 'merge') {
        modeBody.innerHTML = `
          <tf-select id="ml-studio-import-target-project" label="${trh('pimport.target_project')}"></tf-select>
          <tf-select id="ml-studio-import-target-dataset" label="${trh('pimport.target_dataset')}"></tf-select>
          <p class="ml-studio-section-sub">${trh('pimport.merge_note')}</p>
        `;
        const projSel = modeBody.querySelector('#ml-studio-import-target-project');
        const dsSel = modeBody.querySelector('#ml-studio-import-target-dataset');
        const projOptions = projects.map((p) => ({ value: projectId(p), label: p.name || tr('unnamed') }));
        projSel?.setOptions(projOptions, projOptions.length ? projOptions[0].value : null);
        const loadTargetDatasets = async (targetPid) => {
          dsSel?.setOptions([{ value: '', label: I18n.t('common.loading') }]);
          try {
            const list = await listDatasets(targetPid);
            if (!modal.isConnected) return;
            const opts = list.map((d) => ({
              value: String(d.datasetId ?? ''),
              label: d.name || tr('unnamed'),
            }));
            dsSel?.setOptions(opts.length ? opts : [{ value: '', label: tr('pimport.no_project_datasets') }], opts.length ? opts[0].value : '');
          } catch (_) {
            if (!modal.isConnected) return;
            dsSel?.setOptions([{ value: '', label: tr('pimport.datasets_load_failed') }]);
          }
        };
        if (projOptions.length) loadTargetDatasets(projOptions[0].value);
        projSel?.addEventListener('change', (e) => loadTargetDatasets(e.detail.value));
      } else {
        modeBody.innerHTML = `
          <tf-input id="ml-studio-import-name" label="${trh('pimport.new_name')}" placeholder="${escapeAttr(String(projName))}"></tf-input>
          <p class="ml-studio-section-sub">${trh('pimport.new_note')}</p>
        `;
      }
    };
    renderModeBody('new_project');
    body.querySelector('#ml-studio-import-mode')?.addEventListener('change', (e) => renderModeBody(e.detail.value));

    footer.innerHTML = `
      <tf-button variant="ghost" icon="close" id="ml-studio-import-preview-cancel">${trh('pimport.cancel_import')}</tf-button>
      <tf-button variant="primary" icon="check" id="ml-studio-import-apply">${trh('pimport.apply')}</tf-button>
    `;
    footer.querySelector('#ml-studio-import-preview-cancel')?.addEventListener('click', async () => {
      await cancelServerSide(state.uploadId);
      closeModal();
    });
    footer.querySelector('#ml-studio-import-apply')?.addEventListener('click', runApply);
  };

  // Etap 4: zastosowanie importu + polling statusu joba.
  const renderApplyProgress = () => {
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:10px;padding:6px 0">
        <div class="ml-studio-export-progress-text" style="text-align:left" id="ml-studio-import-apply-phase">${trh('pimport.in_progress')}</div>
        <tf-progress-bar id="ml-studio-import-apply-bar" value="0" tone="accent"></tf-progress-bar>
        <div class="ml-studio-export-note" id="ml-studio-import-apply-bytes"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  const pollImport = (jobId) => {
    const tick = async () => {
      if (!modal.isConnected) return;
      let st;
      try {
        st = await ApiBinary.one('mlStudioProjectImportStatusRequest', { jobId });
      } catch (err) {
        if (!modal.isConnected) return;
        renderError(mlProblem(err, tr('rec.protocol_error')));
        return;
      }
      if (!modal.isConnected) return;
      const status = String(st.status || 'running');
      const phase = String(st.phase ?? '') || tr('pimport.in_progress');
      const bytesTotal = Number(st.bytesTotal ?? 0);
      const bytesDone = Number(st.bytesDone ?? 0);
      const filesTotal = Number(st.filesTotal ?? 0);
      const filesDone = Number(st.filesDone ?? 0);
      const pct = bytesTotal > 0
        ? Math.min(100, Math.round((bytesDone / bytesTotal) * 100))
        : (filesTotal > 0 ? Math.min(100, Math.round((filesDone / filesTotal) * 100)) : 0);
      const bytesText = bytesTotal > 0
        ? `${formatFileSize(bytesDone)} / ${formatFileSize(bytesTotal)}`
        : (filesTotal > 0 ? tr('pexport.files_progress', { done: filesDone, total: filesTotal }) : '');
      if (status === 'failed') {
        renderError(mlProblem(st.error, tr('pimport.failed')));
        return;
      }
      if (status === 'succeeded') {
        const phaseEl = body.querySelector('#ml-studio-import-apply-phase');
        if (phaseEl) phaseEl.textContent = tr('pimport.finished');
        const bar = body.querySelector('#ml-studio-import-apply-bar');
        if (bar) bar.setAttribute('value', '100');
        toast(tr('pimport.imported'), 'success');
        closeModal();
        loadAll();
        return;
      }
      const phaseEl = body.querySelector('#ml-studio-import-apply-phase');
      if (phaseEl) phaseEl.textContent = phase;
      const bar = body.querySelector('#ml-studio-import-apply-bar');
      if (bar) bar.setAttribute('value', String(pct));
      const bytesEl = body.querySelector('#ml-studio-import-apply-bytes');
      if (bytesEl) bytesEl.textContent = bytesText;
      setTimeout(tick, PROJECT_TRANSFER_POLL_MS);
    };
    tick();
  };

  const runApply = async () => {
    const mode = modal.querySelector('#ml-studio-import-mode')?.value || 'new_project';
    const payload = { uploadId: state.uploadId, mode };
    if (mode === 'merge') {
      const targetProjectId = modal.querySelector('#ml-studio-import-target-project')?.value || '';
      const targetDatasetId = modal.querySelector('#ml-studio-import-target-dataset')?.value || '';
      if (!targetProjectId) {
        toast(tr('pimport.target_required'), 'error');
        return;
      }
      payload.targetProjectId = targetProjectId;
      if (targetDatasetId) payload.targetDatasetId = targetDatasetId;
    } else {
      const nameOverride = (modal.querySelector('#ml-studio-import-name')?.value || '').trim();
      if (nameOverride) payload.nameOverride = nameOverride;
    }
    const applyBtn = footer.querySelector('#ml-studio-import-apply');
    if (applyBtn) applyBtn.setAttribute('disabled', '');
    let jobId;
    try {
      const resp = await ApiBinary.one('mlStudioProjectImportApplyRequest', payload);
      jobId = resp.jobId;
    } catch (err) {
      if (applyBtn) applyBtn.removeAttribute('disabled');
      // Uczciwość scalania: serwer odrzuca import, gdy archiwum deklaruje klasę,
      // której brak w celu - komunikat serwera pokazujemy DOSŁOWNIE, nie połykamy.
      toast(mlProblem(err, tr('pimport.start_failed')), 'error');
      return;
    }
    if (!jobId) {
      renderError(tr('rec.no_job_id'));
      return;
    }
    renderApplyProgress();
    pollImport(jobId);
  };

  const renderError = (message) => {
    body.innerHTML = `<div class="ml-studio-export-error">${sprite('alert')} <span>${escapeHtml(message || tr('pimport.failed'))}</span></div>`;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  renderPick();
}

// Strona źródłowa udostępniania: pokazuje bazowy URL manifestu projektu do
// wklejenia na drugiej instancji. Autoryzacją jest wyłącznie klucz API - URL
// NIE niesie żadnego tokenu (nie mintujemy tu podpisanych linków `?token=`).
function openProjectShareModal(project) {
  const pid = projectId(project);
  if (!pid) return;
  const manifestUrl = `${window.location.origin}/ml-studio/share/${pid}/manifest`;
  const projName = project.name || tr('unnamed');

  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'md');
  modal.setAttribute('title', `${tr('pshare.title')} - ${projName}`);
  modal.innerHTML = `
    <div slot="body">
      <p class="ml-studio-export-intro">${trh('pshare.intro')}</p>
      <div class="form-group">
        <tf-input id="ml-studio-project-share-url" label="${trh('vision.share_url_label')}" value="${escapeAttr(manifestUrl)}" readonly></tf-input>
      </div>
      <tf-alert tone="info" message="${trh('pshare.key_note')}"></tf-alert>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-project-share-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
      <tf-button variant="primary" icon="copy" id="ml-studio-project-share-copy">${trh('vision.copy_url')}</tf-button>
    </div>
  `;
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const close = () => { try { modal.remove(); } catch (_) {} };
  modal.querySelector('[data-project-share-close]')?.addEventListener('click', close);
  modal.addEventListener('close', close);
  modal.querySelector('#ml-studio-project-share-copy')?.addEventListener('click', () => {
    navigator.clipboard?.writeText(manifestUrl);
    toast(tr('vision.url_copied'), 'success');
  });
}

// Strona docelowa: import projektu bezpośrednio z URL manifestu innej instancji.
// Najpierw tani podgląd samego manifestu (bez pobierania archiwum), potem
// pełny import ze streamingiem pobierania. Klucz API nigdy nie trafia do logów
// ani do widocznego DOM po wpisaniu.
function openProjectRemoteImportModal() {
  const modal = document.createElement('tf-modal');
  modal.setAttribute('variant', 'modal');
  modal.setAttribute('size', 'lg');
  modal.setAttribute('title', tr('premote.title'));

  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.className = 'ml-studio-export-body';

  const footer = document.createElement('div');
  footer.setAttribute('slot', 'footer');
  footer.className = 'ml-studio-export-footer';

  modal.appendChild(body);
  modal.appendChild(footer);

  // Poświadczenia trzymamy w zmiennych domknięcia, nie w DOM: po wysłaniu
  // formularza znikają z widoku i nigdy nie są logowane.
  const state = { url: '', apiKey: '', nameOverride: '' };

  modal.addEventListener('close', () => modal.remove(), { once: true });
  const closeModal = () => {
    modal.removeAttribute('open');
    modal.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  };

  const renderError = (message) => {
    body.innerHTML = `<tf-alert tone="danger">${escapeHtml(message || tr('pimport.failed'))}</tf-alert>`;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>
      <tf-button variant="outline" icon="external-link" id="ml-studio-remote-back">${trh('premote.back_to_form')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    footer.querySelector('#ml-studio-remote-back')?.addEventListener('click', () => renderForm());
  };

  // Widok (a): URL + klucz API + opcjonalna nazwa. Przycisk "Importuj" startuje
  // import od razu - bez etapu podglądu. Zachowujemy wpisane wartości, gdy
  // wracamy tu po błędzie.
  const renderForm = () => {
    body.innerHTML = `
      <p class="ml-studio-export-intro">${trh('premote.intro')}</p>
      <div style="display:flex;flex-direction:column;gap:12px">
        <tf-input id="ml-studio-remote-url" label="${trh('premote.url_label')}" placeholder="${trh('premote.url_placeholder')}" value="${escapeAttr(state.url)}"></tf-input>
        <tf-input id="ml-studio-remote-key" type="password" label="${trh('premote.api_key')}" value="${escapeAttr(state.apiKey)}"></tf-input>
        <tf-input id="ml-studio-remote-name" label="${trh('pimport.new_name')}" value="${escapeAttr(state.nameOverride)}"></tf-input>
      </div>
      <div id="ml-studio-remote-form-msg" style="margin-top:10px"></div>
    `;
    footer.innerHTML = `
      <tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="download" id="ml-studio-remote-import">${trh('pimport.apply')}</tf-button>
    `;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
    footer.querySelector('#ml-studio-remote-import')?.addEventListener('click', runImport);
  };

  // Widok (b): postęp importu - fazy + pasek bajtów; spinner gdy bajtów brak.
  const renderImportProgress = () => {
    body.innerHTML = `
      <div style="display:flex;flex-direction:column;gap:10px;padding:6px 0">
        <div class="ml-studio-export-progress-text" style="text-align:left;display:flex;align-items:center;gap:8px" id="ml-studio-remote-phase-row">
          <tf-spinner id="ml-studio-remote-spinner"></tf-spinner>
          <span id="ml-studio-remote-phase">${trh('premote.connecting')}</span>
        </div>
        <tf-progress-bar id="ml-studio-remote-bar" value="0" tone="accent" hidden></tf-progress-bar>
        <div class="ml-studio-export-note" id="ml-studio-remote-bytes"></div>
      </div>
    `;
    footer.innerHTML = `<tf-button variant="ghost" data-transfer-close>${escapeHtml(I18n.t('common.close'))}</tf-button>`;
    footer.querySelector('[data-transfer-close]')?.addEventListener('click', () => closeModal());
  };

  // Mapowanie faz backendu na etykiety. Faza importu (rozpakowanie/zapis do DB)
  // może przyjść pod różnymi nazwami zawierającymi "import".
  const phaseLabel = (phase) => {
    const p = String(phase || '').toLowerCase();
    if (p === 'connecting' || p === 'connect') return tr('premote.connecting');
    if (p === 'downloading' || p === 'download') return tr('premote.downloading');
    return tr(p ? 'premote.importing' : 'premote.connecting');
  };

  const pollImport = (jobId) => {
    const tick = async () => {
      if (!modal.isConnected) return;
      let st;
      try {
        st = await ApiBinary.one('mlStudioRemoteImportStatusRequest', { jobId });
      } catch (err) {
        if (!modal.isConnected) return;
        renderError(mlProblem(err, tr('rec.protocol_error')));
        return;
      }
      if (!modal.isConnected) return;
      const status = String(st.status || 'running');
      const phase = String(st.phase ?? '');
      const bytesTotal = Number(st.bytesTotal ?? 0);
      const bytesDone = Number(st.bytesDone ?? 0);
      const pct = bytesTotal > 0 ? Math.min(100, Math.round((bytesDone / bytesTotal) * 100)) : 0;
      const bytesText = bytesTotal > 0 ? `${formatFileSize(bytesDone)} / ${formatFileSize(bytesTotal)}` : '';
      if (status === 'failed') {
        // Błędy zdalne (zły klucz = denied, nieosiągalny host, niezgodność sha
        // lub klas) przechodzą tu i pokazujemy je dosłownie.
        renderError(mlProblem(st.error, tr('pimport.failed')));
        return;
      }
      if (status === 'succeeded') {
        body.innerHTML = `<tf-alert tone="success">${trh('premote.imported')}</tf-alert>`;
        toast(tr('premote.imported'), 'success');
        closeModal();
        loadAll();
        return;
      }
      const phaseEl = body.querySelector('#ml-studio-remote-phase');
      if (phaseEl) phaseEl.textContent = phaseLabel(phase);
      const bar = body.querySelector('#ml-studio-remote-bar');
      const spinner = body.querySelector('#ml-studio-remote-spinner');
      const bytesEl = body.querySelector('#ml-studio-remote-bytes');
      // Bajty znane → pasek postępu; nieznane (build/łączenie/import) → spinner.
      if (bytesTotal > 0) {
        if (bar) { bar.removeAttribute('hidden'); bar.setAttribute('value', String(pct)); }
        if (spinner) spinner.setAttribute('hidden', '');
      } else {
        if (bar) bar.setAttribute('hidden', '');
        if (spinner) spinner.removeAttribute('hidden');
      }
      if (bytesEl) bytesEl.textContent = bytesText;
      setTimeout(tick, PROJECT_TRANSFER_POLL_MS);
    };
    tick();
  };

  const runImport = async () => {
    state.url = String(modal.querySelector('#ml-studio-remote-url')?.value || '').trim();
    state.apiKey = String(modal.querySelector('#ml-studio-remote-key')?.value || '').trim();
    state.nameOverride = String(modal.querySelector('#ml-studio-remote-name')?.value || '').trim();

    const msg = body.querySelector('#ml-studio-remote-form-msg');
    const showMsg = (text) => { if (msg) msg.innerHTML = `<tf-alert tone="danger">${escapeHtml(text)}</tf-alert>`; };
    if (!/^https:\/\/\S+/i.test(state.url)) {
      showMsg(tr('premote.url_invalid'));
      return;
    }
    if (!state.apiKey) {
      showMsg(tr('premote.api_key_required'));
      return;
    }

    const payload = { url: state.url, apiKey: state.apiKey };
    if (state.nameOverride) payload.nameOverride = state.nameOverride;
    const importBtn = footer.querySelector('#ml-studio-remote-import');
    if (importBtn) importBtn.setAttribute('disabled', '');
    let jobId;
    try {
      const resp = await ApiBinary.one('mlStudioRemoteImportStartRequest', payload);
      jobId = resp.jobId;
    } catch (err) {
      if (!modal.isConnected) return;
      if (importBtn) importBtn.removeAttribute('disabled');
      showMsg(mlProblem(err, tr('pimport.start_failed')));
      return;
    }
    if (!jobId) {
      renderError(tr('rec.no_job_id'));
      return;
    }
    renderImportProgress();
    pollImport(jobId);
  };

  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  renderForm();
}

// =============================================================================
// Zakładka "Treningi" - historia jobów treningowych projektu. Klik w wiersz
// pokazuje pod tabelą KPI wybranego runa i krzywą loss z metrics_history
// (mlStudioFtTrainStatusRequest działa dla KAŻDEGO runa, też zakończonego).
// =============================================================================

function renderRunsTab(panel, p, { selectTab } = {}) {
  const pid = projectId(p);
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  ApiBinary.one('mlStudioTrainingRunsListRequest', { projectId: pid })
    .then((resp) => {
      const runs = Array.isArray(resp.runs) ? resp.runs : [];
      panel.innerHTML = '';
      if (!runs.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'brain');
        empty.setAttribute('title', tr('runs.empty'));
        empty.setAttribute('message', tr(canEditProject(p) ? 'runs.empty_message' : 'runs.empty_view'));
        panel.appendChild(empty);
        return;
      }

      const card = document.createElement('div');
      card.className = 'ml-studio-section-card';
      card.innerHTML = `
        <div class="ml-studio-section-card-head">
          <div class="title">${sprite('clock')} ${trh('tab.runs')} <span class="ml-studio-section-sub">${trh('runs.sub')}</span></div>
        </div>
        <div id="ml-studio-runs-table"></div>
      `;
      panel.appendChild(card);

      // Sekcja szczegółów wybranego runa - wypełniana po kliknięciu wiersza.
      const detail = document.createElement('div');
      detail.id = 'ml-studio-run-detail';
      detail.hidden = true;
      panel.appendChild(detail);

      const table = document.createElement('tf-table');
      table.setAttribute('variant', 'lined');
      table.innerHTML = `
        <tf-column key="run" label="${escapeAttr(I18n.t('common.name'))}" renderer="html"></tf-column>
        <tf-column key="kind" label="${trh('runs.col_track')}"></tf-column>
        <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="html"></tf-column>
        <tf-column key="started" label="${trh('runs.col_start')}"></tf-column>
        <tf-column key="finished" label="${trh('runs.col_end')}"></tf-column>
        <tf-column key="actions" label="" renderer="html"></tf-column>
      `;
      table.rows = runs.map((r) => {
        const runId = String(r.runId ?? '');
        const b = runBadge(r.status);
        const finished = r.finishedAt;
        const kind = runKind(r);
        const activeRun = ACTIVE_RUN_STATUSES.includes(String(r.status || ''));
        // Trwający job: podgląd na żywo + anulowanie wprost z listy. Bez tego
        // jedyne wejście w postęp ginęło po wyjściu z zakładki Trening.
        const actions = activeRun
          ? `<div class="tf-toolbar" style="gap:6px;margin:0">
               <tf-button variant="outline" size="sm" icon="cpu" data-live="${escapeAttr(runId)}">${escapeHtml(I18n.t('common.preview'))}</tf-button>
               ${canEditProject(p) ? `<tf-button variant="danger" size="sm" icon="close" data-cancel="${escapeAttr(runId)}">${escapeHtml(I18n.t('common.cancel'))}</tf-button>` : ''}
             </div>`
          : '';
        return {
          runId,
          runKind: kind,
          activeRun,
          name: runName(r),
          run: `<div class="tf-table__cell-title">${escapeHtml(runName(r))}</div>${r.modelName && r.datasetName ? `<div class="tf-table__cell-sub">${escapeHtml(datasetName(r.datasetName))}</div>` : ''}`,
          kind: trainKindLabel(kind),
          status: `<tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge>`,
          started: formatRelative(r.startedAt),
          finished: finished ? formatRelative(finished) : '-',
          actions,
        };
      });
      table.addEventListener('row-click', (e) => {
        const row = e.detail?.row;
        if (row?.runId) renderRunDetail(detail, row.runId, row.name);
      });
      // Delegacja na kontenerze: przyciski żyją w komórkach tabeli, które
      // tf-table renderuje jako HTML (bez własnych handlerów).
      const tableHost = byId('ml-studio-runs-table');
      tableHost?.addEventListener('click', async (e) => {
        const liveBtn = e.target?.closest?.('[data-live]');
        if (liveBtn) {
          e.stopPropagation();
          const runId = liveBtn.getAttribute('data-live');
          const row = runs.find((r) => String(r.runId ?? '') === runId);
          // Podgląd żyje w zakładce Trening - tam jest widok live i jego polling.
          if (selectTab) selectTab('Trening', { runId, kind: runKind(row || {}) });
          return;
        }
        const cancelBtn = e.target?.closest?.('[data-cancel]');
        if (!cancelBtn) return;
        e.stopPropagation();
        if (!(await confirmDialog({
          title: tr('train.cancel_title'),
          lead: tr('train.cancel_lead'),
          consequences: [tr('train.cancel_c1'), tr('train.cancel_c2'), tr('train.cancel_c3')],
          confirmLabel: tr('train.cancel'),
          cancelLabel: tr('train.cancel_keep'),
          variant: 'danger',
        }))) return;
        cancelBtn.setAttribute('disabled', '');
        try {
          const resp = await ApiBinary.one('mlStudioTrainCancelRequest', {
            runId: cancelBtn.getAttribute('data-cancel'),
          });
          toast(tr(resp.cancelled === false ? 'train.already_finished' : 'runs.cancel_requested'), resp.cancelled === false ? 'info' : 'success');
        } catch (err) {
          cancelBtn.removeAttribute('disabled');
          toast(tr('train.cancel_failed', { error: mlProblem(err) }), 'error', 9000);
          return;
        }
        renderRunsTab(panel, p, { selectTab });
      });
      tableHost?.appendChild(table);
    })
    .catch((err) => {
      panel.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('runs.load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      panel.appendChild(empty);
    });
}

// Szczegóły wybranego runa: status + KPI (train/eval loss, krok) + krzywa loss.
// Reużywa renderLossChart (ten sam helper co live trening FT).
function renderRunDetail(host, runId, name) {
  host.hidden = false;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  ApiBinary.one('mlStudioFtTrainStatusRequest', { runId })
    .then((st) => {
      const status = String(st.status || 'running');
      const progress = ftProgress(st);
      const trainLoss = st.trainLoss;
      const evalLoss = st.evalLoss;
      const curve = Array.isArray(st.lossCurve) ? (st.lossCurve) : [];
      const b = runBadge(status);
      host.innerHTML = `
        <div class="ml-studio-section-card">
          <div class="ml-studio-section-card-head">
            <div class="title">${sprite('brain')} ${escapeHtml(name)} <tf-badge tone="${b.tone}" value="${escapeAttr(b.label)}"></tf-badge></div>
          </div>
          ${progress.steps === '-' && progress.label ? `<div class="ml-studio-ft-progress-meta">${escapeHtml(progress.label)}</div>` : ''}
          <div class="ml-studio-ft-kpi-grid">
            <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.loss_train')}</div><div class="val">${trainLoss != null ? Number(trainLoss).toFixed(4) : '-'}</div></div>
            <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.loss_eval')}</div><div class="val">${evalLoss != null ? Number(evalLoss).toFixed(4) : '-'}</div></div>
            <div class="ml-studio-ft-kpi"><div class="lbl">${trh('train.kpi_step')}</div><div class="val">${progress.steps}</div></div>
          </div>
          <div class="ml-studio-ft-chart-wrap">
            <div class="ml-studio-ft-chart-head">
              <span class="ml-studio-ft-chart-title">${trh('train.loss_curve')}</span>
              <span class="ml-studio-ft-chart-legend">
                <span class="lg"><span class="sw train"></span>${trh('train.line_train')}</span>
                <span class="lg"><span class="sw eval"></span>${trh('train.line_eval')}</span>
              </span>
            </div>
            ${renderLossChart(curve)}
          </div>
        </div>
      `;
    })
    .catch((err) => {
      host.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('runs.detail_load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      host.appendChild(empty);
    });
}

// Per-tab state lives on the panel element so re-entering the tab starts clean
// and concurrent projects never cross-talk.
function renderTrainTab(panel, pid) {
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  listDatasets(pid)
    .then((datasets) => renderTrainContent(panel, pid, datasets))
    .catch((err) => {
      panel.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('data.load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      panel.appendChild(empty);
    });
}

function renderTrainContent(panel, pid, datasets) {
  if (!datasets.length) {
    panel.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'database');
    empty.setAttribute('title', tr('tab_train.empty'));
    empty.setAttribute('message', tr('tab_train.empty_message'));
    panel.appendChild(empty);
    return;
  }

  panel.innerHTML = `
    <div class="ml-studio-train">
      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('star')} ${trh('tab_train.data_title')}
          <span class="ml-studio-data-hint">${trh('tab_train.data_hint')}</span>
        </div>
        <div class="ml-studio-train-pickers">
          <tf-select id="ml-studio-train-dataset" label="${trh('tab_train.dataset')}"></tf-select>
          <tf-select id="ml-studio-train-target" label="${trh('tab_train.target_column')}" disabled></tf-select>
          <tf-select id="ml-studio-train-task" label="${trh('tab_train.task_type')}" disabled>
            <option value="classification">${trh('train.task_classification')}</option>
            <option value="regression">${trh('train.task_regression')}</option>
          </tf-select>
        </div>
        <div id="ml-studio-train-callout"></div>
      </section>

      <section class="ml-studio-data-card">
        <div class="ml-studio-data-head">${sprite('cpu')} ${trh('tab_train.engine_title')}
          <span class="ml-studio-data-hint">${trh('tab_train.engine_hint')}</span>
        </div>
        <div class="ml-studio-train-engine-grid" id="ml-studio-train-engine-grid">
          <button type="button" class="ml-studio-train-engine-card selected" data-engine="rust" aria-pressed="true">
            <div class="ml-studio-train-engine-ico">${sprite('cpu')}</div>
            <div class="ml-studio-train-engine-body">
              <div class="ml-studio-train-engine-title">${trh('tab_train.engine_rust')}</div>
              <p class="ml-studio-train-engine-text">${trh('tab_train.engine_rust_text')}</p>
              <div class="ml-studio-train-engine-tags">
                <tf-chip status="accent" label="Rust"></tf-chip>
                <tf-chip status="info" label="${trh('train.on_device')}"></tf-chip>
                <tf-chip status="info" label="${trh('tab_train.no_gpu')}"></tf-chip>
              </div>
            </div>
          </button>
          <button type="button" class="ml-studio-train-engine-card" data-engine="autogluon" aria-pressed="false" disabled>
            <div class="ml-studio-train-engine-ico ml-studio-train-engine-ico-automl">${sprite('sparkle')}</div>
            <div class="ml-studio-train-engine-body">
              <div class="ml-studio-train-engine-title">AutoML (AutoGluon)</div>
              <p class="ml-studio-train-engine-text">${trh('tab_train.engine_automl_text')}</p>
              <div class="ml-studio-train-engine-tags">
                <tf-chip status="accent" label="AutoML"></tf-chip>
                <tf-chip status="info" label="Python"></tf-chip>
                <tf-chip status="info" label="GPU/CPU"></tf-chip>
              </div>
              <div class="ml-studio-train-engine-hint" id="ml-studio-train-engine-hint" hidden></div>
            </div>
          </button>
        </div>
        <div id="ml-studio-train-copy"></div>
        <div class="ml-studio-train-actions">
          <tf-button variant="primary" icon="play" id="ml-studio-train-run" disabled>${trh('tab.train')}</tf-button>
        </div>
      </section>

      <section class="ml-studio-data-card" id="ml-studio-train-result-card" hidden>
        <div class="ml-studio-data-head">${sprite('star')} ${trh('train.leaderboard')}
          <span class="ml-studio-data-hint" id="ml-studio-train-result-meta"></span>
        </div>
        <div id="ml-studio-train-best" class="ml-studio-detail-stats"></div>
        <div id="ml-studio-train-leaderboard"></div>
      </section>
    </div>
  `;

  // Local selection state - datasetId / its profile / chosen target column / task
  // / selected training engine ('rust' is always available, 'autogluon' only when
  // the AutoGluon service is running in the mesh). `held` is a copy that must not
  // be trained on yet, `running` a training that has not answered.
  const state = { datasetId: '', profile: null, target: '', task: 'classification', engine: 'rust', held: false, running: false };

  const datasetSel = byId('ml-studio-train-dataset');
  const targetSel = byId('ml-studio-train-target');
  const taskSel = byId('ml-studio-train-task');
  const runBtn = byId('ml-studio-train-run');
  const syncRun = () => runBtn?.toggleAttribute('disabled', !state.target || state.held || state.running);
  const follow = followCopy(byId('ml-studio-train-copy'), (hold) => { state.held = hold; syncRun(); });
  const checkDataset = () => follow(datasets.find((d) => String(d.datasetId) === state.datasetId), state.engine);

  datasetSel?.setOptions(
    datasets.map((d) => ({
      value: String(d.datasetId ?? ''),
      label: d.name || tr('unnamed'),
    })),
    null,
  );
  // Leave the dataset unselected until the user picks one, so the target picker
  // never shows columns from an arbitrary first dataset.
  datasetSel && (datasetSel.value = '');

  const resetTarget = () => {
    state.target = '';
    state.task = 'classification';
    targetSel?.setOptions([], null);
    targetSel?.setAttribute('disabled', '');
    taskSel?.setAttribute('disabled', '');
    syncRun();
    const callout = byId('ml-studio-train-callout');
    if (callout) callout.innerHTML = '';
  };

  datasetSel?.addEventListener('change', async (e) => {
    const id = e.detail?.value || '';
    state.datasetId = id;
    state.profile = null;
    resetTarget();
    checkDataset();
    if (!id) return;
    try {
      const resp = await ApiBinary.one('mlStudioDatasetProfileRequest', { datasetId: id });
      state.profile = resp.profile || resp;
      const columns = Array.isArray(state.profile.columns) ? state.profile.columns : [];
      if (!columns.length) {
        toast(tr('tab_train.no_columns'), 'error');
        return;
      }
      targetSel?.setOptions(
        columns.map((c) => ({
          value: String(c.name ?? ''),
          label: `${c.name ?? ''} · ${columnTypeLabel(columnTypeSlug(c))}`,
        })),
        null,
      );
      targetSel.value = '';
      targetSel?.removeAttribute('disabled');
    } catch (err) {
      toast(tr('tab_train.profile_failed', { error: mlProblem(err) }), 'error', 9000);
    }
  });

  targetSel?.addEventListener('change', (e) => {
    const name = e.detail?.value || '';
    const columns = Array.isArray(state.profile?.columns) ? state.profile.columns : [];
    const col = columns.find((c) => String(c.name ?? '') === name);
    state.target = col ? name : '';
    syncRun();
    if (!col) return;
    // Auto-suggest the task from the detected column type; the select stays
    // editable so the user can override (e.g. treat an integer as a class).
    state.task = isRegressionColumn(col) ? 'regression' : 'classification';
    if (taskSel) {
      taskSel.value = state.task;
      taskSel.removeAttribute('disabled');
    }
    renderTrainCallout(col, state.task);
  });

  taskSel?.addEventListener('change', (e) => {
    state.task = e.detail?.value === 'regression' ? 'regression' : 'classification';
    const columns = Array.isArray(state.profile?.columns) ? state.profile.columns : [];
    const col = columns.find((c) => String(c.name ?? '') === state.target);
    if (col) renderTrainCallout(col, state.task);
  });

  setupEnginePicker(state, checkDataset);

  runBtn?.addEventListener('click', async () => {
    state.running = true;
    syncRun();
    await runTraining(pid, state, runBtn);
    state.running = false;
    syncRun();
    checkDataset();
  });
}

// Engine availability: AutoGluon runs as a mesh service (engine_id=autogluon-training,
// category=training). It is selectable only when at least one such service is in the
// 'running' state. The Rust engine is native and always available. The card stays
// disabled (with a hint pointing to Serwisy) until availability resolves; the backend
// still validates `engine`, so a stale/raced state degrades to a toast on Trenuj.
async function setupEnginePicker(state, changed) {
  const grid = byId('ml-studio-train-engine-grid');
  if (!grid) return;
  const autoCard = grid.querySelector('[data-engine="autogluon"]');
  const hint = byId('ml-studio-train-engine-hint');

  const select = (engine) => {
    state.engine = engine;
    grid.querySelectorAll('.ml-studio-train-engine-card').forEach((card) => {
      const on = card.dataset.engine === engine;
      card.classList.toggle('selected', on);
      card.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
  };

  grid.querySelectorAll('.ml-studio-train-engine-card').forEach((card) => {
    card.addEventListener('click', () => {
      if (card.hasAttribute('disabled')) return;
      select(card.dataset.engine);
      changed();
    });
  });

  // Resolve AutoGluon availability from the live service list. On any error we keep
  // the card disabled with a hint - the user can still train on Rust.
  try {
    const services = await ApiBinary.list('serviceListRequest', { arrayKey: 'services' });
    const running = (Array.isArray(services) ? services : []).some((s) =>
      (s.engineId || '') === 'autogluon-training'
      && (s.category || '') === 'training'
      && (s.status || '').toLowerCase() === 'running');
    if (running && autoCard) {
      autoCard.removeAttribute('disabled');
      if (hint) hint.hidden = true;
    } else if (autoCard) {
      autoCard.setAttribute('disabled', '');
      showEngineHint(hint, 'tab_train.automl_start_hint');
    }
  } catch (err) {
    if (autoCard) autoCard.setAttribute('disabled', '');
    showEngineHint(hint, 'tab_train.automl_check_failed');
  }
}

// Renders the "start the service in Services" hint with a real link into the
// Services module (SPA navigation, not an href the hash-less router would ignore).
// The sentence is escaped whole and the link is put in afterwards, so each
// language places it where its grammar needs it.
function showEngineHint(hint, key) {
  if (!hint) return;
  hint.hidden = false;
  const linkMark = '\u0000';
  const link = `<button type="button" class="ml-studio-train-engine-hint-link">${trh('tab_train.services_link')}</button>`;
  hint.innerHTML = `${sprite('info')} ${trh(key, { link: linkMark }).replace(linkMark, link)}`;
  hint.querySelector('.ml-studio-train-engine-hint-link')?.addEventListener('click', (e) => {
    e.stopPropagation();
    Router.navigate('services');
  });
}

// The callout is the provenance of "wykryto N klas": for a categorical target it
// lists the detected classes (value + count) read from the dataset profile; for a
// continuous numeric target it explains the regression fallback.
function renderTrainCallout(col, task) {
  const host = byId('ml-studio-train-callout');
  if (!host) return;
  const slug = columnTypeSlug(col);
  const typeLbl = columnTypeLabel(slug);
  const classes = Array.isArray(col.classes) ? col.classes : [];

  let body;
  if (task === 'classification' && classes.length) {
    const list = classes
      .map((c) => `<span class="ml-studio-train-class">${escapeHtml(String(c.value ?? ''))} <span class="ml-studio-train-class-n">(${formatNumber(c.count ?? 0)})</span></span>`)
      .join('');
    body = `
      <div class="ml-studio-train-callout-title">${sprite('info')} ${tr('tab_train.detected_category', { count: classes.length })}</div>
      <div class="ml-studio-train-classes">${list}</div>
      <div class="ml-studio-train-callout-note">${tr('tab_train.note_classes')}</div>
    `;
  } else if (task === 'classification') {
    const uniqueCount = col.uniqueCount ?? 0;
    body = `
      <div class="ml-studio-train-callout-title">${sprite('info')} ${tr('tab_train.detected_unique', { type: escapeHtml(typeLbl), n: escapeHtml(formatNumber(uniqueCount)), count: Number(uniqueCount) })}</div>
      <div class="ml-studio-train-callout-note">${tr('tab_train.note_unique')}</div>
    `;
  } else {
    body = `
      <div class="ml-studio-train-callout-title">${sprite('info')} ${tr('tab_train.detected_continuous', { type: escapeHtml(typeLbl) })}</div>
      <div class="ml-studio-train-callout-note">${tr('tab_train.note_regression')}</div>
    `;
  }
  host.innerHTML = `<div class="ml-studio-train-callout">${body}</div>`;
}

// The answer comes when the models are ready: Core gives AutoML ten minutes.
const TABULAR_TRAIN_MS = 11 * 60_000;

async function runTraining(pid, state, runBtn) {
  if (!state.datasetId || !state.target) {
    toast(tr('tab_train.select_required'), 'error');
    return;
  }
  runBtn.setAttribute('loading', '');
  if (state.engine === 'autogluon') {
    toast(tr('tab_train.automl_wait'), 'info');
  }
  try {
    const resp = await ApiBinary.action('mlStudioTabularTrainRequest', {
      projectId: pid,
      datasetId: state.datasetId,
      targetColumn: state.target,
      task: state.task,
      engine: state.engine,
    }, { timeoutMs: TABULAR_TRAIN_MS });
    renderLeaderboard(resp, state);
    toast(tr('tab_train.finished'), 'success');
  } catch (err) {
    toast(tr('tab_train.failed', { error: mlProblem(err) }), 'error', 9000);
  } finally {
    runBtn.removeAttribute('loading');
  }
}

function fmtMetric(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) return '-';
  return n.toLocaleString(I18n.getLanguage(), { minimumFractionDigits: 3, maximumFractionDigits: 3 });
}

function fmtSecs(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) return '-';
  return `${n.toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 1 })} s`;
}

function renderLeaderboard(resp, state) {
  const card = byId('ml-studio-train-result-card');
  const meta = byId('ml-studio-train-result-meta');
  const bestHost = byId('ml-studio-train-best');
  const host = byId('ml-studio-train-leaderboard');
  if (!card || !host) return;
  card.hidden = false;

  const isRegression = state.task === 'regression';
  const bestModelId = String(resp.bestModelId ?? '');
  let rows = Array.isArray(resp.leaderboard) ? resp.leaderboard.slice() : [];

  // Sort best-first: by F1 (classification) or by lowest RMSE (regression).
  rows.sort((a, b) => {
    if (isRegression) {
      return Number(a.rmse ?? a.RMSE ?? Infinity) - Number(b.rmse ?? b.RMSE ?? Infinity);
    }
    return Number(b.f1Macro ?? 0) - Number(a.f1Macro ?? 0);
  });

  const modelId = (m) => String(m.modelId ?? m.modelName ?? '');
  const best = rows.find((m) => bestModelId && modelId(m) === bestModelId) || rows[0];

  if (meta) {
    meta.textContent = tr('tab_train.result_meta', { count: rows.length, target: state.target, task: taskLabel(state.task) });
  }

  if (bestHost) {
    bestHost.innerHTML = '';
    if (best) {
      const name = String(best.modelName ?? '-');
      const cards = isRegression
        ? `<tf-stat-card label="${trh('tab_train.best_model')}" value="${escapeAttr(name)}" icon="star"></tf-stat-card>
           <tf-stat-card label="RMSE" value="${escapeAttr(fmtMetric(best.rmse ?? best.RMSE))}" icon="bar-chart"></tf-stat-card>
           <tf-stat-card label="${trh('tab_train.train_time')}" value="${escapeAttr(fmtSecs(best.trainSecs))}" icon="clock"></tf-stat-card>`
        : `<tf-stat-card label="${trh('tab_train.best_model')}" value="${escapeAttr(name)}" icon="star"></tf-stat-card>
           <tf-stat-card label="${trh('tab_train.accuracy')}" value="${escapeAttr(fmtMetric(best.accuracy))}" icon="check"></tf-stat-card>
           <tf-stat-card label="F1 (macro)" value="${escapeAttr(fmtMetric(best.f1Macro))}" icon="bar-chart"></tf-stat-card>
           <tf-stat-card label="${trh('tab_train.train_time')}" value="${escapeAttr(fmtSecs(best.trainSecs))}" icon="clock"></tf-stat-card>`;
      bestHost.innerHTML = cards;
    }
  }

  host.innerHTML = '';
  if (!rows.length) {
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('tab_train.no_results'));
    empty.setAttribute('message', tr('tab_train.no_results_message'));
    host.appendChild(empty);
    return;
  }

  const bestId = best ? modelId(best) : '';
  const table = document.createElement('tf-table');
  table.setAttribute('variant', 'lined');
  table.innerHTML = isRegression
    ? `
      <tf-column key="model" label="${trh('col_model')}" renderer="html"></tf-column>
      <tf-column key="framework" label="${trh('models.col_engine')}"></tf-column>
      <tf-column key="rmse" label="RMSE" renderer="num"></tf-column>
      <tf-column key="trainSecs" label="${trh('col_time')}" renderer="num"></tf-column>
    `
    : `
      <tf-column key="model" label="${trh('col_model')}" renderer="html"></tf-column>
      <tf-column key="framework" label="${trh('models.col_engine')}"></tf-column>
      <tf-column key="accuracy" label="${trh('tab_train.accuracy')}" renderer="num"></tf-column>
      <tf-column key="f1Macro" label="F1 (macro)" renderer="num"></tf-column>
      <tf-column key="trainSecs" label="${trh('col_time')}" renderer="num"></tf-column>
    `;
  table.rows = rows.map((m) => {
    const name = String(m.modelName ?? '-');
    const isBest = bestId && modelId(m) === bestId;
    const nameHtml = isBest
      ? `<span class="ml-studio-train-best-row">${sprite('star')} <strong>${escapeHtml(name)}</strong> <tf-chip status="accent" label="${trh('tab_train.best_chip')}"></tf-chip></span>`
      : `<span>${escapeHtml(name)}</span>`;
    const row = {
      model: nameHtml,
      framework: String(m.framework ?? '-') || '-',
      trainSecs: fmtSecs(m.trainSecs),
    };
    if (isRegression) {
      row.rmse = fmtMetric(m.rmse ?? m.RMSE);
    } else {
      row.accuracy = fmtMetric(m.accuracy);
      row.f1Macro = fmtMetric(m.f1Macro);
    }
    return row;
  });
  host.appendChild(table);
}

// =============================================================================
// Sharing screen (p02) - members table, invite form, role legend.
// Owner-only controls (invite / remove / role change) are gated by the
// project's isOwner flag confirmed against the current user's membership.
// =============================================================================

async function showShare(pid) {
  detailProjectId = pid;
  const host = byId('ml-studio-share');
  if (!host) return;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

  try {
    const [detailResp, membersResp] = await Promise.all([
      ApiBinary.one('mlStudioProjectDetailRequest', { projectId: pid }),
      ApiBinary.one('mlStudioProjectMembersListRequest', { projectId: pid }),
      ensureProjectTypes(),
      ensureCurrentUser(),
    ]);
    const project = detailResp.project || {};
    const members = Array.isArray(membersResp.members) ? membersResp.members : [];
    renderShare(host, project, members);
  } catch (err) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('share.load_failed'));
    empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
    const back = document.createElement('tf-button');
    back.setAttribute('variant', 'primary');
    back.textContent = tr('share.back_to_project');
    back.addEventListener('click', () => Router.navigate('ml-studio', { projectId: pid }));
    empty.appendChild(back);
    host.appendChild(empty);
    toast(`ML Studio: ${mlProblem(err)}`, 'error');
  }
}

function renderShare(host, project, members) {
  const pid = projectId(project);
  const slug = projectType(project);
  const isOwner = isOwnerProject(project);
  const memberCount = members.filter((m) => String(m.status || 'active').toLowerCase() === 'active').length;
  const pendingCount = members.filter((m) => String(m.status || '').toLowerCase() === 'invited').length;

  host.innerHTML = `
    <div class="ml-studio-detail-top">
      <tf-button variant="ghost" icon="chevron-left" id="ml-studio-share-back">${trh('share.back_to_project')}</tf-button>
    </div>

    <tf-detail-header
      title="${trh('share.title', { name: project.name || tr('unnamed') })}"
      subtitle="${trh('share.subtitle')}"
      icon="${escapeAttr(typeIcon(slug))}">
      <span slot="badges">
        <tf-badge tone="${isOwner ? 'accent' : 'info'}" value="${escapeAttr(isOwner ? tr('list.owner_you') : roleLabel(projectRole(project)))}"></tf-badge>
        <tf-badge tone="info" value="${trh('share.member_count', { count: memberCount })}"></tf-badge>
        ${pendingCount ? `<tf-badge tone="warning" value="${trh('share.pending_count', { count: pendingCount })}"></tf-badge>` : ''}
      </span>
    </tf-detail-header>

    <section class="ml-studio-share-card">
      <div class="ml-studio-share-head">${sprite('users')} ${trh('share.members_title')}</div>
      <tf-table id="ml-studio-members" variant="lined">
        <tf-column key="user" label="${trh('share.col_user')}" renderer="html"></tf-column>
        <tf-column key="role" label="${trh('share.col_role')}" renderer="html"></tf-column>
        <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="html"></tf-column>
        <tf-column key="invitedBy" label="${trh('share.col_added_by')}"></tf-column>
        <tf-column key="createdAt" label="${trh('col_date')}"></tf-column>
      </tf-table>
    </section>

    ${isOwner ? inviteSection() : ''}

    <section class="ml-studio-share-card">
      <div class="ml-studio-share-head">${sprite('info')} ${trh('share.roles_title')}</div>
      <div class="ml-studio-role-legend">
        ${roleLegendItem('owner', tr('share.role_owner_desc'))}
        ${roleLegendItem('editor', tr('share.role_editor_desc'))}
        ${roleLegendItem('viewer', tr('share.role_viewer_desc'))}
      </div>
      ${isOwner ? '' : `<p class="ml-studio-share-hint">${sprite('info')} ${trh('share.owner_only')}</p>`}
    </section>
  `;

  byId('ml-studio-share-back')?.addEventListener('click', () => Router.navigate('ml-studio', { projectId: pid }));

  renderMembersTable(pid, project, members, isOwner);
  if (isOwner) bindInviteForm(pid);
}

function inviteSection() {
  return `
    <section class="ml-studio-share-card">
      <div class="ml-studio-share-head">${sprite('mail')} ${trh('share.invite_title')}</div>
      <tf-person-picker id="ml-studio-invite-user" label="${trh('share.person')}" placeholder="${trh('share.person_placeholder')}"></tf-person-picker>
      <p class="ml-studio-share-hint">${sprite('info')} ${trh('share.person_hint')}</p>
      <div class="ml-studio-invite-row">
        <tf-select id="ml-studio-invite-role" label="${trh('share.col_role')}" value="editor">
          <option value="editor">${trh('role.editor')}</option>
          <option value="viewer">${trh('role.viewer')}</option>
        </tf-select>
        <tf-button variant="primary" icon="send" id="ml-studio-invite-send">${trh('share.send_invite')}</tf-button>
      </div>
      <p class="ml-studio-share-hint">${sprite('info')} ${trh('share.invite_hint')}</p>
    </section>
  `;
}

function roleLegendItem(role, desc) {
  const tone = role === 'owner' ? 'accent' : 'info';
  return `
    <div class="ml-studio-role-item">
      <tf-chip status="${tone}" icon="${escapeAttr(ROLE_ICON[role])}" label="${escapeAttr(roleLabel(role))}"></tf-chip>
      <p class="ml-studio-role-desc">${escapeHtml(desc)}</p>
    </div>
  `;
}

function memberUserId(m) {
  return String(m.userId ?? '');
}

function renderMembersTable(pid, project, members, isOwner) {
  const table = byId('ml-studio-members');
  if (!table) return;
  const selfId = currentUserId();

  table.rows = members.map((m) => {
    const uid = memberUserId(m);
    const name = personName(m.displayName, uid);
    const role = String(m.role ?? '').toLowerCase();
    const status = String(m.status ?? 'active').toLowerCase();
    const isSelf = selfId && uid === selfId;

    const userHtml = `
      <div class="ml-studio-member-cell">
        <span class="ml-studio-member-id">${escapeHtml(name)}${isSelf ? ` <span class="ml-studio-member-self">${trh('you_suffix')}</span>` : ''}</span>
      </div>`;

    // Owner role is always a static badge; for the rest the owner gets an inline
    // tf-select to change the role, everyone else sees a read-only chip.
    let roleHtml;
    if (role === 'owner') {
      roleHtml = `<tf-chip status="accent" icon="crown" label="${trh('role.owner')}"></tf-chip>`;
    } else if (isOwner && status !== 'invited') {
      roleHtml = `<tf-select class="ml-studio-role-pick" data-user-id="${escapeAttr(uid)}" value="${escapeAttr(role || 'viewer')}">
          <option value="editor">${trh('role.editor')}</option>
          <option value="viewer">${trh('role.viewer')}</option>
        </tf-select>`;
    } else {
      roleHtml = `<tf-chip status="info" icon="${escapeAttr(ROLE_ICON[role] || 'eye')}" label="${escapeAttr(roleLabel(role))}"></tf-chip>`;
    }

    const statusHtml = status === 'invited'
      ? `<tf-chip status="warn" dot label="${trh('share.status_pending')}"></tf-chip>`
      : `<tf-chip status="ok" dot label="${trh('status.active')}"></tf-chip>`;

    return {
      _userId: uid,
      _role: role,
      _status: status,
      user: userHtml,
      role: roleHtml,
      status: statusHtml,
      invitedBy: m.invitedBy ? personName(m.invitedByName, m.invitedBy) : (role === 'owner' ? tr('share.creator') : '-'),
      createdAt: formatDate(m.createdAt),
    };
  });

  // The owner manages access; non-owners get a read-only table (no actions col).
  if (isOwner) {
    table.rowActions = (row, idx, currentRow) => {
      // Handlers read the row sitting in this slot at event time; an unchanged
      // actions cell is reused across re-renders, so `row` can be stale.
      const live = () => currentRow?.() ?? row;
      if (row._role === 'owner') {
        const note = document.createElement('span');
        note.className = 'ml-studio-member-note';
        note.textContent = tr('share.cannot_remove');
        return note;
      }
      const btn = document.createElement('tf-button');
      btn.setAttribute('variant', 'ghost');
      btn.setAttribute('icon', 'trash');
      btn.textContent = row._status === 'invited' ? tr('share.revoke') : I18n.t('common.delete');
      btn.addEventListener('click', () => removeMember(pid, live()._userId));
      return btn;
    };
  } else {
    table.rowActions = null;
  }

  // Inline role selects live in tf-table's (open) shadow DOM, so a single
  // delegated listener on the shadow root catches their bubbling `change`
  // CustomEvent (detail.value, tf-select.js:114-117) - host-level binding would
  // never see them across the shadow boundary.
  if (isOwner && table.shadowRoot && !table._mlRoleBound) {
    table._mlRoleBound = true;
    table.shadowRoot.addEventListener('change', (e) => {
      const sel = e.target?.closest?.('.ml-studio-role-pick');
      if (!sel) return;
      const uid = sel.dataset.userId;
      const role = e.detail?.value;
      if (uid && role) setMemberRole(pid, uid, role);
    });
  }
}

function bindInviteForm(pid) {
  const sendBtn = byId('ml-studio-invite-send');
  const picker = byId('ml-studio-invite-user');
  ApiBinary.one('mlStudioInviteCandidatesRequest', { projectId: pid }).then((resp) => {
    picker.items = (resp.users ?? []).map((user) => ({ id: user.userId, name: user.displayName, role: user.email }));
  }).catch((err) => toast(`${I18n.t('references.list_not_loaded')}: ${mlProblem(err)}`, 'error'));
  sendBtn?.addEventListener('click', async () => {
    const inviteeUserId = picker.value;
    const role = byId('ml-studio-invite-role')?.value || 'editor';
    if (!inviteeUserId) {
      toast(tr('share.person_required'), 'error');
      return;
    }
    sendBtn.setAttribute('loading', '');
    try {
      await ApiBinary.one('mlStudioProjectInviteRequest', { projectId: pid, inviteeUserId, role });
      toast(tr('share.invite_sent'), 'success');
      await showShare(pid);
    } catch (err) {
      sendBtn.removeAttribute('loading');
      toast(tr('share.invite_failed', { error: mlProblem(err) }), 'error');
    }
  });
}

async function removeMember(pid, userId) {
  try {
    await ApiBinary.one('mlStudioProjectMemberRemoveRequest', { projectId: pid, userId });
    toast(tr('share.member_removed'), 'success');
    await showShare(pid);
  } catch (err) {
    toast(tr('share.remove_failed', { error: mlProblem(err) }), 'error');
  }
}

async function setMemberRole(pid, userId, role) {
  try {
    await ApiBinary.one('mlStudioProjectMemberRoleSetRequest', { projectId: pid, userId, role });
    toast(tr('share.role_changed'), 'success');
    await showShare(pid);
  } catch (err) {
    toast(tr('share.role_change_failed', { error: mlProblem(err) }), 'error');
  }
}

// =============================================================================
// Mesh resource allocation (§11.3) - admin screen: pool of mesh nodes, allocate
// a resource to a subject (user/group/project), and the active grants table.
// Pool comes from MeshNodeListRequest; grants from the ML Studio backend.
// =============================================================================

const SUBJECT_KIND_LABEL_KEY = {
  user: 'res.subject_user',
  group: 'res.subject_group',
  project: 'col_project',
};
const RESOURCE_KIND_LABEL = {
  gpu: 'GPU',
  cpu: 'CPU',
  ram: 'RAM',
};

// Mesh node fields arrive snake_case over the wire (mesh.js reads vram_total_mb,
// gpus[].name); the §11.3 contract documents camelCase. Read both so the screen
// survives either casing.
function nodeIdOf(n) {
  return String(n.nodeId ?? '');
}
function nodeHostname(n) {
  return n.hostname || tr('res.unknown_node');
}
function nodeGpus(n) {
  return Array.isArray(n.gpus) ? n.gpus : [];
}

// Options with one label are told apart by a detail a person recognises (an
// address, an e-mail) or, without one, by a number - never by an id.
function distinctOptions(options) {
  const total = new Map();
  for (const { label } of options) total.set(label, (total.get(label) ?? 0) + 1);
  const seen = new Map();
  return options.map(({ value, label, detail }) => {
    if (total.get(label) === 1) return { value, label };
    const nr = (seen.get(label) ?? 0) + 1;
    seen.set(label, nr);
    return { value, label: `${label} (${detail || nr})` };
  });
}
function nodeOptions(nodes) {
  return distinctOptions(nodes.filter(nodeIdOf).map((n) => ({ value: nodeIdOf(n), label: nodeHostname(n), detail: n.ip })));
}
function gpuOptions(node) {
  return distinctOptions(nodeGpus(node).map((g, i) => ({
    value: String(g.uuid ?? i),
    label: `${gpuName(g)} · ${formatMbGb(gpuVramMb(g))}`,
  })));
}
function gpuName(g) {
  return g.name || g.model || '(GPU)';
}
function gpuVramMb(g) {
  return Number(g.vramTotalMb ?? 0);
}
function nodeCpuCount(n) {
  return Number(n.cpuCount ?? 0);
}
function nodeRamMb(n) {
  return Number(n.ramTotalMb ?? 0);
}

function formatMbGb(mb) {
  const n = Number(mb);
  if (!Number.isFinite(n) || n <= 0) return '-';
  if (n >= 1024) return `${(n / 1024).toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 1 })} GB`;
  return `${formatNumber(n)} MB`;
}

// The names behind a grant come from the mesh list. Without it the grants still
// render, with a neutral text where a name would stand.
async function loadResourceNodes() {
  resourceNodes = await ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }).catch(() => []);
}

async function showResourcesAdmin() {
  const host = byId('ml-studio-resources');
  if (!host) return;
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';

  await ensureCurrentUser();
  if (!isCurrentUserAdmin()) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'lock');
    empty.setAttribute('title', tr('res.admin_only'));
    empty.setAttribute('message', tr('res.admin_only_message'));
    const back = document.createElement('tf-button');
    back.setAttribute('variant', 'primary');
    back.textContent = tr('wizard.back_to_projects');
    back.addEventListener('click', () => Router.navigate('ml-studio'));
    empty.appendChild(back);
    host.appendChild(empty);
    return;
  }

  try {
    const [nodes, grantsResp] = await Promise.all([
      ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }),
      ApiBinary.one('mlStudioResourceGrantsListRequest'),
      ensureProjectTypes(),
    ]);
    if (!projects.length) {
      const projResp = await ApiBinary.one('mlStudioProjectsListRequest').catch(() => null);
      if (projResp) projects = Array.isArray(projResp.projects) ? projResp.projects : [];
    }
    resourceNodes = nodes;
    const grants = Array.isArray(grantsResp.grants) ? grantsResp.grants : [];
    renderResourcesAdmin(host, resourceNodes, grants);
  } catch (err) {
    host.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'alert');
    empty.setAttribute('title', tr('res.load_failed'));
    empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
    const back = document.createElement('tf-button');
    back.setAttribute('variant', 'primary');
    back.textContent = tr('wizard.back_to_projects');
    back.addEventListener('click', () => Router.navigate('ml-studio'));
    empty.appendChild(back);
    host.appendChild(empty);
    toast(`${tr('tab.resources')}: ${mlProblem(err)}`, 'error');
  }
}

function renderResourcesAdmin(host, nodes, grants) {
  const totalGpus = nodes.reduce((s, n) => s + nodeGpus(n).length, 0);

  host.innerHTML = `
    <div class="ml-studio-detail-top">
      <tf-button variant="ghost" icon="chevron-left" id="ml-studio-res-back">${trh('detail.back_projects')}</tf-button>
    </div>

    <tf-detail-header
      title="${trh('res.title')}"
      subtitle="${trh('res.subtitle')}"
      icon="host">
      <span slot="badges">
        <tf-badge tone="info" value="${trh('res.node_count', { count: nodes.length })}"></tf-badge>
        <tf-badge tone="accent" value="${totalGpus} GPU"></tf-badge>
      </span>
    </tf-detail-header>

    <section class="ml-studio-res-card">
      <div class="ml-studio-res-head">${sprite('host')} ${trh('res.pool_title')}</div>
      <div id="ml-studio-res-pool" class="ml-studio-res-pool"></div>
    </section>

    <section class="ml-studio-res-card">
      <div class="ml-studio-res-head">${sprite('plus')} ${trh('res.grant_title')}</div>
      <div class="ml-studio-res-form">
        <tf-select id="ml-studio-res-subject-kind" label="${trh('res.to_whom')}" value="project">
          <option value="user">${trh('res.subject_user')}</option>
          <option value="group">${trh('res.subject_group')}</option>
          <option value="project">${trh('col_project')}</option>
        </tf-select>
        <div id="ml-studio-res-subject-field"></div>
        <tf-select id="ml-studio-res-node" label="${trh('col_node')}"></tf-select>
        <tf-select id="ml-studio-res-kind" label="${trh('res.resource_kind')}" value="gpu">
          <option value="gpu">GPU</option>
          <option value="cpu">CPU</option>
          <option value="ram">RAM</option>
        </tf-select>
        <div id="ml-studio-res-ref-field"></div>
        <tf-input id="ml-studio-res-quota" label="${trh('res.quota')}" placeholder="${trh('example_value', { value: '1 GPU / 10 h / 8 GB' })}" hint="${trh('res.quota_hint')}"></tf-input>
        <tf-button variant="primary" icon="check" id="ml-studio-res-grant">${trh('res.grant')}</tf-button>
      </div>
    </section>

    <section class="ml-studio-res-card">
      <div class="ml-studio-res-head">${sprite('list')} ${trh('res.active_grants')}</div>
      <div id="ml-studio-res-grants"></div>
    </section>
  `;

  byId('ml-studio-res-back')?.addEventListener('click', () => Router.navigate('ml-studio'));

  renderResourcePool(byId('ml-studio-res-pool'), nodes);
  bindResourceForm(nodes);
  renderGrantsTable(byId('ml-studio-res-grants'), grants);
}

function renderResourcePool(pool, nodes) {
  if (!pool) return;
  if (!nodes.length) {
    pool.innerHTML = '';
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'host');
    empty.setAttribute('title', tr('res.no_nodes'));
    empty.setAttribute('message', tr('res.no_nodes_message'));
    pool.appendChild(empty);
    return;
  }

  pool.innerHTML = nodes.map((n) => {
    const gpus = nodeGpus(n);
    const gpuRows = gpus.length
      ? gpus.map((g) => `
          <div class="ml-studio-res-gpu">
            <span class="ml-studio-res-gpu-name">${sprite('chip')} ${escapeHtml(gpuName(g))}</span>
            <tf-chip status="info" label="${escapeAttr(formatMbGb(gpuVramMb(g)))} VRAM"></tf-chip>
          </div>`).join('')
      : `<div class="ml-studio-res-gpu ml-studio-res-gpu-empty">${sprite('info')} ${trh('res.no_gpu')}</div>`;
    return `
      <article class="ml-studio-res-node">
        <div class="ml-studio-res-node-top">
          <span class="ml-studio-res-node-name">${sprite('host')} ${escapeHtml(nodeHostname(n))}</span>
          <tf-badge tone="accent" value="${gpus.length} GPU"></tf-badge>
        </div>
        <div class="ml-studio-res-gpus">${gpuRows}</div>
        <div class="ml-studio-res-node-foot">
          <tf-chip status="ok" icon="cpu" label="${nodeCpuCount(n) || '-'} CPU"></tf-chip>
          <tf-chip status="ok" icon="ram" label="${escapeAttr(formatMbGb(nodeRamMb(n)))} RAM"></tf-chip>
        </div>
      </article>
    `;
  }).join('');
}

// Subject field lists the projects, people or groups of the chosen kind.
// Resource-ref field shows a GPU picker only when the selected node has GPUs and
// the resource kind is gpu.
function bindResourceForm(nodes) {
  const kindSel = byId('ml-studio-res-subject-kind');
  const nodeSel = byId('ml-studio-res-node');
  const resKindSel = byId('ml-studio-res-kind');

  if (nodeSel) {
    nodeSel.setOptions(nodeOptions(nodes), nodes.length ? nodeIdOf(nodes[0]) : null);
  }

  const subjectOptions = {
    project: async () => projects.map((p) => ({ value: projectId(p), label: p.name || tr('unnamed') })),
    user: async () => (await ApiBinary.action('iamListUsersRequest')).users
      .map((u) => ({ value: u.id, label: u.displayName || u.username, detail: u.email || u.username })),
    group: async () => (await ApiBinary.action('iamListGroupsRequest')).groups
      .map((g) => ({ value: g.id, label: groupName(g) })),
  };
  const renderSubjectField = async () => {
    const field = byId('ml-studio-res-subject-field');
    if (!field) return;
    const kind = kindSel?.value || 'project';
    field.innerHTML = `<tf-select id="ml-studio-res-subject" label="${trh(SUBJECT_KIND_LABEL_KEY[kind])}"></tf-select>`;
    const select = field.firstElementChild;
    try {
      const options = distinctOptions(await subjectOptions[kind]());
      // Another kind may have been picked while the list was on its way.
      if (select.isConnected) select.setOptions(options, options[0]?.value);
    } catch (err) {
      if (select.isConnected) toast(`${I18n.t('references.list_not_loaded')}: ${mlProblem(err)}`, 'error');
    }
  };

  const renderRefField = () => {
    const field = byId('ml-studio-res-ref-field');
    if (!field) return;
    const resKind = resKindSel?.value || 'gpu';
    const node = nodes.find((n) => nodeIdOf(n) === (nodeSel?.value || ''));
    const gpus = node ? gpuOptions(node) : [];
    if (resKind === 'gpu' && gpus.length) {
      const opts = gpus.map((o) => `<option value="${escapeAttr(o.value)}">${escapeHtml(o.label)}</option>`).join('');
      field.innerHTML = `<tf-select id="ml-studio-res-ref" label="${trh('res.gpu_card')}">${opts}</tf-select>`;
    } else {
      field.innerHTML = '';
    }
  };

  kindSel?.addEventListener('change', renderSubjectField);
  resKindSel?.addEventListener('change', renderRefField);
  nodeSel?.addEventListener('change', renderRefField);
  renderSubjectField();
  renderRefField();

  const grantBtn = byId('ml-studio-res-grant');
  grantBtn?.addEventListener('click', async () => {
    const subjectKind = kindSel?.value || 'project';
    const subjectId = byId('ml-studio-res-subject')?.value?.trim() || '';
    const nodeId = nodeSel?.value || '';
    const resourceKind = resKindSel?.value || 'gpu';
    const resourceRef = byId('ml-studio-res-ref')?.value || '';
    const quota = byId('ml-studio-res-quota')?.value?.trim() || '';
    if (!subjectId) {
      toast(tr('res.subject_required'), 'error');
      return;
    }
    if (!nodeId) {
      toast(tr('res.node_required'), 'error');
      return;
    }
    grantBtn.setAttribute('loading', '');
    try {
      await ApiBinary.one('mlStudioResourceGrantCreateRequest', {
        subjectKind, subjectId, nodeId, resourceKind, resourceRef, quota,
      });
      toast(tr('res.granted'), 'success');
      await showResourcesAdmin();
    } catch (err) {
      grantBtn.removeAttribute('loading');
      toast(tr('res.grant_failed', { error: mlProblem(err) }), 'error');
    }
  });
}

function grantNodeLabel(g) {
  return nodeOptions(resourceNodes).find((o) => o.value === g.nodeId)?.label ?? I18n.t('references.unavailable.nodes');
}

// The card by its name; the kind alone when the card is gone or out of sight.
function grantResourceLabel(g) {
  const kind = String(g.resourceKind ?? '').toLowerCase();
  const node = resourceNodes.find((n) => nodeIdOf(n) === g.nodeId);
  const card = kind === 'gpu' && node ? gpuOptions(node).find((o) => o.value === g.resourceRef) : null;
  return card?.label ?? (RESOURCE_KIND_LABEL[kind] || '-');
}

function grantResourceCell(g) {
  return `<span class="ml-studio-res-resource-cell">${sprite('host')} ${escapeHtml(grantNodeLabel(g))} · <strong>${escapeHtml(grantResourceLabel(g))}</strong></span>`;
}

function grantSubjectName(g) {
  if (g.subjectKind === 'user') return personName(g.subjectName, g.subjectId);
  return g.subjectName || tr(g.subjectKind === 'group' ? 'res.group_unavailable' : 'res.project_unavailable');
}

function renderGrantsTable(host, grants) {
  if (!host) return;
  host.innerHTML = '';
  if (!grants.length) {
    const empty = document.createElement('tf-empty-state');
    empty.setAttribute('icon', 'lock');
    empty.setAttribute('title', tr('res.no_grants'));
    empty.setAttribute('message', tr('res.no_grants_message'));
    host.appendChild(empty);
    return;
  }

  const table = document.createElement('tf-table');
  table.setAttribute('variant', 'lined');
  table.innerHTML = `
    <tf-column key="subject" label="${trh('res.col_subject')}" renderer="html"></tf-column>
    <tf-column key="resource" label="${trh('col_resource')}" renderer="html"></tf-column>
    <tf-column key="quota" label="${trh('col_limit')}"></tf-column>
    <tf-column key="grantedBy" label="${trh('res.col_granted_by')}"></tf-column>
    <tf-column key="createdAt" label="${trh('col_date')}"></tf-column>
  `;
  table.rows = grants.map((g) => {
    const kind = String(g.subjectKind ?? '').toLowerCase();
    const subjectHtml = `<span class="ml-studio-res-subject-cell"><tf-chip status="info" label="${escapeAttr(SUBJECT_KIND_LABEL_KEY[kind] ? tr(SUBJECT_KIND_LABEL_KEY[kind]) : (kind || '-'))}"></tf-chip> ${escapeHtml(grantSubjectName(g))}</span>`;
    return {
      _grantId: String(g.grantId ?? ''),
      subject: subjectHtml,
      resource: grantResourceCell(g),
      quota: g.quota ? String(g.quota) : '-',
      grantedBy: personName(g.grantedByName, g.grantedBy),
      createdAt: formatDate(g.createdAt),
    };
  });
  table.rowActions = (row, idx, currentRow) => {
    // The grant id must come from the row in this slot at event time - a reused
    // actions cell would otherwise revoke whatever grant was here first.
    const live = () => currentRow?.() ?? row;
    const btn = document.createElement('tf-button');
    btn.setAttribute('variant', 'ghost');
    btn.setAttribute('icon', 'trash');
    btn.textContent = tr('share.revoke');
    btn.addEventListener('click', () => revokeGrant(live()._grantId));
    return btn;
  };
  host.appendChild(table);
}

async function revokeGrant(grantId) {
  if (!grantId) return;
  try {
    await ApiBinary.one('mlStudioResourceGrantRevokeRequest', { grantId });
    toast(tr('res.revoked'), 'success');
    await showResourcesAdmin();
  } catch (err) {
    toast(tr('res.revoke_failed', { error: mlProblem(err) }), 'error');
  }
}

// Project detail "Zasoby" section - read-only view of the grants allocated to a
// project. Non-admins see a hint to ask an admin; admins get a shortcut to the
// allocation screen.
function renderResourcesTab(panel, pid) {
  panel.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  Promise.all([ApiBinary.one('mlStudioProjectResourcesRequest', { projectId: pid }), loadResourceNodes()])
    .then(([resp]) => {
      const grants = Array.isArray(resp.grants) ? resp.grants : [];
      panel.innerHTML = '';
      if (!grants.length) {
        const empty = document.createElement('tf-empty-state');
        empty.setAttribute('icon', 'host');
        empty.setAttribute('title', tr('res.project_empty'));
        empty.setAttribute('message', tr(isCurrentUserAdmin() ? 'res.project_empty_admin' : 'res.project_empty_user'));
        if (isCurrentUserAdmin()) {
          const btn = document.createElement('tf-button');
          btn.setAttribute('variant', 'primary');
          btn.setAttribute('icon', 'host');
          btn.textContent = tr('ov.go_to_resources');
          btn.addEventListener('click', () => Router.navigate('ml-studio', { admin: 'resources' }));
          empty.appendChild(btn);
        }
        panel.appendChild(empty);
        return;
      }
      const table = document.createElement('tf-table');
      table.setAttribute('variant', 'lined');
      table.innerHTML = `
        <tf-column key="resource" label="${trh('col_resource')}" renderer="html"></tf-column>
        <tf-column key="quota" label="${trh('col_limit')}"></tf-column>
        <tf-column key="grantedBy" label="${trh('res.col_granted_by')}"></tf-column>
        <tf-column key="createdAt" label="${trh('col_date')}"></tf-column>
      `;
      table.rows = grants.map((g) => ({
        resource: grantResourceCell(g),
        quota: g.quota ? String(g.quota) : '-',
        grantedBy: personName(g.grantedByName, g.grantedBy),
        createdAt: formatDate(g.createdAt),
      }));
      panel.appendChild(table);
    })
    .catch((err) => {
      panel.innerHTML = '';
      const empty = document.createElement('tf-empty-state');
      empty.setAttribute('icon', 'alert');
      empty.setAttribute('title', tr('res.project_load_failed'));
      empty.setAttribute('message', mlProblem(err, tr('protocol_error')));
      panel.appendChild(empty);
    });
}

// SQLite writes UTC without saying so. Read as local time, one dataset would
// carry two different hours here and in the data catalogue.
function parseDate(value) {
  return new Date(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}(:\d{2})?$/.test(value) ? `${value.replace(' ', 'T')}Z` : value);
}

function formatDate(value) {
  if (!value) return '-';
  const date = parseDate(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(I18n.getLanguage());
}

// Relative "X temu" label for the card footer (matches the mockup, which shows a
// single "edytowany 12 min temu" line). Falls back to absolute date for old rows.
function formatRelative(value) {
  if (!value) return '-';
  const date = parseDate(value);
  if (Number.isNaN(date.getTime())) return value;
  const diffSec = Math.round((Date.now() - date.getTime()) / 1000);
  if (diffSec < 60) return tr('time.just_now');
  const min = Math.floor(diffSec / 60);
  if (min < 60) return tr('time.minutes_ago', { count: min });
  const hours = Math.floor(min / 60);
  if (hours < 24) return tr('time.hours_ago', { count: hours });
  const days = Math.floor(hours / 24);
  if (days < 7) return tr('time.days_ago', { count: days });
  return date.toLocaleDateString(I18n.getLanguage());
}

export default MlStudioScreen;
