// =============================================================================
// File: modules/access-keys.js
// Purpose: "Dostęp i klucze API" admin screen. Four tabs:
//   - Klucze: API key list (type user/group/general, scope, sync) + create
//     wizard modal (3 steps, deploy-style step indicator) + rotate/revoke.
//   - Macierz dostępu: addon-style permission matrix (rows = subjects, columns
//     = resources model/flow/alias, tri-state allow/deny/inherit), subtabs
//     Per grupa / Per user / Per klucz / Domyślne. Per klucz also carries the
//     "Wzory wiadomości" columns (schema registry REST): one per TentaBus
//     instance × organisation × read/write, because those grants exist only
//     for general keys and read never implies write or the other way round.
//   - Wg zasobu: same data, transposed (pick a resource → who can access it).
//   - Strony internetowe: sites that may use the API from a browser (sites.js).
//   - Adresy IP: addresses the API may be used from (addresses.js).
// All writes go through the binary protocol; default-DENY is enforced server
// side, this screen only edits resource_permissions / api-key scopes.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { Router } from '/js/router.js';
import { revokeConfirmMessage } from '/js/lib/service-account-usage.js';
import { modelBundleScopeResources } from '/js/modules/catalog/camera-cv-bundles.js';
import {
  BUS_SCHEMA_REGISTRY,
  BUS_SCHEMA_ACTIONS,
  busSchemaScopeId,
  topicScopeId,
  busSchemaScopeNames,
  scopeKey,
} from '/js/modules/access-keys-scopes.js';
import '/js/components/tf-button.js';
import '/js/components/tf-table.js';
import '/js/components/tf-window.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-checkbox.js';
import { TB as TBB, scopeTopicsText, bridgeErrorText } from '/js/modules/tentabus/bridge-model.js';
import '/js/components/tf-chip.js';
import { openBridgeKeyDisableWindow } from '/js/modules/tentabus/bridge-windows.js';
import { orgDisplayName } from '/js/lib/org-name.js';
import { lockForReaders } from '/js/lib/read-only.js';
import { groupName } from '/js/lib/ready-roles.js';
import { mountAddresses } from '/js/modules/access-keys/addresses.js';
import { mountSites } from '/js/modules/access-keys/sites.js';

let host = null;
let activeTab = 'keys';
let matrixSubtab = 'group';
let resourceView = 'model';
let highlightKeyUid = null;
let keys = [];
let groups = [];
let users = [];
let resources = { model: [], flow: [], alias: [], model_bundle: [], ml_studio_export: [] };
// TentaBus instances ({ addonId, title }) and organisations ({ orgId, name })
// a schema-registry grant can be scoped to.
let busInstances = [];
let orgs = [];
// The topics of every TentaBus instance a topic right can be scoped to: `{ id, name }` by scope id.
let busTopics = [];

const TENTABUS_PACKAGE_ID = 'tentabus';

const NEXT_MODE = { allow: 'deny', deny: 'inherit', inherit: 'allow' };

const AccessKeysScreen = {
  render() {
    return shellHtml();
  },
  async mount() {
    host = document.getElementById('main');
    activeTab = 'keys';
    bindTabs();
    lockForReaders(host.querySelector('#ak-body'), 'button.perm-btn');
    await loadKeys();
    renderActiveTab();
  },
  unmount() {
    host = null;
    keys = [];
    groups = [];
    users = [];
    resources = { model: [], flow: [], alias: [], model_bundle: [], ml_studio_export: [] };
    busInstances = [];
    orgs = [];
  },
};
export default AccessKeysScreen;

// ---------------------------------------------------------------------------
// Shell + tabs
// ---------------------------------------------------------------------------
function shellHtml() {
  return `
    <div class="tf-screen access-keys-screen">
      <div class="page-header">
        <div>
          <h1><svg class="icon icon-lg"><use href="#i-key"/></svg>${escapeHtml(I18n.t('access_keys.title'))}</h1>
          <div class="sub">${escapeHtml(I18n.t('access_keys.subtitle'))}</div>
        </div>
      </div>
      <div class="tf-tabs-bar" id="ak-tabs">
        <button class="tf-tab-btn" data-tab="keys"><svg class="icon icon-sm"><use href="#i-key"/></svg>${escapeHtml(I18n.t('access_keys.tab_keys'))}</button>
        <button class="tf-tab-btn" data-tab="matrix"><svg class="icon icon-sm"><use href="#i-shield"/></svg>${escapeHtml(I18n.t('access_keys.tab_matrix'))}</button>
        <button class="tf-tab-btn" data-tab="byresource"><svg class="icon icon-sm"><use href="#i-model"/></svg>${escapeHtml(I18n.t('access_keys.tab_by_resource'))}</button>
        <button class="tf-tab-btn" data-tab="sites"><svg class="icon icon-sm"><use href="#i-globe"/></svg>${escapeHtml(I18n.t('access_keys.tab_sites'))}</button>
        <button class="tf-tab-btn" data-tab="addresses"><svg class="icon icon-sm"><use href="#i-network"/></svg>${escapeHtml(I18n.t('access_keys.tab_addresses'))}</button>
      </div>
      <div id="ak-body" class="access-keys-body"></div>
    </div>`;
}

function bindTabs() {
  host.querySelector('#ak-tabs')?.addEventListener('click', (e) => {
    const btn = e.target.closest('.tf-tab-btn');
    if (!btn) return;
    activeTab = btn.dataset.tab;
    renderActiveTab();
  });
}

// Every render may land after an await: by then the admin can have left the
// screen (`unmount` clears `host`) or another screen can own `#main`.
function screenBody() {
  const body = host?.querySelector('#ak-body');
  return body?.isConnected ? body : null;
}

function renderActiveTab() {
  const body = screenBody();
  if (!body) return;
  host.querySelectorAll('#ak-tabs .tf-tab-btn').forEach((b) => {
    b.classList.toggle('active', b.dataset.tab === activeTab);
  });
  if (activeTab === 'keys') renderKeysTab(body);
  else if (activeTab === 'matrix') renderMatrixTab(body);
  else if (activeTab === 'sites' || activeTab === 'addresses') {
    const tab = document.createElement('div');
    body.replaceChildren(tab);
    (activeTab === 'sites' ? mountSites : mountAddresses)(tab);
  } else renderByResourceTab(body);
}

// ---------------------------------------------------------------------------
// Data loaders
// ---------------------------------------------------------------------------
async function loadKeys() {
  keys = await ApiBinary.list('apiKeyListRequest', { arrayKey: 'keys' }).catch(() => []);
  if (!Array.isArray(keys)) keys = [];
}

async function loadSubjectsAndResources() {
  const [g, u, models, flows, aliases, visionModels, mlProjects, apps, orgList] = await Promise.all([
    ApiBinary.action('iamListGroupsRequest').then((r) => r?.groups ?? []).catch(() => []),
    ApiBinary.action('iamListUsersRequest').then((r) => r?.users ?? []).catch(() => []),
    ApiBinary.list('modelListRequest', { arrayKey: 'models' }).catch(() => []),
    ApiBinary.list('flowListRequest', { arrayKey: 'flows' }).catch(() => []),
    ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' }).catch(() => []),
    ApiBinary.one('mlStudioVisionModelsListRequest', {}).then((r) => r?.models ?? []).catch(() => []),
    ApiBinary.one('mlStudioProjectsListRequest').then((r) => r?.projects ?? []).catch(() => []),
    ApiBinary.list('appsListRequest', { arrayKey: 'apps' }).catch(() => []),
    ApiBinary.action('iamListOrganizationsRequest').then((r) => r?.orgs ?? []).catch(() => []),
  ]);
  busInstances = (Array.isArray(apps) ? apps : [])
    .filter((a) => a.packageId === TENTABUS_PACKAGE_ID)
    .map((a) => {
      const addonId = String(a.addonId ?? '');
      const title = (a.titleKey && I18n.t(a.titleKey) !== a.titleKey && I18n.t(a.titleKey)) || a.title || '';
      return { addonId, title: String(title) };
    })
    .filter((a) => a.addonId && a.title);
  orgs = (Array.isArray(orgList) ? orgList : [])
    .map((o) => ({ orgId: String(o.orgId ?? ''), name: orgDisplayName(String(o.orgId ?? ''), String(o.name ?? '')) }))
    .filter((o) => o.orgId && o.name);
  groups = Array.isArray(g) ? g : [];
  users = Array.isArray(u) ? u : [];
  if (keys.length === 0) await loadKeys();
  // model_bundle = fixed camera-CV bundles + published vision-registry models
  // - the same refs the /models endpoints can serve.
  const bundleStatic = modelBundleScopeResources((key) => I18n.t(key));
  const bundleRegistry = (Array.isArray(visionModels) ? visionModels : [])
    .map((m) => String(m.modelName ?? ''))
    .filter((name) => name && !bundleStatic.some((b) => b.id === name))
    .map((name) => ({ id: name, name }));
  resources = {
    model: (models || []).map((m) => ({ id: String(m.id || ''), name: String(m.id || '') })),
    // Only flows published as a model are callable via /v1, and the resource
    // id must be the published model name (what the catalog + authorizer key
    // on) - NOT the flow UUID. A grant on the UUID would never match a request
    // that comes in under the published name.
    flow: (flows || [])
      .filter((f) => f.publishedModelName)
      .map((f) => ({ id: String(f.publishedModelName), name: `${f.name || f.publishedModelName} (${f.publishedModelName})` })),
    alias: (aliases || []).map((a) => ({ id: String(a.alias || a.id || ''), name: String(a.alias || a.id || '') })),
    model_bundle: [...bundleStatic, ...bundleRegistry],
    // ml_studio_export scopes a general key to ONE project's export archive
    // download - the resource id is the ML Studio project id (v4 UUID).
    ml_studio_export: (Array.isArray(mlProjects) ? mlProjects : [])
      .map((p) => ({ id: String(p.projectId ?? ''), name: String(p.name || p.projectId || '') }))
      .filter((p) => p.id),
  };
}

function allResourceColumns() {
  return [
    ...resources.model.map((r) => ({ ...r, type: 'model' })),
    ...resources.flow.map((r) => ({ ...r, type: 'flow' })),
    ...resources.alias.map((r) => ({ ...r, type: 'alias' })),
    ...resources.model_bundle.map((r) => ({ ...r, type: 'model_bundle' })),
    ...resources.ml_studio_export.map((r) => ({ ...r, type: 'ml_studio_export' })),
  ];
}

// ---------------------------------------------------------------------------
// Tab: Klucze
// ---------------------------------------------------------------------------
function typeChip(keyType, bridge = false) {
  if (bridge) return `<span class="tf-chip ak-type-bridge"><svg class="icon icon-xs"><use href="#i-network"/></svg>${escapeHtml(TBB('integ.keys.type_bridge'))}</span>`;
  const map = {
    user: ['user', I18n.t('access_keys.chip_user')],
    group: ['users', I18n.t('access_keys.chip_group')],
    general: ['key', I18n.t('access_keys.chip_general')],
  };
  const [icon, label] = map[keyType] || ['key', keyType];
  return `<span class="tf-chip ak-type-${escapeAttr(keyType)}"><svg class="icon icon-xs"><use href="#i-${icon}"/></svg>${escapeHtml(label)}</span>`;
}

/** The topic rights of a general key in the scope column: up to three topics a side, then "+N". */
function topicRightsHtml(k) {
  const t = scopeTopicsText(k.topicRights);
  if (!t.all) return '';
  const parts = [t.reads ? TBB('integ.keys.reads', { list: t.reads }) : '', t.writes ? TBB('integ.keys.writes', { list: t.writes }) : ''].filter(Boolean);
  return `<div class="cell-sub">${escapeHtml(parts.join(' · '))}</div>`;
}

function renderKeysTab(body) {
  if (!body?.isConnected) return;
  const rows = keys.length === 0
    ? `<tr><td colspan="6"><div class="empty-big" style="padding:24px;">${escapeHtml(I18n.t('access_keys.empty'))}</div></td></tr>`
    : keys.map((k) => {
        const subject = k.subjectLabel || k.subjectId || (k.keyType === 'general' ? '-' : '');
        const scope = k.keyType === 'general'
          ? escapeHtml(I18n.t('access_keys.resources_count', { count: Number(k.scopeCount || 0) }))
          : escapeHtml(I18n.t('access_keys.inherits'));
        // A bridge's key is never revoked by hand, so an inactive one is switched off, not revoked.
        const status = k.isActive === false
          ? `<span class="tf-chip danger">${escapeHtml(k.bridgeLocked === true ? TBB('integ.keys.disabled_chip') : I18n.t('access_keys.revoked'))}</span>`
          : `<span class="tf-chip success">${escapeHtml(I18n.t('access_keys.active'))}</span>`;
        const last = k.lastUsedAtEpoch ? new Date(Number(k.lastUsedAtEpoch) * 1000).toLocaleString(I18n.getLanguage()) : '-';
        const locked = k.bridgeLocked === true;
        const topicsLine = k.keyType === 'general' ? topicRightsHtml(k) : '';
        const bridgeChip = locked ? ` <span class="tf-chip">${escapeHtml(TBB('integ.keys.bridge_chip', { name: k.bridge?.name || '' }))}</span>` : '';
        const scopeBtn = k.keyType === 'general' && !locked
          ? `<tf-button data-write size="sm" variant="ghost" icon="shield" data-scope="${escapeAttr(k.keyId)}">${escapeHtml(I18n.t('access_keys.scope'))}</tf-button>`
          : '';
        return `<tr>
          <td><div class="strong">${escapeHtml(k.name)}${bridgeChip}</div><div class="cell-sub mono">${escapeHtml(k.keyId)}</div>${locked ? `<div class="cell-sub">${escapeHtml(TBB('integ.keys.locked_note'))}</div>` : ''}</td>
          <td>${typeChip(k.keyType, locked)}</td>
          <td>${escapeHtml(subject)}<div class="cell-sub">${scope}</div>${topicsLine}</td>
          <td>${status}</td>
          <td>${locked ? `<span title="${escapeAttr(TBB('integ.keys.no_usage'))}">-</span>` : escapeHtml(last)}</td>
          <td style="text-align:right;white-space:nowrap">
            ${scopeBtn}
            ${locked
              ? `<tf-button size="sm" variant="ghost" icon="network" data-open-bridge="${escapeAttr(k.keyId)}"${k.bridge ? '' : ' disabled'}>${escapeHtml(TBB('integ.keys.open_bridge'))}</tf-button>
            <tf-button data-write size="sm" variant="secondary" icon="${k.isActive === false ? 'play' : 'pause'}" data-bridge-key-toggle="${escapeAttr(k.keyId)}"${k.bridge ? '' : ` disabled title="${escapeAttr(TBB('integ.keys.no_bridge_here'))}"`}>${escapeHtml(TBB(k.isActive === false ? 'integ.keys.enable' : 'integ.keys.disable'))}</tf-button>`
              : `<tf-button data-write size="sm" variant="ghost" icon="refresh" data-rotate="${escapeAttr(k.keyId)}">${escapeHtml(I18n.t('access_keys.rotate'))}</tf-button>
            <tf-button data-write size="sm" variant="danger" icon="trash" data-revoke="${escapeAttr(k.keyId)}" aria-label="${escapeAttr(I18n.t('access_keys.revoke_label', { name: k.name }))}" title="${escapeAttr(I18n.t('access_keys.revoke_label', { name: k.name }))}"></tf-button>`}
          </td>
        </tr>`;
      }).join('');

  body.innerHTML = `
    <div class="tf-section-card">
      <div class="ak-toolbar">
        <div class="ak-info">${escapeHtml(I18n.t('access_keys.deny_hint'))}</div>
        <tf-button variant="ghost" size="sm" icon="refresh" id="ak-refresh">${escapeHtml(I18n.t('access_keys.refresh'))}</tf-button>
        <tf-button data-write variant="primary" size="sm" icon="plus" id="ak-create">${escapeHtml(I18n.t('access_keys.new_key'))}</tf-button>
      </div>
      <table class="tf-table">
        <thead><tr>
          <th>${escapeHtml(I18n.t('access_keys.col_name'))}</th>
          <th>${escapeHtml(I18n.t('access_keys.col_type'))}</th>
          <th>${escapeHtml(I18n.t('access_keys.col_subject'))}</th>
          <th>${escapeHtml(I18n.t('access_keys.col_status'))}</th>
          <th>${escapeHtml(I18n.t('access_keys.col_last_used'))}</th>
          <th></th>
        </tr></thead>
        <tbody>${rows}</tbody>
      </table>
    </div>`;

  body.querySelector('#ak-refresh')?.addEventListener('click', async () => { await loadKeys(); renderKeysTab(body); });
  body.querySelector('#ak-create')?.addEventListener('click', () => openCreateWizard(body));
  body.querySelectorAll('[data-revoke]').forEach((b) => b.addEventListener('click', () => revokeKey(b.getAttribute('data-revoke'), body)));
  body.querySelectorAll('[data-rotate]').forEach((b) => b.addEventListener('click', () => rotateKey(b.getAttribute('data-rotate'))));
  body.querySelectorAll('[data-scope]').forEach((b) => b.addEventListener('click', () => openScopeEditor(b.getAttribute('data-scope'))));
  body.querySelectorAll('[data-bridge-key-toggle]').forEach((b) => b.addEventListener('click', () => toggleBridgeKey(b.getAttribute('data-bridge-key-toggle'), body)));
  body.querySelectorAll('[data-open-bridge]').forEach((b) => b.addEventListener('click', () => {
    const key = keys.find((k) => k.keyId === b.getAttribute('data-open-bridge'));
    if (key?.bridge) Router.navigate('tentabus', { instance: key.bridge.instanceId, bridge: key.bridge.name });
  }));
}

// Keys whose service-account lookup is in flight: a second click on the same
// button must not stack a second question on the first.
const revokeLookups = new Set();

async function revokeKey(keyId, body) {
  if (revokeLookups.has(keyId)) return;
  revokeLookups.add(keyId);
  const button = [...body.querySelectorAll('[data-revoke]')].find((b) => b.getAttribute('data-revoke') === keyId);
  button?.setAttribute('disabled', '');
  let message;
  try {
    // A general key can be the service account of bus_consume flows; the
    // question names them first, because revoking silently stops their reading.
    message = await revokeConfirmMessage(keyId, {
      baseMessage: I18n.t('access_keys.revoke_confirm'),
      loadUsage: (keyUid) => ApiBinary.list('serviceAccountUsageRequest', { payload: { keyUid }, arrayKey: 'flows' }),
      t: (key, vars) => I18n.t(key, vars),
    });
  } finally {
    revokeLookups.delete(keyId);
    button?.removeAttribute('disabled');
  }
  const sure = await confirmDialog({
    title: I18n.t('access_keys.revoke_title'),
    lead: message,
    confirmLabel: I18n.t('access_keys.revoke'),
  });
  if (!sure) return;
  try {
    await ApiBinary.action('apiKeyRevokeRequest', { keyId });
    toast(I18n.t('access_keys.revoked_ok'), 'success');
    await loadKeys();
    renderKeysTab(body);
  } catch (e) { toast(bridgeErrorText(e.message) || e.message || I18n.t('common.error'), 'error'); }
}

const bridgeKeyBusy = new Set();

// A bridge's key is switched off and on through the bridge's own request (the generic revoke is refused for it).
async function toggleBridgeKey(keyId, body) {
  const key = keys.find((k) => k.keyId === keyId);
  if (!key?.bridge) return;
  if (bridgeKeyBusy.has(keyId)) return;
  const { instanceId, bridgeId, name } = key.bridge;
  const setActive = (active) => ApiBinary.action('busBridgeKeySetActiveRequest', { instanceId, bridgeId, active });
  const refresh = async () => { await loadKeys(); if (body.isConnected) renderKeysTab(body); };
  if (key.isActive === false) {
    bridgeKeyBusy.add(keyId);
    try {
      await setActive(true);
      toast(TBB('key_enable.done', { name }), 'success');
      await refresh();
    } catch (e) { toast(bridgeErrorText(e.message) || e.message || I18n.t('common.error'), 'error'); } finally { bridgeKeyBusy.delete(keyId); }
    return;
  }
  openBridgeKeyDisableWindow({
    bridgeName: name,
    disable: () => setActive(false),
    describeError: (e) => bridgeErrorText(e?.message) || e?.message || I18n.t('common.error'),
    onDone: async () => { toast(TBB('key_disable.done', { name }), 'success'); await refresh(); },
  });
}

async function rotateKey(keyUid) {
  const sure = await confirmDialog({
    title: I18n.t('access_keys.rotate_title'),
    lead: I18n.t('access_keys.rotate_confirm'),
    confirmLabel: I18n.t('access_keys.rotate'),
  });
  if (!sure) return;
  try {
    const resp = await ApiBinary.action('apiKeyRotateRequest', { keyUid });
    showToken(resp.token);
  } catch (e) { toast(bridgeErrorText(e.message) || e.message || I18n.t('common.error'), 'error'); }
}

// ---------------------------------------------------------------------------
// Create wizard (modal, deploy-style step indicator)
// ---------------------------------------------------------------------------
function stepIndicator(step) {
  let h = '<div class="wizard-step-indicator">';
  for (let i = 1; i <= 3; i++) {
    const cls = i === step ? 'active' : (i < step ? 'done' : '');
    h += `<div class="wizard-step-dot ${cls}"><span>${i}</span></div>`;
    if (i < 3) h += '<div class="wizard-step-line"></div>';
  }
  return h + '</div>';
}

function openCreateWizard(body) {
  // `busScopes`: schema-registry grants chosen in step 2, one entry per
  // (instance, organisation, action) - read and write are separate grants.
  const state = { step: 1, keyType: 'user', name: '', subjectId: '', scope: new Set(), busScopes: [] };
  const selectedText = () => I18n.t('access_keys.selected_count', { count: state.scope.size + state.busScopes.length });
  let busSection = null;
  const win = document.createElement('tf-window');
  win.setAttribute('title', I18n.t('access_keys.new_key_title'));
  win.setAttribute('width', '720');
  document.body.appendChild(win);

  const close = () => win.remove();

  const renderStep = async () => {
    if (state.step === 1) {
      win.innerHTML = `
        <div class="ak-wizard">
          ${stepIndicator(1)}
          <h4 class="wizard-step-title">${escapeHtml(I18n.t('access_keys.wiz_pick_type'))}</h4>
          <div class="ak-type-grid">
            ${typeCard('user', 'user', I18n.t('access_keys.type_user'), I18n.t('access_keys.type_user_desc'), state.keyType)}
            ${typeCard('group', 'users', I18n.t('access_keys.type_group'), I18n.t('access_keys.type_group_desc'), state.keyType)}
            ${typeCard('general', 'key', I18n.t('access_keys.type_general'), I18n.t('access_keys.type_general_desc'), state.keyType)}
          </div>
          <div class="ak-form-row">
            <label>${escapeHtml(I18n.t('access_keys.name_label'))}</label>
            <tf-input id="ak-name" value="${escapeAttr(state.name)}" placeholder="${escapeAttr(I18n.t('access_keys.name_placeholder'))}"></tf-input>
          </div>
        </div>
        <div slot="footer" class="ak-wizard-footer">
          <tf-button variant="ghost" id="ak-cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
          <span style="flex:1"></span>
          <tf-button variant="primary" id="ak-next">${escapeHtml(I18n.t('common.next'))}</tf-button>
        </div>`;
      win.querySelectorAll('.ak-type-card').forEach((c) => c.addEventListener('click', () => {
        state.keyType = c.dataset.type;
        win.querySelectorAll('.ak-type-card').forEach((x) => x.classList.toggle('active', x === c));
      }));
      win.querySelector('#ak-cancel').addEventListener('click', close);
      win.querySelector('#ak-next').addEventListener('click', async () => {
        state.name = win.querySelector('#ak-name')?.value?.trim() || '';
        if (!state.name) { toast(I18n.t('access_keys.name_required'), 'error'); return; }
        state.step = 2; await renderStep();
      });
    } else if (state.step === 2) {
      if (state.keyType === 'general') {
        await loadSubjectsAndResources();
        const cols = allResourceColumns();
        const rowsHtml = cols.map((r) => `
          <label class="ak-pick-row ${state.scope.has(`${r.type}:${r.id}`) ? 'checked' : ''}" data-key="${escapeAttr(`${r.type}:${r.id}`)}">
            <tf-checkbox ${state.scope.has(`${r.type}:${r.id}`) ? 'checked' : ''}></tf-checkbox>
            <span class="ak-pick-name">${escapeHtml(r.name)}</span>
            <span class="ak-pick-meta">${escapeHtml(r.type)}</span>
          </label>`).join('') || `<div class="empty-big">${escapeHtml(I18n.t('access_keys.no_resources'))}</div>`;
        win.innerHTML = `
          <div class="ak-wizard">
            ${stepIndicator(2)}
            <h4 class="wizard-step-title">${escapeHtml(I18n.t('access_keys.wiz_pick_scope'))}</h4>
            <div class="ak-deny-note">${escapeHtml(I18n.t('access_keys.deny_note'))}</div>
            <div class="ak-pick-list">${rowsHtml}</div>
            ${busSchemaSectionHtml()}
          </div>
          <div slot="footer" class="ak-wizard-footer">
            <tf-button variant="ghost" id="ak-back">${escapeHtml(I18n.t('common.back'))}</tf-button>
            <span style="flex:1"></span>
            <span class="ak-pick-count" id="ak-count">${escapeHtml(selectedText())}</span>
            <tf-button variant="primary" id="ak-create-btn">${escapeHtml(I18n.t('access_keys.create_btn'))}</tf-button>
          </div>`;
        const refreshCount = () => {
          const count = win.querySelector('#ak-count');
          if (count) count.textContent = selectedText();
        };
        win.querySelectorAll('.ak-pick-row').forEach((row) => row.addEventListener('click', (e) => {
          e.preventDefault();
          const key = row.dataset.key;
          if (state.scope.has(key)) state.scope.delete(key); else state.scope.add(key);
          row.classList.toggle('checked', state.scope.has(key));
          const cb = row.querySelector('tf-checkbox');
          if (cb) cb.toggleAttribute('checked', state.scope.has(key));
          refreshCount();
        }));
        busSection = bindBusSchemaSection(win, state.busScopes, refreshCount);
      } else {
        await loadSubjectsAndResources();
        const opts = (state.keyType === 'user' ? users : groups)
          .map((s) => `<option value="${escapeAttr(s.id)}">${escapeHtml(s.username || s.name || s.id)}</option>`).join('');
        win.innerHTML = `
          <div class="ak-wizard">
            ${stepIndicator(2)}
            <h4 class="wizard-step-title">${escapeHtml(state.keyType === 'user' ? I18n.t('access_keys.wiz_pick_user') : I18n.t('access_keys.wiz_pick_group'))}</h4>
            <div class="ak-deny-note info">${escapeHtml(I18n.t('access_keys.inherit_note'))}</div>
            <div class="ak-deny-note info" id="ak-bus-user-note">${escapeHtml(I18n.t('access_keys.bus_schema_user_key_note'))}</div>
            <div class="ak-form-row">
              <label>${escapeHtml(state.keyType === 'user' ? I18n.t('access_keys.col_user') : I18n.t('access_keys.col_group'))}</label>
              <tf-select id="ak-subject"><option value="">-</option>${opts}</tf-select>
            </div>
          </div>
          <div slot="footer" class="ak-wizard-footer">
            <tf-button variant="ghost" id="ak-back">${escapeHtml(I18n.t('common.back'))}</tf-button>
            <span style="flex:1"></span>
            <tf-button variant="primary" id="ak-create-btn">${escapeHtml(I18n.t('access_keys.create_btn'))}</tf-button>
          </div>`;
      }
      win.querySelector('#ak-back').addEventListener('click', async () => { state.step = 1; await renderStep(); });
      win.querySelector('#ak-create-btn').addEventListener('click', async () => {
        if (state.keyType !== 'general') {
          state.subjectId = win.querySelector('#ak-subject')?.value || '';
          if (!state.subjectId) { toast(I18n.t('access_keys.subject_required'), 'error'); return; }
        } else if (busSection) {
          // A complete pick the admin forgot to add is taken as meant; a
          // half-made one stops the creation instead of silently vanishing.
          const pending = busSection.commitPending();
          if (!pending.ok) { toast(pending.message, 'error'); return; }
        }
        await submitCreate(state, win, body, renderStep);
      });
    }
  };

  const submitCreate = async (s, w, body, renderStepFn) => {
    const scopeResources = [...s.scope].map((k) => {
      const [resourceType, ...rest] = k.split(':');
      return { resourceType, resourceId: rest.join(':') };
    });
    if (s.keyType === 'general') {
      s.busScopes.forEach((b) => scopeResources.push({
        resourceType: BUS_SCHEMA_REGISTRY,
        resourceId: busSchemaScopeId(b.instanceId, b.orgId),
        action: b.action,
      }));
    }
    try {
      const resp = await ApiBinary.action('apiKeyCreateRequest', {
        name: s.name,
        keyType: s.keyType,
        subjectId: s.keyType === 'general' ? null : s.subjectId,
        scopeResources,
      });
      s.step = 3;
      w.innerHTML = `
        <div class="ak-wizard">
          ${stepIndicator(3)}
          <h4 class="wizard-step-title">${escapeHtml(I18n.t('access_keys.wiz_token'))}</h4>
          <div class="ak-token-box">
            <code class="ak-token" id="ak-token">${escapeHtml(resp.token)}</code>
            <tf-button size="sm" variant="ghost" icon="copy" id="ak-copy">${escapeHtml(I18n.t('access_keys.copy'))}</tf-button>
          </div>
          <div class="ak-deny-note warn">${escapeHtml(I18n.t('access_keys.token_once'))}</div>
        </div>
        <div slot="footer" class="ak-wizard-footer">
          <span style="flex:1"></span>
          <tf-button variant="primary" id="ak-done">${escapeHtml(I18n.t('access_keys.done'))}</tf-button>
        </div>`;
      w.querySelector('#ak-copy').addEventListener('click', () => {
        navigator.clipboard?.writeText(resp.token);
        toast(I18n.t('access_keys.copied'), 'success');
      });
      w.querySelector('#ak-done').addEventListener('click', async () => { w.remove(); await loadKeys(); renderKeysTab(body); });
    } catch (e) { toast(e.message || I18n.t('common.error'), 'error'); }
  };

  renderStep();
}

// ---------------------------------------------------------------------------
// "Wzory wiadomości" - schema registry REST grants (general keys only)
// ---------------------------------------------------------------------------
function busSchemaUnknownNames() {
  return {
    instance: I18n.t('access_keys.bus_schema_unknown_instance'),
    org: I18n.t('access_keys.bus_schema_unknown_org'),
  };
}

function busSchemaActionLabel(action) {
  return action === 'write'
    ? I18n.t('access_keys.bus_schema_write')
    : I18n.t('access_keys.bus_schema_read');
}

function busSchemaNames(scopeIds) {
  return busSchemaScopeNames(scopeIds, busInstances, orgs, busSchemaUnknownNames());
}

function busSchemaScopeLabel(scopeId) {
  const names = busSchemaNames([scopeId]).get(scopeId);
  return `${names.instance} · ${names.org}`;
}

function busSchemaChipsHtml(busScopes) {
  if (busScopes.length === 0) {
    return `<div class="ak-bus-empty">${escapeHtml(I18n.t('access_keys.bus_schema_empty'))}</div>`;
  }
  return busScopes.map((b, i) => {
    const label = `${busSchemaScopeLabel(busSchemaScopeId(b.instanceId, b.orgId))} · ${busSchemaActionLabel(b.action)}`;
    return `<tf-chip status="info" variant="outline" removable data-bus-index="${i}" label="${escapeAttr(label)}"></tf-chip>`;
  }).join('');
}

function busSchemaSectionHtml() {
  const title = `<h5 class="ak-section-title">${escapeHtml(I18n.t('access_keys.bus_schema_title'))}</h5>`;
  const hint = `<div class="ak-deny-note info">
    <div>${escapeHtml(I18n.t('access_keys.bus_schema_hint'))}</div>
    <div>${escapeHtml(I18n.t('access_keys.bus_schema_records_note'))}</div>
  </div>`;
  if (busInstances.length === 0 || orgs.length === 0) {
    const missing = busInstances.length === 0
      ? I18n.t('access_keys.bus_schema_no_instances')
      : I18n.t('access_keys.bus_schema_no_orgs');
    return `<div class="ak-bus-section">${title}<div class="ak-bus-empty">${escapeHtml(missing)}</div></div>`;
  }
  const instanceOpts = busInstances
    .map((i) => `<option value="${escapeAttr(i.addonId)}">${escapeHtml(i.title)}</option>`).join('');
  const orgOpts = orgs
    .map((o) => `<option value="${escapeAttr(o.orgId)}">${escapeHtml(o.name)}</option>`).join('');
  const action = (id, labelKey, descKey) => `
    <div class="ak-bus-action">
      <tf-checkbox id="${id}" label="${escapeAttr(I18n.t(labelKey))}"></tf-checkbox>
      <div class="ak-bus-action-desc">${escapeHtml(I18n.t(descKey))}</div>
    </div>`;
  // The chosen grants sit above the picker, so a new chip appears where the
  // admin is already looking instead of below the fold.
  return `<div class="ak-bus-section">
    ${title}
    ${hint}
    <div class="ak-bus-chips" id="ak-bus-chips">${busSchemaChipsHtml([])}</div>
    <div class="tf-toolbar ak-bus-pickers">
      <tf-select id="ak-bus-instance" aria-label="${escapeAttr(I18n.t('access_keys.bus_schema_instance'))}">
        <option value="">${escapeHtml(I18n.t('access_keys.bus_schema_pick_instance'))}</option>${instanceOpts}
      </tf-select>
      <tf-select id="ak-bus-org" aria-label="${escapeAttr(I18n.t('access_keys.bus_schema_org'))}">
        <option value="">${escapeHtml(I18n.t('access_keys.bus_schema_pick_org'))}</option>${orgOpts}
      </tf-select>
    </div>
    <div class="ak-bus-actions" role="group" aria-label="${escapeAttr(I18n.t('access_keys.bus_schema_actions'))}">
      ${action('ak-bus-read', 'access_keys.bus_schema_read', 'access_keys.bus_schema_read_desc')}
      ${action('ak-bus-write', 'access_keys.bus_schema_write', 'access_keys.bus_schema_write_desc')}
    </div>
    <tf-button size="sm" variant="secondary" icon="plus" id="ak-bus-add">${escapeHtml(I18n.t('access_keys.bus_schema_add'))}</tf-button>
  </div>`;
}

/**
 * Wires the section rendered by `busSchemaSectionHtml`. `busScopes` is the
 * wizard's own array, mutated in place so going Back and Forward keeps it.
 * Returns `{ commitPending }`: on Create, a complete pick still sitting in the
 * pickers is added, a half-made one is refused with the reason.
 */
function bindBusSchemaSection(root, busScopes, onChange) {
  const chips = root.querySelector('#ak-bus-chips');
  if (!chips) return { commitPending: () => ({ ok: true }) };
  const instanceSel = root.querySelector('#ak-bus-instance');
  const orgSel = root.querySelector('#ak-bus-org');
  const readBox = root.querySelector('#ak-bus-read');
  const writeBox = root.querySelector('#ak-bus-write');
  const redraw = () => {
    chips.innerHTML = busSchemaChipsHtml(busScopes);
    chips.querySelectorAll('tf-chip[data-bus-index]').forEach((chip) => chip.addEventListener('remove', () => {
      busScopes.splice(Number(chip.dataset.busIndex), 1);
      redraw();
      onChange();
    }));
  };
  const pick = () => ({
    instanceId: instanceSel?.value || '',
    orgId: orgSel?.value || '',
    actions: BUS_SCHEMA_ACTIONS.filter((a) => (a === 'read' ? readBox : writeBox)?.checked),
  });
  // `null` when the pick is complete, otherwise the message saying what is missing.
  const incomplete = ({ instanceId, orgId, actions }) => {
    if (!instanceId || !orgId) return I18n.t('access_keys.bus_schema_pick_both');
    if (actions.length === 0) return I18n.t('access_keys.bus_schema_pick_action');
    return null;
  };
  const add = ({ instanceId, orgId, actions }) => {
    actions.forEach((action) => {
      if (!busScopes.some((b) => b.instanceId === instanceId && b.orgId === orgId && b.action === action)) {
        busScopes.push({ instanceId, orgId, action });
      }
    });
    if (instanceSel) instanceSel.value = '';
    if (orgSel) orgSel.value = '';
    readBox?.removeAttribute('checked');
    writeBox?.removeAttribute('checked');
    redraw();
    onChange();
    chips.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  };
  root.querySelector('#ak-bus-add')?.addEventListener('click', () => {
    const current = pick();
    const problem = incomplete(current);
    if (problem) { toast(problem, 'error'); return; }
    add(current);
  });
  redraw();
  return {
    commitPending() {
      const current = pick();
      const untouched = !current.instanceId && !current.orgId && current.actions.length === 0;
      if (untouched) return { ok: true };
      const problem = incomplete(current);
      if (problem) {
        return { ok: false, message: I18n.t('access_keys.bus_schema_pending_incomplete', { reason: problem }) };
      }
      add(current);
      return { ok: true };
    },
  };
}

/**
 * Matrix columns for the Per klucz subtab: every known instance ×
 * organisation, plus every scope a key already holds for an instance or
 * organisation no longer listed (so it stays visible and revocable). Each
 * scope contributes a read and a write column next to each other; the header
 * names the scope once above the pair.
 */
function busSchemaColumns(levelMaps) {
  const ids = [];
  const addId = (id) => { if (!ids.includes(id)) ids.push(id); };
  busInstances.forEach((i) => orgs.forEach((o) => addId(busSchemaScopeId(i.addonId, o.orgId))));
  levelMaps.forEach((lv) => Object.values(lv.__bus || {}).forEach(({ id }) => addId(id)));
  const names = busSchemaNames(ids);
  return ids.flatMap((id) => {
    const scope = `${names.get(id).instance} · ${names.get(id).org}`;
    return BUS_SCHEMA_ACTIONS.map((action) => ({
      type: BUS_SCHEMA_REGISTRY,
      id,
      action,
      scope,
      name: busSchemaActionLabel(action),
      title: `${scope} · ${busSchemaActionLabel(action)}`,
    }));
  });
}

function typeCard(type, icon, title, desc, active) {
  return `<div class="ak-type-card ${active === type ? 'active' : ''}" data-type="${escapeAttr(type)}">
    <div class="ak-type-ico ak-type-${escapeAttr(type)}"><svg class="icon icon-lg"><use href="#i-${icon}"/></svg></div>
    <div class="ak-type-name">${escapeHtml(title)}</div>
    <div class="ak-type-desc">${escapeHtml(desc)}</div>
  </div>`;
}

function showToken(token) {
  const win = document.createElement('tf-window');
  win.setAttribute('title', I18n.t('access_keys.token_title'));
  win.setAttribute('width', '640');
  win.innerHTML = `
    <div class="ak-wizard">
      <div class="ak-token-box"><code class="ak-token">${escapeHtml(token)}</code>
        <tf-button size="sm" variant="ghost" icon="copy" id="ak-copy2">${escapeHtml(I18n.t('access_keys.copy'))}</tf-button></div>
      <div class="ak-deny-note warn">${escapeHtml(I18n.t('access_keys.token_once'))}</div>
    </div>
    <div slot="footer" class="ak-wizard-footer"><span style="flex:1"></span>
      <tf-button variant="primary" id="ak-done2">${escapeHtml(I18n.t('access_keys.done'))}</tf-button></div>`;
  document.body.appendChild(win);
  win.querySelector('#ak-copy2').addEventListener('click', () => { navigator.clipboard?.writeText(token); toast(I18n.t('access_keys.copied'), 'success'); });
  win.querySelector('#ak-done2').addEventListener('click', () => win.remove());
}

// ---------------------------------------------------------------------------
// Tab: Macierz dostępu (addon-style perm-matrix)
// ---------------------------------------------------------------------------
async function renderMatrixTab(body) {
  body.innerHTML = `<div class="empty-big" style="padding:24px;">${escapeHtml(I18n.t('common.loading'))}</div>`;
  await loadSubjectsAndResources();
  if (activeTab !== 'matrix' || !body.isConnected) return; // tab switch or navigation during the load
  body.innerHTML = `
    <div class="tf-section-card">
      <div class="subtabs" id="ak-msub">
        <div class="subtab ${matrixSubtab === 'group' ? 'active' : ''}" data-sub="group">${escapeHtml(I18n.t('access_keys.per_group'))}</div>
        <div class="subtab ${matrixSubtab === 'user' ? 'active' : ''}" data-sub="user">${escapeHtml(I18n.t('access_keys.per_user'))}</div>
        <div class="subtab ${matrixSubtab === 'api_key' ? 'active' : ''}" data-sub="api_key">${escapeHtml(I18n.t('access_keys.per_key'))}</div>
        <div class="subtab ${matrixSubtab === 'default' ? 'active' : ''}" data-sub="default">${escapeHtml(I18n.t('access_keys.defaults'))}</div>
      </div>
      <div class="ak-resolution">${escapeHtml(I18n.t('access_keys.resolution'))}</div>
      <div id="ak-matrix" style="overflow:auto;"></div>
      ${legend()}
    </div>`;
  body.querySelector('#ak-msub').addEventListener('click', (e) => {
    const s = e.target.closest('.subtab'); if (!s) return;
    matrixSubtab = s.dataset.sub; renderMatrixTab(body);
  });
  await renderMatrixGrid(body.querySelector('#ak-matrix'));
}

function legend() {
  return `<div class="legend">
    <div class="li"><span class="dot allow"></span>${escapeHtml(I18n.t('access_keys.legend_allow'))}</div>
    <div class="li"><span class="dot deny"></span>${escapeHtml(I18n.t('access_keys.legend_deny'))}</div>
    <div class="li"><span class="dot inherit"></span>${escapeHtml(I18n.t('access_keys.legend_inherit'))}</div>
  </div>`;
}

async function subjectRows() {
  if (matrixSubtab === 'group') return groups.map((g) => ({ subjectType: 'group', subjectId: g.id, label: groupName(g), meta: `${g.memberCount ?? 0}` }));
  if (matrixSubtab === 'user') return users.map((u) => ({ subjectType: 'user', subjectId: u.id, label: u.username || u.displayName || u.id, meta: u.role || '' }));
  if (matrixSubtab === 'api_key') return keys.filter((k) => k.keyType === 'general').map((k) => ({ subjectType: 'api_key', subjectId: k.keyId, label: k.name, locked: k.bridgeLocked === true, meta: k.bridgeLocked === true ? TBB('integ.keys.locked_note') : I18n.t('access_keys.meta_general_key') }));
  return [];
}

async function loadSubjectLevels(subjectType, subjectId) {
  // api_key scopes use the dedicated handler; user/group use the IAM perms list.
  // Levels are filed by `scopeKey`, so a key's read and write grants on the
  // same schema registry scope stay two cells. `__bus` lists the schema
  // registry grants themselves, for `busSchemaColumns`.
  const map = { __bus: {} };
  const file = (e) => {
    const key = scopeKey(e.resourceType, e.resourceId, e.action);
    map[key] = e.accessLevel;
    if (e.resourceType === BUS_SCHEMA_REGISTRY) map.__bus[key] = { id: e.resourceId, action: e.action };
  };
  try {
    if (subjectType === 'api_key') {
      const resp = await ApiBinary.action('apiKeyScopeListRequest', { keyUid: subjectId });
      (resp?.entries || []).forEach(file);
    } else {
      const resp = await ApiBinary.action('iamListPermsForSubjectRequest', { subjectType, subjectId });
      (resp?.entries || []).forEach(file);
    }
  } catch (_) { /* empty */ }
  return map;
}

// Grouped header: the top row names each resource group (Modele / Flow /
// Aliasy ... spanning its columns), the next row the resources. Schema-registry
// columns need one more level - "instance · organisation" above its
// Czytanie / Zapisywanie pair - so when they are present every other resource
// name spans the two lower rows. The first column is pinned (see
// access-keys.css) so the key name stays readable while the grid scrolls.
function matrixHead(firstLabel, busCols = []) {
  const groups = [
    { label: I18n.t('access_keys.models'), icon: 'model', items: resources.model.map((r) => ({ ...r, type: 'model' })) },
    { label: 'Flow', icon: 'flow', items: resources.flow.map((r) => ({ ...r, type: 'flow' })) },
    { label: I18n.t('access_keys.aliases'), icon: 'link', items: resources.alias.map((r) => ({ ...r, type: 'alias' })) },
    { label: I18n.t('access_keys.model_bundles'), icon: 'eye', items: resources.model_bundle.map((r) => ({ ...r, type: 'model_bundle' })) },
    { label: I18n.t('access_keys.ml_studio_projects'), icon: 'model', items: resources.ml_studio_export.map((r) => ({ ...r, type: 'ml_studio_export' })) },
  ].filter((g) => g.items.length > 0);
  const hasBus = busCols.length > 0;
  const rows = hasBus ? 3 : 2;
  const top = groups.map((g) => `<th class="grp" colspan="${g.items.length}"><svg class="icon"><use href="#i-${g.icon}"/></svg> ${escapeHtml(g.label)}</th>`).join('')
    + (hasBus ? `<th class="grp ak-bus-grp" colspan="${busCols.length}"><svg class="icon"><use href="#i-flow"/></svg> ${escapeHtml(I18n.t('access_keys.bus_schema_title'))}</th>` : '');
  const names = groups.flatMap((g) => g.items)
    .map((c) => `<th class="func"${hasBus ? ' rowspan="2"' : ''} title="${escapeAttr(c.title || c.name)}">${escapeHtml(c.name)}</th>`).join('');
  // Consecutive columns of one scope share the "instance · organisation" cell.
  const scopes = [];
  busCols.forEach((c) => {
    const last = scopes[scopes.length - 1];
    if (last && last.id === c.id) last.span += 1; else scopes.push({ id: c.id, label: c.scope, span: 1 });
  });
  const busScopes = scopes.map((sc) => `<th class="func ak-bus-scope" colspan="${sc.span}" title="${escapeAttr(sc.label)}">${escapeHtml(sc.label)}</th>`).join('');
  const busActions = busCols.map((c) => `<th class="func ak-bus-action-head" title="${escapeAttr(c.title)}">${escapeHtml(c.name)}</th>`).join('');
  return `<tr><th class="ak-subject-col" rowspan="${rows}">${escapeHtml(firstLabel)}</th>${top}</tr>`
    + `<tr>${names}${busScopes}</tr>`
    + (hasBus ? `<tr>${busActions}</tr>` : '');
}

async function renderMatrixGrid(grid) {
  const cols = allResourceColumns();
  if (matrixSubtab === 'default') {
    grid.innerHTML = `<table class="perm-matrix ak-matrix"><thead>${matrixHead(I18n.t('access_keys.defaults'))}</thead>
      <tbody><tr class="row-default"><td class="ak-subject-col"><div class="group-name">${escapeHtml(I18n.t('access_keys.default_v1'))}</div><div class="group-meta">${escapeHtml(I18n.t('access_keys.default_meta'))}</div></td>
      ${cols.map(() => `<td class="func"><button class="perm-btn deny" disabled><svg class="icon"><use href="#i-x"/></svg></button></td>`).join('')}</tr></tbody></table>`;
    return;
  }
  const subjects = await subjectRows();
  if (subjects.length === 0) { grid.innerHTML = `<div class="empty-big">${escapeHtml(I18n.t('access_keys.no_subjects'))}</div>`; return; }
  const levels = await Promise.all(subjects.map((s) => loadSubjectLevels(s.subjectType, s.subjectId)));
  // Schema registry grants exist for general keys only - users and groups
  // never reach that REST surface, so their rows get no such columns.
  const busCols = matrixSubtab === 'api_key' ? busSchemaColumns(levels) : [];
  const allCols = [...cols, ...busCols];
  const head = matrixHead(I18n.t('access_keys.subject'), busCols);
  const rowsHtml = subjects.map((s, i) => {
    const lv = levels[i];
    const cells = allCols.map((c) => {
      const mode = lv[scopeKey(c.type, c.id, c.action)] || 'inherit';
      return `<td class="func">${cellBtn(mode, s, c, s.locked === true)}</td>`;
    }).join('');
    return `<tr><td class="ak-subject-col"><div class="group-name">${escapeHtml(s.label)}</div><div class="group-meta">${escapeHtml(s.meta)}</div></td>${cells}</tr>`;
  }).join('');
  if (!grid.isConnected) return;
  grid.innerHTML = `<table class="perm-matrix ak-matrix"><thead>${head}</thead><tbody>${rowsHtml}</tbody></table>`;
  grid.querySelectorAll('.perm-btn[data-subject-id]').forEach((btn) => btn.addEventListener('click', () => cycleCell(btn, grid)));
  if (highlightKeyUid) {
    const target = grid.querySelector(`.perm-btn[data-subject-id="${CSS.escape(highlightKeyUid)}"]`)?.closest('tr');
    if (target) { target.classList.add('ak-row-hl'); target.scrollIntoView({ block: 'center', behavior: 'smooth' }); }
    highlightKeyUid = null;
  }
}

function modeLabel(mode) {
  if (mode === 'allow') return I18n.t('access_keys.legend_allow');
  if (mode === 'deny') return I18n.t('access_keys.legend_deny');
  return I18n.t('access_keys.legend_inherit');
}

// Accessible name of a matrix cell: who, what, and the current state - the
// cell itself only shows a tick, a cross or a dash.
function cellLabel(subject, col, mode) {
  return I18n.t('access_keys.cell_label', {
    subject: subject.label,
    resource: col.title || col.name,
    state: modeLabel(mode),
  });
}

function cellBtn(mode, subject, col, locked = false) {
  const m = ['allow', 'deny', 'inherit'].includes(mode) ? mode : 'inherit';
  const inner = m === 'allow' ? '<svg class="icon"><use href="#i-check"/></svg>' : m === 'deny' ? '<svg class="icon"><use href="#i-x"/></svg>' : '-';
  const action = col.action ? ` data-action="${escapeAttr(col.action)}"` : '';
  const label = escapeAttr(cellLabel(subject, col, m));
  const lockText = escapeAttr(TBB('integ.keys.cell_locked'));
  const lockAttr = locked ? ` disabled title="${lockText}"` : ` title="${label}"`;
  return `<button class="perm-btn ${m}" type="button" aria-label="${locked ? `${label}. ${lockText}` : label}"${lockAttr} data-subject-type="${escapeAttr(subject.subjectType)}" data-subject-id="${escapeAttr(subject.subjectId)}" data-subject-label="${escapeAttr(subject.label)}" data-col-label="${escapeAttr(col.title || col.name)}" data-rtype="${escapeAttr(col.type)}" data-rid="${escapeAttr(col.id)}"${action} data-mode="${m}"${locked ? ' data-locked="1"' : ''}>${inner}</button>`;
}

function paintCell(btn, mode) {
  btn.classList.remove('allow', 'deny', 'inherit'); btn.classList.add(mode); btn.dataset.mode = mode;
  btn.innerHTML = mode === 'allow' ? '<svg class="icon"><use href="#i-check"/></svg>' : mode === 'deny' ? '<svg class="icon"><use href="#i-x"/></svg>' : '-';
  const label = cellLabel({ label: btn.dataset.subjectLabel }, { name: btn.dataset.colLabel }, mode);
  const lockText = btn.dataset.locked ? TBB('integ.keys.cell_locked') : '';
  btn.setAttribute('aria-label', lockText ? `${label}. ${lockText}` : label);
  btn.title = lockText || label;
}

async function cycleCell(btn, grid) {
  // A bridge key's cell is read-only: a forced click sends nothing and the cell stays as it was.
  if (btn.hasAttribute('disabled') || btn.dataset.locked) return;
  const cur = btn.dataset.mode;
  const next = NEXT_MODE[cur] || 'allow';
  const subjectType = btn.dataset.subjectType;
  const subjectId = btn.dataset.subjectId;
  const resourceType = btn.dataset.rtype;
  const resourceId = btn.dataset.rid;
  const action = btn.dataset.action || null;
  paintCell(btn, next); // optimistic
  try {
    if (subjectType === 'api_key') {
      if (next === 'inherit') await ApiBinary.action('apiKeyScopeClearRequest', { keyUid: subjectId, resourceType, resourceId, action });
      else await ApiBinary.action('apiKeyScopeSetRequest', { keyUid: subjectId, resourceType, resourceId, accessLevel: next, action });
    } else if (next === 'inherit') {
      await ApiBinary.action('iamClearPermissionRequest', { resourceType, resourceId, subjectType, subjectId });
    } else {
      await ApiBinary.action('iamSetPermissionRequest', { resourceType, resourceId, subjectType, subjectId, accessLevel: next });
    }
    toast(I18n.t('access_keys.saved'), 'success');
  } catch (e) {
    paintCell(btn, cur);
    toast(bridgeErrorText(e.message) || e.message || I18n.t('common.error'), 'error');
  }
}

// Scope editor reuses the matrix logic for a single api-key (general): jump to
// the Per-klucz matrix and highlight + scroll to that key's row.
function openScopeEditor(keyUid) {
  activeTab = 'matrix';
  matrixSubtab = 'api_key';
  highlightKeyUid = keyUid;
  renderActiveTab();
}

// ---------------------------------------------------------------------------
// Tab: Wg zasobu (transpose - pick a resource, see subjects)
// ---------------------------------------------------------------------------
// Schema-registry scopes as pickable resources: one entry per known instance ×
// organisation, named, never shown by id.
function busSchemaResourceOptions() {
  const ids = busInstances.flatMap((i) => orgs.map((o) => busSchemaScopeId(i.addonId, o.orgId)));
  const names = busSchemaNames(ids);
  return ids.map((id) => ({ id, name: `${names.get(id).instance} · ${names.get(id).org}` }));
}

// Every TentaBus instance's topics, each under the scope id its rights are stored by (the reader's organisation).
async function loadBusTopics() {
  const found = await Promise.all(busInstances.map(async (instance) => {
    try {
      const caps = await ApiBinary.action('busCapabilitiesRequest', { instanceId: instance.addonId });
      const orgId = caps?.payload?.CapabilitiesResponse?.capabilities?.orgId ?? caps?.payload?.capabilities?.orgId ?? '';
      if (!orgId) return [];
      const list = await ApiBinary.action('busTopicListRequest', { instanceId: instance.addonId });
      const topics = list?.payload?.TopicListResponse?.topics ?? [];
      return topics.filter((t) => !t.isDlq && !String(t.name).startsWith('__'))
        .map((t) => ({ id: topicScopeId(instance.addonId, orgId, t.name), name: `${instance.title} · ${t.name}` }));
    } catch { return []; }
  }));
  busTopics = found.flat().sort((a, b) => a.name.localeCompare(b.name));
}

async function renderByResourceTab(body) {
  body.innerHTML = `<div class="empty-big" style="padding:24px;">${escapeHtml(I18n.t('common.loading'))}</div>`;
  await loadSubjectsAndResources();
  if (activeTab !== 'byresource' || !body.isConnected) return; // tab switch or navigation during the load
  if (resourceView === 'topic') await loadBusTopics();
  if (activeTab !== 'byresource' || !body.isConnected) return;
  const cols = resourceView === BUS_SCHEMA_REGISTRY ? busSchemaResourceOptions() : resourceView === 'topic' ? busTopics : (resources[resourceView] || []);
  const opts = cols.map((r) => `<option value="${escapeAttr(r.id)}">${escapeHtml(r.name)}</option>`).join('');
  const sub = (view, label) => `<div class="subtab ${resourceView === view ? 'active' : ''}" data-rv="${view}">${escapeHtml(label)}</div>`;
  body.innerHTML = `
    <div class="tf-section-card">
      <div class="subtabs" id="ak-rsub">
        ${sub('model', I18n.t('access_keys.models'))}
        ${sub('flow', 'Flow')}
        ${sub('alias', I18n.t('access_keys.aliases'))}
        ${sub('model_bundle', I18n.t('access_keys.model_bundles'))}
        ${sub('ml_studio_export', I18n.t('access_keys.ml_studio_projects'))}
        ${sub(BUS_SCHEMA_REGISTRY, I18n.t('access_keys.bus_schema_title'))}
        ${sub('topic', TBB('integ.keys.topics_tab'))}
      </div>
      <div class="ak-form-row"><label>${escapeHtml(I18n.t('access_keys.resource'))}</label><tf-select id="ak-resource" ${resourceView === 'topic' ? 'searchable' : ''}><option value="">-</option>${opts}</tf-select></div>
      <div id="ak-rmatrix"></div>
      ${legend()}
    </div>`;
  body.querySelector('#ak-rsub').addEventListener('click', (e) => { const s = e.target.closest('.subtab'); if (!s) return; resourceView = s.dataset.rv; renderByResourceTab(body); });
  body.querySelector('#ak-resource').addEventListener('change', (e) => {
    const rid = e.detail?.value || e.target.value;
    const col = cols.find((c) => c.id === rid);
    renderResourceMatrix(body.querySelector('#ak-rmatrix'), resourceView, rid, col?.name || rid);
  });
}

async function renderResourceMatrix(grid, rtype, rid, resourceName) {
  if (!rid) { grid.innerHTML = `<div class="empty-big">${escapeHtml(I18n.t('access_keys.pick_resource'))}</div>`; return; }
  const generalKeys = keys.filter((k) => k.keyType === 'general')
    .map((k) => ({ subjectType: 'api_key', subjectId: k.keyId, label: k.name, meta: I18n.t('access_keys.meta_key') }));
  // Only general keys can hold a schema-registry grant; users and groups
  // never reach that REST surface.
  const subjects = rtype === BUS_SCHEMA_REGISTRY || rtype === 'topic' ? generalKeys : [
    ...groups.map((g) => ({ subjectType: 'group', subjectId: g.id, label: groupName(g), meta: I18n.t('access_keys.meta_group') })),
    ...users.map((u) => ({ subjectType: 'user', subjectId: u.id, label: u.username || u.id, meta: I18n.t('access_keys.meta_user') })),
    ...generalKeys,
  ];
  const cols = rtype === BUS_SCHEMA_REGISTRY || rtype === 'topic'
    ? BUS_SCHEMA_ACTIONS.map((action) => ({ type: rtype, id: rid, action, name: busSchemaActionLabel(action), title: `${resourceName} · ${busSchemaActionLabel(action)}` }))
    : [{ type: rtype, id: rid, name: resourceName, title: resourceName }];
  const levels = await Promise.all(subjects.map((s) => loadSubjectLevels(s.subjectType, s.subjectId)));
  if (!grid.isConnected) return;
  const rows = subjects.map((s, i) => {
    // A bridge's key has the rights its routes need and nothing else: the server refuses to change them here.
    const lockedKey = s.subjectType === 'api_key' && keys.some((k) => k.keyId === s.subjectId && k.bridgeLocked === true);
    const cells = cols.map((c) => `<td class="func">${cellBtn(levels[i][scopeKey(c.type, c.id, c.action)] || 'inherit', s, c, lockedKey)}</td>`).join('');
    return `<tr><td class="ak-subject-col"><div class="group-name">${escapeHtml(s.label)}</div><div class="group-meta">${escapeHtml(lockedKey ? TBB('integ.keys.locked_note') : s.meta)}</div></td>${cells}</tr>`;
  }).join('');
  const heads = cols.map((c) => `<th class="func" title="${escapeAttr(c.title)}">${escapeHtml(c.name)}</th>`).join('');
  const defaults = cols.map(() => '<td class="func"><button class="perm-btn deny" type="button" disabled><svg class="icon"><use href="#i-x"/></svg></button></td>').join('');
  grid.innerHTML = `<table class="perm-matrix ak-matrix"><thead><tr><th class="ak-subject-col">${escapeHtml(I18n.t('access_keys.subject'))}</th>${heads}</tr></thead>
    <tbody>${rows}<tr class="row-default"><td class="ak-subject-col"><div class="group-name">${escapeHtml(I18n.t('access_keys.default_v1'))}</div></td>${defaults}</tr></tbody></table>`;
  grid.querySelectorAll('.perm-btn[data-subject-id]').forEach((btn) => btn.addEventListener('click', () => cycleCell(btn, grid)));
}
