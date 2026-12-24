// =============================================================================
// Plik: modules/addons/permissions.js
// Opis: Tab Permissions dla detail addona (admin). Trzy podzakladki:
//       Per grupa (wiersze = grupy, kolumny = uprawnienia),
//       Per user (override dla konkretnego uzytkownika),
//       Default (fallback). Uklad 1:1 z mockupem addons-permissions-20260420.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast, createEchoGuard } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { groupName } from '/js/lib/ready-roles.js';
import { personName } from '/js/lib/user-names.js';
import '/js/components/tf-button.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';

let currentAddonId = null;
let currentAddonName = '';
let currentLogin = '';               // login of the admin using this tab
let builtIn = false;                // an app compiled into Core, not an installed package
let currentContainer = null;
let activeSubtab = 'per_group';

let groups = [];                    // [{groupId, groupName, visible, userCount}]
let permissions = [];               // [{permissionId, displayName, description, risk, sortOrder}]
let usersCatalog = null;            // [{userId, login, name, detail, label}]; null = not loaded
let groupCells = new Map();         // `${groupId}::${pid}` -> grantMode
let userCells = new Map();          // `${userId}::${pid}` -> grantMode
let defaults = new Map();           // pid -> grantMode
let overriddenUserIds = new Set();  // users with at least one explicit grant
let lastChangeBy = '';
let lastChangeAtEpoch = 0;
let unsubscribePush = null;
const echoGuard = createEchoGuard(1500);

const NEXT_MODE_FULL = { allow: 'deny', deny: 'inherit', inherit: 'allow' };
const NEXT_MODE_BINARY = { allow: 'deny', deny: 'allow' };
const MODE_LOOK = {
  allow: { icon: 'check', tone: 'success' },
  deny: { icon: 'x', tone: 'critical' },
  inherit: { icon: 'minus', tone: 'neutral' },
};

export const PermissionsTab = {
  async mount(container, addonId, { addonName, login, isBuiltIn }) {
    currentAddonId = addonId;
    currentAddonName = addonName || addonId;
    currentLogin = login;
    builtIn = isBuiltIn;
    currentContainer = container;
    activeSubtab = 'per_group';
    await loadAll();
    try {
      const client = await ApiBinary.client();
      unsubscribePush = client.addUnsolicitedListener(({ body }) => {
        if (body?._variant !== 'AddonPermissionChangedEventBody') return;
        if (body.addonId !== currentAddonId) return;
        const st = body.subjectType ?? '';
        const sid = body.subjectId ?? '';
        const pid = body.permissionId ?? '';
        const key = `${st}:${sid}:${pid}`;
        // Skip the echo of our own mutation - we already patched the cell optimistically.
        if (echoGuard.isOwnEcho(key)) return;
        refreshMatrixFromRemote().catch(() => {});
      });
    } catch (_) { /* ignore */ }
  },

  unmount() {
    if (unsubscribePush) { unsubscribePush(); unsubscribePush = null; }
    currentAddonId = null;
    currentAddonName = '';
    currentLogin = '';
    builtIn = false;
    currentContainer = null;
    groups = [];
    permissions = [];
    usersCatalog = null;
    groupCells = new Map();
    userCells = new Map();
    defaults = new Map();
    overriddenUserIds = new Set();
    lastChangeBy = '';
    lastChangeAtEpoch = 0;
  },
};

async function loadAll() {
  if (!currentContainer) return;
  currentContainer.innerHTML = `<div class="addons-empty">${escapeHtml(I18n.t('common.loading'))}</div>`;
  try {
    const [catalog, visibility, matrix] = await Promise.all([
      ApiBinary.one('addonPermissionCatalogRequest', { addonId: currentAddonId }),
      ApiBinary.one('addonVisibilityListRequest', { addonId: currentAddonId }),
      ApiBinary.one('addonPermissionMatrixRequest', { addonId: currentAddonId }),
    ]);

    permissions = (catalog.entries || []).map((p) => ({
      permissionId: p.permissionId,
      displayName: localized('permission_name', p.permissionId, p.displayName || p.permissionId),
      description: localized('permission_desc', p.permissionId, p.description),
      risk: p.risk || 'low',
      sortOrder: p.sortOrder ?? 0,
    })).sort((a, b) => a.sortOrder - b.sortOrder);

    groups = (visibility.rows || []).map(toGroup);

    groupCells = new Map();
    userCells = new Map();
    overriddenUserIds = new Set();
    for (const r of (matrix.rows || [])) {
      const st = r.subjectType;
      const sid = String(r.subjectId);
      const pid = r.permissionId;
      const gm = r.grantMode;
      if (st === 'group') {
        groupCells.set(`${sid}::${pid}`, gm);
      } else if (st === 'user') {
        userCells.set(`${sid}::${pid}`, gm);
        overriddenUserIds.add(sid);
      }
    }

    defaults = new Map();
    for (const d of (matrix.defaults || [])) {
      const pid = d.permissionId;
      defaults.set(pid, d.grantMode);
    }

    lastChangeBy = matrix.lastChangeBy ?? '';
    lastChangeAtEpoch = Number(matrix.lastChangeAtEpoch ?? 0);

    renderShell();
  } catch (err) {
    currentContainer.innerHTML = `<div class="addons-empty" style="color:var(--danger);">${escapeHtml(err.message)}</div>`;
  }
}

// Remote-triggered refresh: pull only matrix + visibility (no catalog), then
// re-render the currently active subtab body. Preserves scroll position and
// avoids tearing down the subtab bar + description table.
async function refreshMatrixFromRemote() {
  if (!currentContainer || !currentAddonId) return;
  try {
    const [visibility, matrix] = await Promise.all([
      ApiBinary.one('addonVisibilityListRequest', { addonId: currentAddonId }),
      ApiBinary.one('addonPermissionMatrixRequest', { addonId: currentAddonId }),
    ]);
    groups = (visibility.rows || []).map(toGroup);
    groupCells = new Map();
    userCells = new Map();
    overriddenUserIds = new Set();
    for (const r of (matrix.rows || [])) {
      const st = r.subjectType;
      const sid = String(r.subjectId);
      const pid = r.permissionId;
      const gm = r.grantMode;
      if (st === 'group') {
        groupCells.set(`${sid}::${pid}`, gm);
      } else if (st === 'user') {
        userCells.set(`${sid}::${pid}`, gm);
        overriddenUserIds.add(sid);
      }
    }
    defaults = new Map();
    for (const d of (matrix.defaults || [])) {
      const pid = d.permissionId;
      defaults.set(pid, d.grantMode);
    }
    lastChangeBy = matrix.lastChangeBy ?? '';
    lastChangeAtEpoch = Number(matrix.lastChangeAtEpoch ?? 0);
    const body = currentContainer.querySelector('#perm-subtab-body');
    if (body) await switchSubtab(activeSubtab);
  } catch (_) { /* ignore */ }
}

function toGroup(r) {
  return {
    groupId: String(r.groupId),
    groupName: groupName({ id: String(r.groupId), name: r.groupName }) || I18n.t('references.unavailable.groups'),
    visible: Boolean(r.visible),
    userCount: Number(r.userCount ?? 0),
  };
}

/** An account as this tab shows it: the person's name first, the login beside it when it says more. */
function toAccount(u) {
  const userId = String(u.id);
  const login = u.username || '';
  const name = personName(u.displayName?.trim() || login, userId);
  const detail = login !== name ? login : '';
  return { userId, login, name, detail, label: detail ? `${name} (${detail})` : name };
}

async function ensureUsersCatalog() {
  if (usersCatalog) return;
  try {
    const rows = await ApiBinary.list('usersListRequest', { arrayKey: 'users' });
    usersCatalog = rows.map(toAccount).sort((a, b) => a.label.localeCompare(b.label));
  } catch (_) { /* the view says the list did not load */ }
}

function renderShell() {
  if (!currentContainer) return;
  if (permissions.length === 0) {
    currentContainer.innerHTML = `<div class="addons-empty">${escapeHtml(I18n.t('addon_permissions.catalog_empty'))}</div>`;
    return;
  }

  const tab = (id) => `<tf-tab id="${id}" panel="perm-subtab-body" label="${escapeAttr(I18n.t(`addon_permissions.subtab.${id}`))}"></tf-tab>`;
  currentContainer.innerHTML = `
    <div class="addon-perms">
      <tf-tabs variant="soft" scroll-arrows value="${escapeAttr(activeSubtab)}">${['per_group', 'per_user', 'default'].map(tab).join('')}</tf-tabs>

      <div class="alert info">
        <svg class="icon" width="18" height="18"><use href="#i-info"/></svg>
        <div><strong>${escapeHtml(I18n.t('addon_permissions.resolution_label'))}:</strong> ${escapeHtml(I18n.t('addon_permissions.resolution_order'))}</div>
      </div>

      <div id="perm-subtab-body"></div>

      <div class="section-card">
        <h3><svg class="icon icon-sm"><use href="#i-info"/></svg>${escapeHtml(I18n.t('addon_permissions.descriptions_title'))}</h3>
        <tf-table id="perm-descriptions">
          <tf-column key="name" label="${escapeAttr(I18n.t('addon_permissions.col_permission_id'))}" renderer="html" width="220px"></tf-column>
          <tf-column key="description" label="${escapeAttr(I18n.t('addon_permissions.col_description'))}"></tf-column>
          <tf-column key="risk" label="${escapeAttr(I18n.t('addon_permissions.col_risk'))}" renderer="chip" width="140px"></tf-column>
        </tf-table>
      </div>
    </div>
  `;

  currentContainer.querySelector('#perm-descriptions').rows = permissions.map((p) => ({
    name: nameCell(p.displayName, p.permissionId),
    description: p.description || '',
    risk: { status: riskChipStatus(p.risk), label: I18n.t(`addon_permissions.risk.${p.risk}`) },
  }));
  currentContainer.querySelector('tf-tabs').addEventListener('change', (e) => switchSubtab(e.detail.value));

  switchSubtab(activeSubtab);
}

async function switchSubtab(id) {
  activeSubtab = id;
  const body = currentContainer?.querySelector('#perm-subtab-body');
  if (!body) return;

  if (id === 'per_group') {
    renderPerGroup(body);
  } else if (id === 'per_user') {
    body.innerHTML = `<div class="addons-empty">${escapeHtml(I18n.t('common.loading'))}</div>`;
    await ensureUsersCatalog();
    if (activeSubtab === id && body.isConnected) renderPerUser(body);
  } else if (id === 'default') {
    renderDefault(body);
  }
}

// --- Per group view (mockup 1:1) -------------------------------------------
function renderPerGroup(body) {
  const title = I18n.t('addon_permissions.matrix_title', { name: currentAddonName });
  body.innerHTML = `
    <div class="section-card">
      <h3><svg class="icon icon-sm"><use href="#i-shield"/></svg>${escapeHtml(title)}</h3>
      <div class="section-sub">${escapeHtml(I18n.t('addon_permissions.matrix_subtitle'))}</div>

      ${renderMatrix(I18n.t('addon_permissions.user_group_header'))}

      ${renderLegend()}
    </div>
  `;
  body.querySelector('tf-table').rows = [...groups.map(groupRow), defaultRow()];
}

function groupRow(g) {
  const meta = I18n.t('addon_permissions.group_meta', {
    n: g.userCount,
    visible: I18n.t(g.visible ? 'addon_permissions.visible_yes' : 'addon_permissions.visible_no'),
  });
  return matrixRow(g.groupName, meta, (p) => grantButton('group', g.groupId, g.groupName, p, groupCells, !g.visible));
}

function defaultRow() {
  return {
    ...matrixRow(I18n.t('addon_permissions.default_row_name'), I18n.t('addon_permissions.default_row_meta'), defaultButton),
    _class: 'perm-default',
  };
}

// --- Per user view ---------------------------------------------------------
function renderPerUser(body) {
  if (!usersCatalog) {
    body.innerHTML = `<div class="addons-empty">${escapeHtml(I18n.t('references.list_not_loaded'))}</div>`;
    return;
  }
  const overriddenUsers = usersCatalog.filter((u) => overriddenUserIds.has(u.userId));
  const searchOptions = usersCatalog
    .filter((u) => !overriddenUserIds.has(u.userId))
    .map((u) => `<option value="${escapeAttr(u.userId)}">${escapeHtml(u.label)}</option>`)
    .join('');

  const title = I18n.t('addon_permissions.matrix_title', { name: currentAddonName });

  body.innerHTML = `
    <div class="section-card">
      <h3><svg class="icon icon-sm"><use href="#i-user"/></svg>${escapeHtml(title)}</h3>
      <div class="section-sub">${escapeHtml(I18n.t('addon_permissions.per_user_subtitle'))}</div>

      <div style="display:flex;gap:8px;align-items:center;margin-bottom:12px;">
        <tf-select id="perm-user-add" aria-label="${escapeAttr(I18n.t('addon_permissions.per_user_search_placeholder'))}" style="min-width:min(280px, 100%);">
          <option value="">${escapeHtml(I18n.t('addon_permissions.per_user_search_placeholder'))}</option>
          ${searchOptions}
        </tf-select>
      </div>

      ${overriddenUsers.length === 0 ? `
        <div class="addons-empty">${escapeHtml(I18n.t('addon_permissions.per_user_empty'))}</div>
      ` : `
        ${renderMatrix(I18n.t('addon_permissions.user_header'))}
        ${renderLegend()}
      `}
    </div>
  `;
  const table = body.querySelector('tf-table');
  if (table) {
    table.rows = overriddenUsers.map((u) => matrixRow(u.name, u.detail, (p) => grantButton('user', u.userId, u.label, p, userCells)));
  }

  body.querySelector('#perm-user-add')?.addEventListener('change', (e) => {
    const val = e.detail?.value || '';
    if (!val) return;
    overriddenUserIds.add(val);
    renderPerUser(body);
  });
}

// --- Default subtab --------------------------------------------------------
function renderDefault(body) {
  body.innerHTML = `
    <div class="section-card">
      <h3><svg class="icon icon-sm"><use href="#i-shield"/></svg>${escapeHtml(I18n.t('addon_permissions.default.title'))}</h3>
      <div class="section-sub">${escapeHtml(I18n.t('addon_permissions.default.description'))}</div>

      <tf-table variant="flush">
        <tf-column key="name" label="${escapeAttr(I18n.t('addon_permissions.col_permission_id'))}" renderer="html"></tf-column>
        <tf-column key="setting" label="${escapeAttr(I18n.t('addon_permissions.column_default'))}" renderer="node"></tf-column>
      </tf-table>
    </div>
  `;
  body.querySelector('tf-table').rows = permissions.map((p) => ({ name: nameCell(p.displayName, p.permissionId), setting: defaultButton(p) }));
}

// --- Shared rendering helpers ----------------------------------------------
/**
 * A built-in app's permission in the reader's language where there is a text for it. The manifest's
 * own otherwise: an installed add-on may give the same id to a permission that means something else.
 */
function localized(kind, permissionId, fallback) {
  if (!builtIn) return fallback;
  const key = `addon_permissions.${kind}.${String(permissionId).replace(/\./g, '_')}`;
  const text = I18n.t(key);
  return text && text !== key ? text : fallback;
}

/** A name with what explains it below. In one line: a table cell shows a line break of its markup. */
function nameCell(name, detail) {
  return `<div class="tf-table__cell-title tf-table__cell-title--strong">${escapeHtml(name)}</div>${detail ? `<div class="tf-table__cell-sub">${escapeHtml(detail)}</div>` : ''}`;
}

const permissionKey = (p) => `permission:${p.permissionId}`;

/** One column per permission can be far wider than the screen, so the name of the row stays pinned and arrows show the rest. */
function renderMatrix(subjectHeader) {
  return `
    <tf-table variant="flush" scroll-arrows>
      <tf-column key="name" label="${escapeAttr(subjectHeader)}" renderer="html" sticky></tf-column>
      ${permissions.map((p) => `<tf-column key="${escapeAttr(permissionKey(p))}" label="${escapeAttr(p.displayName)}" hint="${escapeAttr(p.description || '')}" renderer="node"></tf-column>`).join('')}
    </tf-table>
  `;
}

function matrixRow(name, detail, button) {
  return { name: nameCell(name, detail), ...Object.fromEntries(permissions.map((p) => [permissionKey(p), button(p)])) };
}

function grantButton(subjectType, subjectId, subject, p, cells, locked = false) {
  const { permissionId } = p;
  const key = `${subjectId}::${permissionId}`;
  return settingButton({
    subject, permission: p.displayName, mode: locked ? 'inherit' : cells.get(key) || 'inherit', locked, next: NEXT_MODE_FULL,
    keep: (mode) => cells.set(key, mode), echo: `${subjectType}:${subjectId}:${permissionId}`,
    save: (grantMode) => ApiBinary.action('addonPermissionSetRequest', { addonId: currentAddonId, subjectType, subjectId, permissionId, grantMode }),
  });
}

function defaultButton(p) {
  const { permissionId } = p;
  const cells = defaults;
  return settingButton({
    subject: I18n.t('addon_permissions.default_row_name'), permission: p.displayName, mode: cells.get(permissionId) || 'deny', next: NEXT_MODE_BINARY,
    keep: (mode) => cells.set(permissionId, mode), echo: `::${permissionId}`,
    save: (grantMode) => ApiBinary.action('addonPermissionDefaultSetRequest', { addonId: currentAddonId, permissionId, grantMode }),
  });
}

/**
 * One setting of the matrix. The button shows only a tick, a cross or a dash, so its name says in
 * words whose setting it is, for which permission and its state. A press moves on to the next one
 * at once; a change the server refuses goes back. The button itself stays, and the focus with it.
 */
function settingButton({ subject, permission, mode, locked, next, keep, echo, save }) {
  const button = document.createElement('tf-button');
  button.setAttribute('variant', 'outline');
  button.setAttribute('size', 'sm');
  button.toggleAttribute('disabled', !!locked);
  let shown;
  const show = (value) => {
    shown = value;
    const { icon, tone } = MODE_LOOK[value];
    button.setAttribute('icon', icon);
    button.setAttribute('tone', tone);
    const label = I18n.t('addon_permissions.cell_label', { subject, permission, state: I18n.t(`addon_permissions.grant.${locked ? 'locked' : value}`) });
    button.setAttribute('aria-label', label);
    button.setAttribute('title', label);
  };
  show(MODE_LOOK[mode] ? mode : 'inherit');
  button.addEventListener('click', async () => {
    if (locked) return;
    const before = shown;
    const after = next[before] || 'allow';
    keep(after);
    show(after);
    echoGuard.markLocal(echo);
    try {
      await save(after);
      bumpLastChange();
      toast(I18n.t('addon_permissions.saved'), 'success');
    } catch (err) {
      keep(before);
      show(before);
      toast(`${I18n.t('common.error')}: ${err.message}`, 'error');
    }
  });
  return button;
}

// The server names the author by login; the person's name joins it once the list of users is loaded.
function lastChangeText() {
  if (!(lastChangeAtEpoch > 0)) return '';
  const author = lastChangeBy && (usersCatalog?.find((u) => u.login === lastChangeBy)?.label ?? lastChangeBy);
  const when = new Date(lastChangeAtEpoch * 1000).toLocaleString(I18n.getLanguage());
  return I18n.t('addon_permissions.last_change', { details: [author, when].filter(Boolean).join(' · ') });
}

function renderLegend() {
  return `
    <div class="legend">
      <div class="li"><span class="dot allow"></span>${escapeHtml(I18n.t('addon_permissions.legend_allow_desc'))}</div>
      <div class="li"><span class="dot deny"></span>${escapeHtml(I18n.t('addon_permissions.legend_deny_desc'))}</div>
      <div class="li"><span class="dot inherit"></span>${escapeHtml(I18n.t('addon_permissions.legend_inherit_desc'))}</div>
      <div class="li" data-role="last-change" style="margin-left:auto;">${escapeHtml(lastChangeText())}</div>
    </div>
  `;
}

function riskChipStatus(risk) {
  switch (risk) {
    case 'medium': return 'warn';
    case 'high': return 'err';
    case 'critical': return 'err';
    case 'low':
    default: return 'info';
  }
}

// Patches the "last change" line in the legend in place, without rebuilding
// the matrix. Called after a successful local mutation.
function bumpLastChange() {
  lastChangeBy = currentLogin;
  lastChangeAtEpoch = Math.floor(Date.now() / 1000);
  const line = currentContainer?.querySelector('[data-role="last-change"]');
  if (line) line.textContent = lastChangeText();
}
