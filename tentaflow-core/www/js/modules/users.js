// =============================================================================
// Plik: modules/users.js
// Opis: Admin screen: lista userow + grupy. Uzywa <tf-screen> jako shell.
//       Naglowek = slot="breadcrumb" + slot="header" (.tf-page-header albo
//       .tf-detail-header) + slot="tabs" (<tf-tabs>). Body na widokach detail
//       to stack .tf-section-card (brak split/aside - wzorzec wg mockupu
//       addons-permissions). Nawigacja wstecz idzie przez breadcrumb.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { showDataAccess } from './users-data-access.js';
import { lockForReaders, readsOnly } from '/js/lib/read-only.js';
import { holds } from '/js/lib/session-rights.js';
import { PREVIOUS_ACCESS, ROLES, groupName, groupSays, isBuiltIn, isRoleGroup, previousAccessNote, roleName, roleSays } from '/js/lib/ready-roles.js';

let me = null;
let users = [];
let groups = [];
let activeTab = 'users'; // 'users' | 'groups'
let filter = 'all';
let searchQuery = '';
// View state: 'list' | 'user-detail' | 'group-detail'.
let view = 'list';
let detailEntityId = null;
let detailTab = 'profile';

// What the chosen role or account status means, shown under its field.
const says = (id, value) => (id === 'u-role'
  ? roleSays(value)
  : I18n.t(value === 'active' ? 'users.status_active_desc' : 'users.status_disabled_desc'));

const UsersScreen = {
  get title() { return I18n.t('users.title'); },
  render() {
    return `<div id="users-root"></div>`;
  },
  /** `#/users?group=<id>` and `#/users?user=<id>` open that page. */
  async mount(params = {}) {
    try {
      me = await ApiBinary.one('authMeRequest');
    } catch { me = null; }
    const root = byId('users-root');
    if (!root) return;
    if (!me || (me.role !== 'admin' && !holds(me, 'iam.read'))) {
      root.innerHTML = `<div class="card"><p>${escapeHtml(I18n.t('users.admin_only'))}</p></div>`;
      return;
    }
    await loadData();
    if (params.group) openGroupDetail(params.group);
    else if (params.user) openUserDetail(params.user);
    else renderActive();
  },
  unmount() {
    me = null; users = []; groups = [];
  },
};

async function loadData() {
  try {
    const [u, g] = await Promise.all([
      ApiBinary.action('iamListUsersRequest').then((r) => r?.users ?? []),
      ApiBinary.action('iamListGroupsRequest').then((r) => r?.groups ?? []),
    ]);
    users = Array.isArray(u) ? u : [];
    groups = Array.isArray(g) ? g : [];
  } catch (e) {
    toast(e.message || I18n.t('users.load_failed'), 'error');
  }
}

function renderActive() {
  const root = byId('users-root');
  if (!root) return;
  if (view === 'user-detail') {
    const u = users.find((x) => x.id === detailEntityId);
    if (!u) { view = 'list'; return renderActive(); }
    renderUserDetailScreen(root, u);
    return;
  }
  if (view === 'group-detail') {
    const g = groups.find((x) => x.id === detailEntityId);
    if (!g) { view = 'list'; return renderActive(); }
    renderGroupDetailScreen(root, g);
    return;
  }
  renderListScreen(root);
}

// ---- LIST SCREEN ----

function renderListScreen(root) {
  const isUsers = activeTab === 'users';
  const active = users.filter((u) => u.isActive).length;
  const inactive = users.length - active;
  const admin = users.filter((u) => u.readyRole === 'administrator').length;
  const subtitle = isUsers
    ? `${I18n.t('users.count_users', { n: users.length })} · ${I18n.t('users.sub_active', { n: active })} · ${I18n.t('users.sub_inactive', { n: inactive })} · ${I18n.t('users.sub_admin', { n: admin })}`
    : I18n.t('users.count_groups', { n: groups.length });
  const title = isUsers ? I18n.t('users.title') : I18n.t('users.tab_groups');
  const count = isUsers ? users.length : groups.length;
  const addLabel = isUsers ? I18n.t('users.new_user') : I18n.t('users.new_group');
  const addId = isUsers ? 'btn-add-user' : 'btn-add-group';

  const searchToolbar = isUsers ? `
    <div class="users-toolbar">
      <tf-searchbox id="users-search" placeholder="${escapeAttr(I18n.t('users.search_ph'))}" debounce="120" value="${escapeAttr(searchQuery)}"></tf-searchbox>
      <div class="tf-filter-group" id="users-filter-group">
        <tf-chip class="filter-chip" clickable ${filter === 'all' ? 'active' : ''} data-filter="all">${escapeHtml(I18n.t('users.filter_all'))}</tf-chip>
        <tf-chip class="filter-chip" clickable ${filter === 'active' ? 'active' : ''} data-filter="active">${escapeHtml(I18n.t('users.filter_active'))}</tf-chip>
        <tf-chip class="filter-chip" clickable ${filter === 'admin' ? 'active' : ''} data-filter="admin">${escapeHtml(I18n.t('users.filter_admin'))}</tf-chip>
        <tf-chip class="filter-chip" clickable ${filter === 'no_role' ? 'active' : ''} data-filter="no_role">${escapeHtml(roleName(null))}</tf-chip>
        <tf-chip class="filter-chip" clickable ${filter === 'inactive' ? 'active' : ''} data-filter="inactive">${escapeHtml(I18n.t('users.filter_inactive'))}</tf-chip>
        <tf-chip class="filter-chip" clickable ${filter === 'sso' ? 'active' : ''} data-filter="sso">${escapeHtml(I18n.t('users.filter_sso'))}</tf-chip>
      </div>
    </div>
  ` : '';

  root.innerHTML = `
    <tf-screen>
      <div slot="breadcrumb" class="tf-breadcrumb">
        <span class="crumb current">${escapeHtml(title)}</span>
      </div>
      <div slot="header" class="tf-detail-header">
        <div class="big-ico">
          <svg viewBox="0 0 24 24"><use href="#i-${isUsers ? 'user' : 'users'}"/></svg>
        </div>
        <div class="d-meta">
          <div class="d-name">${escapeHtml(title)} <span style="color:var(--text-3);font-weight:600;font-size:15px;">· ${count}</span></div>
          <div class="d-sub">${escapeHtml(subtitle)}</div>
        </div>
        <div class="d-actions">
          <tf-button data-write variant="primary" icon="plus" id="${addId}">${escapeHtml(addLabel)}</tf-button>
        </div>
      </div>
      <tf-tabs slot="tabs" variant="underline" value="${activeTab}" id="users-tabs-nav">
        <tf-tab id="users" icon="user" count="${users.length}">${escapeHtml(I18n.t('users.tab_users'))}</tf-tab>
        <tf-tab id="groups" icon="users" count="${groups.length}">${escapeHtml(I18n.t('users.tab_groups'))}</tf-tab>
      </tf-tabs>
      ${previousAccessNote(groups)}
      ${searchToolbar}
      <div class="tf-section-card" style="padding:0;" id="users-list-body">${isUsers ? renderUsersTable() : renderGroupsTable()}</div>
    </tf-screen>
  `;

  const screen = root.querySelector('tf-screen');
  byId('users-tabs-nav')?.addEventListener('change', (e) => {
    activeTab = e.detail?.value || 'users';
    renderActive();
  });
  byId(addId)?.addEventListener('click', isUsers ? openCreateUserModal : openCreateGroupModal);
  screen?.addEventListener('click', handleListClick);
  const sb = byId('users-search');
  if (sb) {
    sb.addEventListener('input', (e) => {
      searchQuery = e.detail?.value ?? e.target?.value ?? '';
      rerenderUsersTable();
    });
  }
}

function filteredUsers() {
  const q = searchQuery.trim().toLowerCase();
  return users.filter((u) => {
    if (filter === 'active' && !u.isActive) return false;
    if (filter === 'inactive' && u.isActive) return false;
    if (filter === 'admin' && u.readyRole !== 'administrator') return false;
    if (filter === 'no_role' && u.readyRole) return false;
    if (filter === 'sso' && !u.ssoProvider) return false;
    if (!q) return true;
    const hay = `${u.username} ${u.displayName || ''} ${u.email || ''}`.toLowerCase();
    return hay.includes(q);
  });
}

function renderUsersTable() {
  const list = filteredUsers();
  if (list.length === 0) {
    const empty = users.length === 0 ? I18n.t('users.no_users') : I18n.t('users.no_match');
    return `<div class="users-empty">${escapeHtml(empty)}</div>`;
  }
  const body = list.map(renderUserRow).join('');
  return `
    <table class="tf-accounts-table">
      <thead>
        <tr>
          <th>${escapeHtml(I18n.t('users.col_user'))}</th>
          <th>${escapeHtml(I18n.t('users.col_role'))}</th>
          <th>${escapeHtml(I18n.t('users.col_groups'))}</th>
          <th>${escapeHtml(I18n.t('users.col_source'))}</th>
          <th>${escapeHtml(I18n.t('users.col_last_login'))}</th>
          <th class="actions-col">${escapeHtml(I18n.t('users.col_actions'))}</th>
        </tr>
      </thead>
      <tbody>${body}</tbody>
    </table>
  `;
}

function rerenderUsersTable() {
  const host = byId('users-list-body');
  if (!host) return;
  host.innerHTML = renderUsersTable();
  // Reset active state chip jesli nie ma selektora .filter-chip[active]
  const fg = byId('users-filter-group');
  if (fg) {
    fg.querySelectorAll('.filter-chip').forEach((c) => {
      if (c.dataset.filter === filter) c.setAttribute('active', '');
      else c.removeAttribute('active');
    });
  }
}

function initials(u) {
  return (u.displayName || u.username || '?')
    .split(/\s+/).map((p) => p[0]).filter(Boolean).slice(0, 2).join('').toUpperCase();
}

// An account without a ready role has only what its groups and exceptions give it,
// so the list says it.
function rolePill(u) {
  const tone = { administrator: 'role-admin' }[u.readyRole] || (u.readyRole ? 'role-power' : 'role-none');
  return `<span class="role-pill ${tone}">${escapeHtml(roleName(u.readyRole))}</span>`;
}

function sourceLabel(u) {
  return u.ssoProvider ? `SSO · ${u.ssoProvider}` : I18n.t('users.source_local');
}

function sourcePill(u) {
  return `<span class="status-pill ${u.ssoProvider ? 'sso' : 'local'}">${escapeHtml(sourceLabel(u))}</span>`;
}

function formatRelative(value) {
  if (!value) return '-';
  // Accept both epoch seconds and ISO/SQL date strings - the backend sends a
  // timestamp string, so Number(value) would be NaN and render "NaN … temu".
  let epochSeconds = Number(value);
  if (!Number.isFinite(epochSeconds)) {
    const parsed = Date.parse(String(value).replace(' ', 'T'));
    if (!Number.isFinite(parsed)) return '-';
    epochSeconds = Math.floor(parsed / 1000);
  }
  const diff = Math.floor(Date.now() / 1000) - epochSeconds;
  if (!Number.isFinite(diff)) return '-';
  if (diff < 60) return I18n.t('users.time_now');
  if (diff < 3600) return I18n.t('users.time_min', { n: Math.floor(diff / 60) });
  if (diff < 86400) return I18n.t('users.time_hour', { n: Math.floor(diff / 3600) });
  if (diff < 86400 * 7) return I18n.t('users.time_day', { n: Math.floor(diff / 86400) });
  if (diff < 86400 * 60) return I18n.t('users.time_week', { n: Math.floor(diff / 86400 / 7) });
  return I18n.t('users.time_month', { n: Math.floor(diff / 86400 / 30) });
}

function renderUserRow(u) {
  const statusPill = u.isActive
    ? `<span class="status-pill ok">${escapeHtml(I18n.t('users.status_active'))}</span>`
    : `<span class="status-pill off">${escapeHtml(I18n.t('users.status_inactive'))}</span>`;
  const groupTagsHtml = (u.groupIds || [])
    .map((gid) => groups.find((g) => g.id === gid))
    .filter((g) => g && !isRoleGroup(g))
    .map((g) => `<span class="group-tag">${escapeHtml(groupName(g))}</span>`)
    .join('');
  return `
    <tr data-user-id="${escapeAttr(u.id)}">
      <td>
        <div class="tf-account-cell">
          <div class="tf-account-avatar">${escapeHtml(initials(u))}</div>
          <div>
            <div class="tf-account-name">${escapeHtml(u.displayName || u.username)} ${statusPill}</div>
            <div class="tf-account-sub">${escapeHtml(u.email || u.username)}</div>
          </div>
        </div>
      </td>
      <td>${rolePill(u)}</td>
      <td><div class="group-tag-list">${groupTagsHtml || `<span style="color:var(--text-3); font-size:11px;">-</span>`}</div></td>
      <td>${sourcePill(u)}</td>
      <td style="color:var(--text-3); font-size:11px;">${escapeHtml(formatRelative(u.lastLoginAt))}</td>
      <td class="actions-col">
        <div class="row-actions">
          <tf-button data-write variant="ghost" size="sm" icon="edit" data-action="edit-user" title="${escapeAttr(I18n.t('users.edit'))}"></tf-button>
          <tf-button data-write variant="ghost" size="sm" icon="trash" data-action="delete-user" title="${escapeAttr(I18n.t('users.delete'))}"></tf-button>
        </div>
      </td>
    </tr>
  `;
}

function renderGroupsTable() {
  if (groups.length === 0) {
    return `<div class="users-empty">${escapeHtml(I18n.t('users.no_groups_yet'))}</div>`;
  }
  const body = groups.map(renderGroupRow).join('');
  return `
    <table class="tf-accounts-table">
      <thead>
        <tr>
          <th>${escapeHtml(I18n.t('users.col_group'))}</th>
          <th>${escapeHtml(I18n.t('users.col_members'))}</th>
          <th>${escapeHtml(I18n.t('users.col_description'))}</th>
          <th class="actions-col">${escapeHtml(I18n.t('users.col_actions'))}</th>
        </tr>
      </thead>
      <tbody>${body}</tbody>
    </table>
  `;
}

function renderGroupRow(g) {
  const gIcon = `<svg viewBox="0 0 24 24"><use href="#i-users"/></svg>`;
  return `
    <tr data-group-id="${escapeAttr(g.id)}">
      <td>
        <div class="tf-account-cell">
          <div class="tf-account-avatar">${gIcon}</div>
          <div>
            <div class="tf-account-name">${escapeHtml(groupName(g))}</div>
            ${isBuiltIn(g) ? `<div class="tf-account-sub">${escapeHtml(I18n.t(isRoleGroup(g) ? 'ready_roles.of_a_role' : 'ready_roles.from_update'))}</div>` : ''}
          </div>
        </div>
      </td>
      <td><span class="group-tag">${escapeHtml(I18n.t('users.members_count', { n: g.memberCount || 0 }))}</span></td>
      <td style="color:var(--text-2); font-size:12px;">${escapeHtml(groupSays(g) || '-')}</td>
      <td class="actions-col">
        <div class="row-actions">
          <tf-button data-write variant="ghost" size="sm" icon="edit" data-action="edit-group" title="${escapeAttr(I18n.t('users.edit'))}"></tf-button>
          ${isRoleGroup(g) ? '' : `<tf-button data-write variant="ghost" size="sm" icon="trash" data-action="delete-group" title="${escapeAttr(I18n.t('users.delete'))}"></tf-button>`}
        </div>
      </td>
    </tr>
  `;
}

function handleListClick(e) {
  const row = e.target.closest('[data-user-id]');
  const groupRow = e.target.closest('[data-group-id]');
  const actionBtn = e.target.closest('[data-action]');
  if (actionBtn) {
    e.stopPropagation();
    const action = actionBtn.dataset.action;
    if (action === 'edit-user' && row) {
      openUserDetail(row.dataset.userId);
    } else if (action === 'delete-user' && row) {
      const u = users.find((x) => String(x.id) === row.dataset.userId);
      if (u) confirmDeleteUser(u);
    } else if (action === 'edit-group' && groupRow) {
      openGroupDetail(groupRow.dataset.groupId);
    } else if (action === 'delete-group' && groupRow) {
      const g = groups.find((x) => String(x.id) === groupRow.dataset.groupId);
      if (g) confirmDeleteGroup(g);
    }
    return;
  }
  const chipFilter = e.target.closest('[data-filter]');
  if (chipFilter) {
    filter = chipFilter.dataset.filter;
    rerenderUsersTable();
    return;
  }
  if (row) {
    openUserDetail(row.dataset.userId);
  } else if (groupRow) {
    openGroupDetail(groupRow.dataset.groupId);
  }
}

function openUserDetail(id) {
  detailEntityId = id;
  detailTab = 'profile';
  view = 'user-detail';
  renderActive();
}

function openGroupDetail(id) {
  detailEntityId = id;
  detailTab = 'info';
  view = 'group-detail';
  renderActive();
}

function backToList() {
  view = 'list';
  detailEntityId = null;
  renderActive();
}

// ---- USER DETAIL SCREEN ----

function renderUserDetailScreen(root, u) {
  const userGroups = (u.groupIds || [])
    .map((gid) => groups.find((g) => g.id === gid))
    .filter((g) => g && !isRoleGroup(g));
  const displayName = u.displayName || u.username;
  const subLine = u.email || u.username;
  const chev = '<svg viewBox="0 0 24 24"><polyline points="9 18 15 12 9 6"/></svg>';

  const chip = (status, label) => `<tf-chip status="${status}" label="${escapeAttr(label)}"></tf-chip>`;
  const badges = chip(u.readyRole ? 'info' : 'warn', roleName(u.readyRole))
    + chip(u.isActive ? 'ok' : 'neutral', I18n.t(u.isActive ? 'users.status_active' : 'users.status_inactive'))
    + chip(u.ssoProvider ? 'info' : 'neutral', sourceLabel(u))
    + chip('neutral', userGroups.length ? I18n.t('users.count_groups', { n: userGroups.length }) : I18n.t('users.no_groups'));

  root.innerHTML = `
    <tf-screen>
      <div slot="breadcrumb" class="tf-breadcrumb">
        <span class="crumb" data-action="back">${escapeHtml(I18n.t('users.title'))}</span>
        <span class="sep">${chev}</span>
        <span class="crumb current">${escapeHtml(displayName)}</span>
      </div>
      <div slot="header" class="users-head">
        <div class="tf-detail-header">
          <div class="big-ico">${escapeHtml(initials(u))}</div>
          <div class="d-meta">
            <div class="d-name">${escapeHtml(displayName)}</div>
            <div class="d-sub">${escapeHtml(subLine)}</div>
            <div class="d-badges">${badges}</div>
          </div>
          <div class="d-actions">
            <tf-button data-write variant="outline" icon="key" data-action="reset-pw">${escapeHtml(I18n.t('users.reset_password'))}</tf-button>
            <tf-button data-write variant="danger" data-action="delete-user">${escapeHtml(I18n.t('users.delete_account'))}</tf-button>
          </div>
        </div>
      </div>
      <tf-tabs slot="tabs" variant="underline" value="${detailTab}" id="ud-tabs">
        <tf-tab id="profile" icon="user">${escapeHtml(I18n.t('users.tab_profile'))}</tf-tab>
        <tf-tab id="groups" icon="users" count="${userGroups.length}">${escapeHtml(I18n.t('users.tab_groups'))}</tf-tab>
        <tf-tab id="perms" icon="shield">${escapeHtml(I18n.t('users.tab_perms'))}</tf-tab>
        ${readsOnly() ? '' : `<tf-tab id="access" icon="database">${escapeHtml(I18n.t('member_access.tab'))}</tf-tab>`}
      </tf-tabs>
      <div id="ud-main">${renderUserDetailPanel(u)}</div>
    </tf-screen>
  `;
  // On the screen drawn for this user, not on the root that outlives it: the
  // listener of an account opened earlier would save the visible form to it too.
  wireUserDetail(root.querySelector('tf-screen'), u);
  lockForReaders(root.querySelector('#ud-main'));
}

function describedSelect(id, label, value, options) {
  const items = options.map(([key, name]) => `<option value="${key}">${escapeHtml(name)}</option>`).join('');
  return `<tf-select id="${id}" label="${escapeAttr(I18n.t(label))}" aria-label="${escapeAttr(I18n.t(label))}"
    hint="${escapeAttr(says(id, value))}" value="${escapeAttr(value)}">${items}</tf-select>`;
}

/** The choice of a ready role. No role is chosen for anybody: `none` says what the empty value means. */
function roleSelect(value, none) {
  const options = ROLES.map((key) => [key, roleName(key)]);
  return describedSelect('u-role', 'users.field_role', value, value ? options : [['', none], ...options]);
}

function renderUserDetailPanel(u) {
  const selectedGroupIds = new Set(u.groupIds || []);
  if (detailTab === 'profile') {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.tab_profile'))}</h3>
        <div class="users-form-row">
          <div class="field"><tf-input id="u-username" label="${escapeAttr(I18n.t('users.field_username'))}" value="${escapeAttr(u.username || '')}" disabled></tf-input></div>
          <div class="field"><tf-input id="u-display" label="${escapeAttr(I18n.t('users.field_display'))}" value="${escapeAttr(u.displayName || '')}"></tf-input></div>
        </div>
        <div class="users-form-row full">
          <div class="field"><tf-input id="u-email" type="email" label="${escapeAttr(I18n.t('users.field_email'))}" value="${escapeAttr(u.email || '')}"></tf-input></div>
        </div>
      </div>
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.field_role'))} &middot; ${escapeHtml(I18n.t('users.field_status'))}</h3>
        <div class="users-form-row">
          <div class="field">${roleSelect(u.readyRole || '', roleName(null))}</div>
          <div class="field">${describedSelect('u-status', 'users.field_status', u.isActive ? 'active' : 'disabled', [
    ['active', I18n.t('users.status_active')], ['disabled', I18n.t('users.status_inactive')],
  ])}</div>
        </div>
        <p class="form-hint" id="u-role-ends" hidden>${escapeHtml(I18n.t('ready_roles.ends_previous_access'))}</p>
        <div class="section-footer">
          <tf-button variant="ghost" data-action="back">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
          <tf-button data-write variant="primary" data-action="save-profile">${escapeHtml(I18n.t('users.save_changes'))}</tf-button>
        </div>
        <div class="form-error" hidden></div>
      </div>
    `;
  }
  if (detailTab === 'groups') {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.field_groups'))}</h3>
        <p class="section-sub">${escapeHtml(I18n.t('users.groups_note'))}</p>
        <div id="u-groups-picker">${renderGroupPicker(selectedGroupIds)}</div>
        <div class="section-footer">
          <tf-button data-write variant="primary" data-action="save-groups">${escapeHtml(I18n.t('users.save_changes'))}</tf-button>
        </div>
      </div>
    `;
  }
  if (detailTab === 'access') {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('member_access.title'))}</h3>
        <div id="ud-access"></div>
      </div>
    `;
  }
  return `
    <div class="tf-section-card">
      <h3>${escapeHtml(I18n.t('users.tab_perms'))}</h3>
      <div class="perm-header-hint">${escapeHtml(I18n.t('users.perms_user_effective'))}</div>
      <div id="ud-perms-body"><div class="users-empty">${escapeHtml(I18n.t('common.loading'))}</div></div>
    </div>
  `;
}

function wireUserDetail(host, u) {
  const selectedGroupIds = new Set(u.groupIds || []);
  const loadTab = () => {
    if (detailTab === 'perms') loadSubjectPermissions('user', u.id, host.querySelector('#ud-perms-body'));
    if (detailTab === 'access') showDataAccess(host.querySelector('#ud-access'), u, me.orgId);
  };

  const tabsEl = host.querySelector('#ud-tabs');
  tabsEl?.addEventListener('change', (e) => {
    detailTab = e.detail?.value || 'profile';
    const main = host.querySelector('#ud-main');
    if (main) main.innerHTML = renderUserDetailPanel(u);
    const pickerHost = host.querySelector('#u-groups-picker');
    if (pickerHost) wireGroupPicker(pickerHost, selectedGroupIds);
    loadTab();
  });
  // The tab chosen before a refresh is drawn again.
  loadTab();
  const held = (u.groupIds || []).map((id) => groups.find((g) => g.id === id));
  host.addEventListener('change', (e) => {
    if (!['u-role', 'u-status'].includes(e.target.id)) return;
    const value = e.detail?.value ?? '';
    e.target.setAttribute('hint', says(e.target.id, value));
    if (e.target.id !== 'u-role') return;
    // A role takes the place of the access from before the roles.
    const ends = value !== (u.readyRole || '') && held.some((g) => g?.id === PREVIOUS_ACCESS);
    host.querySelector('#u-role-ends').hidden = !ends;
  });

  host.addEventListener('click', async (e) => {
    const btn = e.target.closest('[data-action]');
    if (!btn) return;
    const action = btn.dataset.action;
    if (action === 'back') return backToList();
    if (action === 'delete-user') {
      if (!confirm(I18n.t('users.confirm_delete_user', { name: u.username }))) return;
      try {
        await ApiBinary.action('iamDeleteUserRequest', { userId: u.id });
        toast(I18n.t('users.deleted'), 'success');
        await loadData();
        backToList();
      } catch (err) { toast(err.message, 'error'); }
      return;
    }
    if (action === 'reset-pw') {
      const newPw = prompt(I18n.t('users.reset_prompt'));
      if (!newPw) return;
      try {
        await ApiBinary.action('iamResetUserPasswordRequest', { userId: u.id, newPassword: newPw });
        toast(I18n.t('users.password_reset'), 'success');
      } catch (err) { toast(err.message, 'error'); }
      return;
    }
    if (action === 'save-profile') {
      try {
        await ApiBinary.action('iamUpdateUserRequest', {
          userId: u.id,
          displayName: host.querySelector('#u-display').value.trim(),
          email: host.querySelector('#u-email').value.trim(),
          isActive: host.querySelector('#u-status').value === 'active',
          role: host.querySelector('#u-role').value || '',
        });
        toast(I18n.t('users.saved'), 'success');
        await loadData();
        renderActive();
      } catch (err) {
        const fe = host.querySelector('.form-error');
        if (fe) { fe.hidden = false; fe.textContent = err.message; }
      }
      return;
    }
    if (action === 'save-groups') {
      try {
        await ApiBinary.action('iamSetUserGroupsRequest', { userId: u.id, groupIds: Array.from(selectedGroupIds) });
        toast(I18n.t('users.saved'), 'success');
        await loadData();
        renderActive();
      } catch (err) { toast(err.message, 'error'); }
    }
  });

  const pickerHost = host.querySelector('#u-groups-picker');
  if (pickerHost) wireGroupPicker(pickerHost, selectedGroupIds);
}

// ---- GROUP DETAIL SCREEN ----

function renderGroupDetailScreen(root, g) {
  const membersCount = g.memberCount || 0;
  const subLine = groupSays(g);
  const chev = '<svg viewBox="0 0 24 24"><polyline points="9 18 15 12 9 6"/></svg>';
  const groupIco = '<svg viewBox="0 0 24 24" stroke="currentColor" fill="none" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/></svg>';
  const membersChip = `<tf-chip variant="accent">${escapeHtml(I18n.t('users.members_count', { n: membersCount }))}</tf-chip>`;

  root.innerHTML = `
    <tf-screen>
      <div slot="breadcrumb" class="tf-breadcrumb">
        <span class="crumb" data-action="back">${escapeHtml(I18n.t('users.tab_groups'))}</span>
        <span class="sep">${chev}</span>
        <span class="crumb current">${escapeHtml(groupName(g))}</span>
      </div>
      <div slot="header" class="tf-detail-header">
        <div class="big-ico" style="background:linear-gradient(135deg,#a78bfa,#6366f1);">${groupIco}</div>
        <div class="d-meta">
          <div class="d-name">${escapeHtml(groupName(g))}</div>
          <div class="d-sub">${escapeHtml(subLine)}</div>
          <div class="d-badges">${membersChip}</div>
        </div>
        <div class="d-actions">
          ${isRoleGroup(g) ? '' : `<tf-button data-write variant="danger" data-action="delete-group">${escapeHtml(I18n.t('users.delete_group'))}</tf-button>`}
        </div>
      </div>
      <tf-tabs slot="tabs" variant="underline" value="${detailTab}" id="gd-tabs">
        <tf-tab id="info" icon="info">${escapeHtml(I18n.t('users.tab_info'))}</tf-tab>
        <tf-tab id="members" icon="users" count="${membersCount}">${escapeHtml(I18n.t('users.tab_members'))}</tf-tab>
        <tf-tab id="perms" icon="shield">${escapeHtml(I18n.t('users.tab_perms'))}</tf-tab>
      </tf-tabs>
      <div id="gd-main">${renderGroupDetailPanel(g)}</div>
    </tf-screen>
  `;
  wireGroupDetail(root.querySelector('tf-screen'), g);
  lockForReaders(root.querySelector('#gd-main'));
}

function renderGroupDetailPanel(g) {
  if (detailTab === 'info' && isBuiltIn(g)) {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.tab_info'))}</h3>
        <p>${escapeHtml(groupSays(g))}</p>
        <p class="form-hint">${escapeHtml(I18n.t(isRoleGroup(g) ? 'ready_roles.role_group_note' : 'ready_roles.previous_access_note'))}</p>
      </div>
    `;
  }
  if (detailTab === 'info') {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.tab_info'))}</h3>
        <div class="users-form-row full">
          <div class="field"><tf-input id="g-name" label="${escapeAttr(I18n.t('users.field_group_name'))}" value="${escapeAttr(g.name || '')}"></tf-input></div>
        </div>
        <div class="users-form-row full">
          <div class="field"><tf-input id="g-descr" label="${escapeAttr(I18n.t('users.field_group_desc'))}" value="${escapeAttr(g.description || '')}"></tf-input></div>
        </div>
        <div class="section-footer">
          <tf-button variant="ghost" data-action="back">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
          <tf-button data-write variant="primary" data-action="save-info">${escapeHtml(I18n.t('users.save_changes'))}</tf-button>
        </div>
        <div class="form-error" hidden></div>
      </div>
    `;
  }
  if (detailTab === 'members') {
    return `
      <div class="tf-section-card">
        <h3>${escapeHtml(I18n.t('users.tab_members'))}</h3>
        <div id="gd-members-list"><div class="mesh-loading">${escapeHtml(I18n.t('common.loading'))}</div></div>
      </div>
    `;
  }
  return `
    <div class="tf-section-card">
      <h3>${escapeHtml(I18n.t('users.tab_perms'))}</h3>
      <div id="gd-perms-body"><div class="mesh-loading">${escapeHtml(I18n.t('common.loading'))}</div></div>
    </div>
  `;
}

function wireGroupDetail(host, g) {
  const tabsEl = host.querySelector('#gd-tabs');
  const mount = async () => {
    const main = host.querySelector('#gd-main');
    if (!main) return;
    main.innerHTML = renderGroupDetailPanel(g);
    if (detailTab === 'members') {
      await loadGroupMembers(g.id, main.querySelector('#gd-members-list'));
    } else if (detailTab === 'perms') {
      await loadSubjectPermissions('group', g.id, main.querySelector('#gd-perms-body'));
    }
  };
  tabsEl?.addEventListener('change', async (e) => {
    detailTab = e.detail?.value || 'info';
    await mount();
  });

  host.addEventListener('click', async (e) => {
    const btn = e.target.closest('[data-action]');
    if (!btn) return;
    const action = btn.dataset.action;
    if (action === 'back') return backToList();
    if (action === 'delete-group') {
      if (!confirm(I18n.t('users.confirm_delete_group', { name: groupName(g) }))) return;
      try {
        await ApiBinary.action('iamDeleteGroupRequest', { groupId: g.id });
        toast(I18n.t('users.group_deleted'), 'success');
        await loadData();
        backToList();
      } catch (err) { toast(err.message, 'error'); }
      return;
    }
    if (action === 'save-info') {
      try {
        await ApiBinary.action('iamUpdateGroupRequest', {
          groupId: g.id,
          name: host.querySelector('#g-name').value.trim(),
          description: host.querySelector('#g-descr').value.trim(),
        });
        toast(I18n.t('users.group_saved'), 'success');
        await loadData();
        renderActive();
      } catch (err) {
        const fe = host.querySelector('.form-error');
        if (fe) { fe.hidden = false; fe.textContent = err.message; }
      }
    }
  });

  // Pre-fetch jesli wchodzimy od razu na taby members/perms.
  if (detailTab === 'members' || detailTab === 'perms') mount();
}

// ---- Modals (create user / create group) ----

function openCreateUserModal() {
  const win = document.createElement('tf-window');
  win.setAttribute('title', I18n.t('users.modal_create_user'));
  win.setAttribute('buttons', 'close');
  win.setAttribute('width', '540');
  win.setAttribute('initial-x', 'center');
  win.setAttribute('initial-y', 'center');
  const body = document.createElement('div');
  body.slot = 'body';
  const selectedGroupIds = new Set();
  body.innerHTML = `
    <div class="users-form-row">
      <div class="field"><tf-input id="u-username" label="${escapeAttr(I18n.t('users.field_username'))}" placeholder="adam.kowalski" required></tf-input></div>
      <div class="field"><tf-input id="u-display" label="${escapeAttr(I18n.t('users.field_display'))}" placeholder="Adam Kowalski"></tf-input></div>
    </div>
    <div class="users-form-row full">
      <div class="field"><tf-input id="u-email" type="email" label="${escapeAttr(I18n.t('users.field_email'))}" placeholder="adam@firma.com"></tf-input></div>
    </div>
    <div class="users-form-row">
      <div class="field"><tf-input id="u-password" type="password" label="${escapeAttr(I18n.t('users.field_password_initial'))}" required></tf-input></div>
      <div class="field">${roleSelect('', I18n.t('ready_roles.choose'))}</div>
    </div>
    <div class="users-form-row full">
      <div class="field">
        <label class="field-label">${escapeHtml(I18n.t('users.field_groups'))}</label>
        <div id="u-groups-picker">${renderGroupPicker(selectedGroupIds)}</div>
      </div>
    </div>
    <div class="form-hint">${escapeHtml(I18n.t('users.create_hint'))}</div>
    <div class="form-error" hidden></div>
  `;
  win.appendChild(body);
  const foot = document.createElement('div');
  foot.slot = 'footer';
  foot.innerHTML = `<tf-button variant="ghost" data-action="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button><tf-button variant="primary" data-action="save">${escapeHtml(I18n.t('common.create'))}</tf-button>`;
  win.appendChild(foot);
  const backdrop = document.createElement('div');
  backdrop.className = 'tf-window-backdrop';
  document.body.append(backdrop, win);
  const cleanup = () => { win.remove(); backdrop.remove(); };
  // Escape takes the window away without an `action`.
  win.addEventListener('closed', cleanup);
  wireGroupPicker(body.querySelector('#u-groups-picker'), selectedGroupIds);
  const roleField = body.querySelector('#u-role');
  roleField.setAttribute('hint', I18n.t('ready_roles.choose_hint'));
  roleField.addEventListener('change', (e) => {
    const value = e.detail?.value;
    roleField.setAttribute('hint', value ? roleSays(value) : I18n.t('ready_roles.choose_hint'));
  });
  win.addEventListener('action', async (e) => {
    const a = e.detail?.action;
    if (a === 'cancel') return cleanup();
    if (a === 'save') {
      e.preventDefault();
      const payload = {
        username: body.querySelector('#u-username').value.trim(),
        displayName: body.querySelector('#u-display').value.trim(),
        email: body.querySelector('#u-email').value.trim(),
        password: body.querySelector('#u-password').value,
        role: roleField.value || '',
        groupIds: Array.from(selectedGroupIds),
      };
      const missing = !payload.username || !payload.password ? 'users.err_required'
        : !payload.role ? 'ready_roles.required' : null;
      if (missing) {
        body.querySelector('.form-error').hidden = false;
        body.querySelector('.form-error').textContent = I18n.t(missing);
        return;
      }
      try {
        await ApiBinary.action('iamCreateUserRequest', payload);
        toast(I18n.t('users.created'), 'success');
        cleanup();
        await loadData(); renderActive();
      } catch (err) {
        body.querySelector('.form-error').hidden = false;
        body.querySelector('.form-error').textContent = err.message || I18n.t('users.save_failed');
      }
    }
  });
}

function openCreateGroupModal() {
  const win = document.createElement('tf-window');
  win.setAttribute('title', I18n.t('users.modal_create_group'));
  win.setAttribute('buttons', 'close');
  win.setAttribute('width', '440');
  win.setAttribute('initial-x', 'center');
  win.setAttribute('initial-y', 'center');
  const body = document.createElement('div');
  body.slot = 'body';
  body.innerHTML = `
    <div class="users-form-row full"><div class="field"><tf-input id="g-name" label="${escapeAttr(I18n.t('users.field_group_name'))}" required></tf-input></div></div>
    <div class="users-form-row full"><div class="field"><tf-input id="g-descr" label="${escapeAttr(I18n.t('users.field_group_desc'))}"></tf-input></div></div>
    <div class="form-error" hidden></div>
  `;
  win.appendChild(body);
  const foot = document.createElement('div');
  foot.slot = 'footer';
  foot.innerHTML = `<tf-button variant="ghost" data-action="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button><tf-button variant="primary" data-action="save">${escapeHtml(I18n.t('common.create'))}</tf-button>`;
  win.appendChild(foot);
  const backdrop = document.createElement('div');
  backdrop.className = 'tf-window-backdrop';
  document.body.append(backdrop, win);
  const cleanup = () => { win.remove(); backdrop.remove(); };
  // Escape takes the window away without an `action`.
  win.addEventListener('closed', cleanup);
  win.addEventListener('action', async (e) => {
    const a = e.detail?.action;
    if (a === 'cancel') return cleanup();
    if (a === 'save') {
      e.preventDefault();
      try {
        await ApiBinary.action('iamCreateGroupRequest', {
          name: body.querySelector('#g-name').value.trim(),
          description: body.querySelector('#g-descr').value.trim(),
        });
        toast(I18n.t('users.group_created'), 'success');
        cleanup();
        await loadData(); renderActive();
      } catch (err) {
        body.querySelector('.form-error').hidden = false;
        body.querySelector('.form-error').textContent = err.message;
      }
    }
  });
}

// ---- Group picker (reusable w create modal + detail tab) ----
//
// The group of a ready role is not in it: it stays in `selected` as it was and
// changes with the role.

function renderGroupPicker(selected) {
  const tags = Array.from(selected)
    .map((gid) => groups.find((g) => g.id === gid))
    .filter((g) => g && !isRoleGroup(g))
    .map((g) => `<span class="group-tag removable" data-group-id="${escapeAttr(g.id)}">${escapeHtml(groupName(g))} <button type="button" class="remove-x" data-remove="${escapeAttr(g.id)}">×</button></span>`)
    .join('');
  return `
    <div class="group-picker" data-picker>
      ${tags}
      <input class="group-picker-add" type="text" placeholder="${escapeAttr(I18n.t('users.add_group_ph'))}" autocomplete="off">
    </div>
    <div class="group-picker-menu" hidden data-menu></div>
  `;
}

function wireGroupPicker(host, selectedSet) {
  if (!host) return;
  const picker = host.querySelector('[data-picker]');
  const menu = host.querySelector('[data-menu]');
  const input = host.querySelector('.group-picker-add');

  const refresh = () => {
    host.innerHTML = renderGroupPicker(selectedSet);
    wireGroupPicker(host, selectedSet);
  };

  const showMenu = () => {
    const q = (input.value || '').trim().toLowerCase();
    const avail = groups.filter((g) => !isRoleGroup(g) && !selectedSet.has(g.id) && (!q || groupName(g).toLowerCase().includes(q)));
    if (avail.length === 0) { menu.hidden = true; return; }
    menu.innerHTML = avail.map((g) => `
      <div class="group-option" data-add="${escapeAttr(g.id)}">
        <div>${escapeHtml(groupName(g))}</div>
        ${groupSays(g) ? `<div class="descr">${escapeHtml(groupSays(g))}</div>` : ''}
      </div>
    `).join('');
    menu.hidden = false;
  };

  input?.addEventListener('focus', showMenu);
  input?.addEventListener('input', showMenu);
  input?.addEventListener('blur', () => { setTimeout(() => { menu.hidden = true; }, 120); });

  picker?.addEventListener('click', (e) => {
    const rm = e.target.closest('[data-remove]');
    if (rm) {
      e.preventDefault();
      selectedSet.delete(rm.dataset.remove);
      refresh();
    }
  });

  menu?.addEventListener('mousedown', (e) => {
    const opt = e.target.closest('[data-add]');
    if (!opt) return;
    e.preventDefault();
    selectedSet.add(opt.dataset.add);
    refresh();
  });
}

// ---- Delete helpers ----

function confirmDeleteUser(u) {
  if (!confirm(I18n.t('users.confirm_delete_user', { name: u.username }))) return;
  ApiBinary.action('iamDeleteUserRequest', { userId: u.id })
    .then(() => { toast(I18n.t('users.deleted'), 'success'); return loadData().then(renderActive); })
    .catch((err) => toast(err.message, 'error'));
}

function confirmDeleteGroup(g) {
  if (!confirm(I18n.t('users.confirm_delete_group', { name: groupName(g) }))) return;
  ApiBinary.action('iamDeleteGroupRequest', { groupId: g.id })
    .then(() => { toast(I18n.t('users.group_deleted'), 'success'); return loadData().then(renderActive); })
    .catch((err) => toast(err.message, 'error'));
}

// ---- Group members + permissions matrix (tab content) ----

async function loadGroupMembers(groupId, host) {
  try {
    const resp = await ApiBinary.action('iamGroupMembersRequest', { groupId });
    const members = resp?.members || [];
    if (members.length === 0) {
      host.innerHTML = `<div class="users-empty">${escapeHtml(I18n.t('users.no_members'))}</div>`;
      return;
    }
    const rows = members.map(renderMemberRow).join('');
    host.innerHTML = `
      <table class="tf-accounts-table">
        <thead>
          <tr>
            <th>${escapeHtml(I18n.t('users.col_user'))}</th>
            <th>${escapeHtml(I18n.t('users.col_role'))}</th>
            <th>${escapeHtml(I18n.t('users.col_source'))}</th>
          </tr>
        </thead>
        <tbody>${rows}</tbody>
      </table>
    `;
  } catch (err) {
    host.innerHTML = `<div style="color:var(--danger); padding:20px;">${escapeHtml(err.message)}</div>`;
  }
}

function renderMemberRow(u) {
  return `
    <tr>
      <td>
        <div class="tf-account-cell">
          <div class="tf-account-avatar">${escapeHtml(initials(u))}</div>
          <div>
            <div class="tf-account-name">${escapeHtml(u.displayName || u.username)}</div>
            <div class="tf-account-sub">${escapeHtml(u.email || u.username)}</div>
          </div>
        </div>
      </td>
      <td>${rolePill(u)}</td>
      <td>${sourcePill(u)}</td>
    </tr>
  `;
}

// Per-subject resource permissions (model / flow / alias / addon). Shared by
// the group detail and the user detail "Uprawnienia" tab - `subjectType` is
// 'group' or 'user'; the effective ACL resolution (admin > user > group >
// default) lives server-side. Adding/removing rows here writes
// `resource_permissions` and is what the user/group-bound API keys inherit.
async function loadSubjectPermissions(subjectType, subjectId, host) {
  try {
    const [permsResp, modelsResp, flowsResp, aliasesResp, addonsResp] = await Promise.all([
      ApiBinary.action('iamListPermsForSubjectRequest', { subjectType, subjectId }),
      ApiBinary.list('modelListRequest', { arrayKey: 'models' }).catch(() => []),
      ApiBinary.list('flowListRequest', { arrayKey: 'flows' }).catch(() => []),
      ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' }).catch(() => []),
      ApiBinary.list('addonsListRequest', { arrayKey: 'addons' }).catch(() => []),
    ]);
    const entries = permsResp?.entries || [];
    const byResource = {};
    for (const e of entries) {
      byResource[e.resourceType] = byResource[e.resourceType] || {};
      byResource[e.resourceType][e.resourceId] = e.accessLevel;
    }

    const modelItems = (modelsResp || []).map((m) => ({
      id: String(m.id || ''),
      name: String(m.id || ''),
      descr: '',
    }));
    const flowItems = (flowsResp || []).map((f) => ({
      id: String(f.id || f.name || ''),
      name: String(f.name || f.id || ''),
      descr: String(f.description || ''),
    }));
    const aliasItems = (aliasesResp || []).map((a) => ({
      id: String(a.alias || a.id || ''),
      name: String(a.alias || a.id || ''),
      descr: String(a.targetModel || ''),
    }));
    const addonItems = (addonsResp || []).map((a) => ({
      id: String(a.addonId || ''),
      name: String(a.name || a.displayName || a.addonId || ''),
      descr: String(a.description || ''),
    }));

    const renderSection = (label, type, items) => {
      if (items.length === 0) return '';
      const rows = items.map((item) => {
        const current = byResource[type]?.[item.id] || 'auto';
        return renderPermRow(type, item, current, subjectId);
      }).join('');
      return `
        <div class="perm-section">
          <div class="perm-section-head"><span>${escapeHtml(label)}</span><span class="counter">${items.length}</span></div>
          ${rows}
        </div>`;
    };

    host.innerHTML = `
      <div class="perm-header-hint">${escapeHtml(I18n.t('users.perm_hint'))}</div>
      ${renderSection(I18n.t('users.perm_models'), 'model', modelItems)}
      ${renderSection(I18n.t('users.perm_flows'), 'flow', flowItems)}
      ${renderSection(I18n.t('users.perm_aliases'), 'alias', aliasItems)}
      ${renderSection(I18n.t('users.perm_addons'), 'addon', addonItems)}
    `;

    host.addEventListener('change', async (e) => {
      const seg = e.target.closest('tf-segmented[data-resource-type]');
      if (!seg) return;
      const resourceType = seg.dataset.resourceType;
      const resourceId = seg.dataset.resourceId;
      const level = e.detail?.value;
      const prev = seg.dataset.committed ?? 'auto';
      try {
        if (level === 'auto') {
          await ApiBinary.action('iamClearPermissionRequest', {
            resourceType, resourceId, subjectType, subjectId,
          });
        } else {
          await ApiBinary.action('iamSetPermissionRequest', {
            resourceType, resourceId, subjectType, subjectId,
            accessLevel: level,
          });
        }
        seg.dataset.committed = level;
        const row = seg.closest('.perm-row');
        if (row) row.classList.toggle('denied', level === 'deny');
        toast(I18n.t('users.perm_saved'), 'success');
      } catch (err) {
        // Roll the control back to the last committed value so the UI never
        // shows an unsaved permission as if it persisted.
        seg.value = prev;
        seg.setAttribute('value', prev);
        const row = seg.closest('.perm-row');
        if (row) row.classList.toggle('denied', prev === 'deny');
        toast(err.message || I18n.t('users.perm_save_failed'), 'error');
      }
    });
  } catch (err) {
    host.innerHTML = `<div style="color:var(--tf-danger); padding:20px;">${escapeHtml(err.message)}</div>`;
  }
}

function renderPermRow(resourceType, item, current, _groupId) {
  const isDeny = current === 'deny';
  return `
    <div class="perm-row${isDeny ? ' denied' : ''}">
      <div class="meta">
        <div class="name">${escapeHtml(item.name)}</div>
        ${item.descr ? `<div class="descr">${escapeHtml(item.descr)}</div>` : ''}
      </div>
      <tf-segmented size="sm" value="${escapeAttr(current)}" data-committed="${escapeAttr(current)}" data-resource-type="${escapeAttr(resourceType)}" data-resource-id="${escapeAttr(item.id)}">
        <option value="auto" variant="neutral">${escapeHtml(I18n.t('users.perm_auto'))}</option>
        <option value="allow" variant="ok">${escapeHtml(I18n.t('users.perm_allow'))}</option>
        <option value="deny" variant="err">${escapeHtml(I18n.t('users.perm_deny'))}</option>
      </tf-segmented>
    </div>
  `;
}

export default UsersScreen;
