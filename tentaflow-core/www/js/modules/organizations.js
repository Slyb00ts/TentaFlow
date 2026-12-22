// =============================================================================
// File: modules/organizations.js
// Description: "Organizacje" in "Zarządzanie", for the administrator of the
//   platform: the list, adding one, its members and their roles, and deleting
//   one with its data on every server. The progress of a deletion is a view of its own
//   (`#/organizations?org=<id>`), so it can be left and opened again.
//   The wording is in `organizations-model.js`.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { downloadText } from '/js/lib/download.js';
import { createRefresher } from '/js/lib/refresh.js';
import { openRetypeDialog } from '/js/lib/retype-dialog.js';
import { T, fmtCount, fmtBytes } from '/js/modules/tentabus/format.js';
import { openChangeWindow, windowEl } from '/js/modules/tentabus/windows.js';
import {
  O, blockerText, errorText, memberName, nameOf, namesText, overallNotice, previewRows, progressRows, requestedText, roleText,
  splitOrganizations, stateOf, sublineOf, unansweredText,
} from '/js/modules/organizations-model.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';

const ROUTE = 'organizations';
const LIST_REFRESH_MS = 30_000;
const PROGRESS_REFRESH_MS = 5_000;

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const chip = ({ tone, label }) => `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(label)}</span>`;
const loadingHtml = (text) => `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(text)}</div>`;
const title = (text) => `<span class="tf-table__cell-title">${escapeHtml(text)}</span>`;
const sub = (text) => (text ? `<div class="tf-table__cell-sub">${escapeHtml(text)}</div>` : '');
const openList = () => Router.navigate(ROUTE);
/** The server refused the caller: only the administrator of the platform may see this page. */
const isDenied = (err) => err?.code === 'PolicyDenied' || /^protocol error PolicyDenied:/.test(String(err?.message || ''));
const openProgress = (orgId) => Router.navigate(ROUTE, { org: orgId });

let refresher = null;

const OrganizationsScreen = {
  render(params) {
    return params.org ? progressShellHtml() : listShellHtml();
  },
  mount(params) {
    const root = document.querySelector('#main [data-role="orgs"]');
    if (params.org) mountProgress(root, params.org);
    else mountList(root);
  },
  unmount() {
    refresher?.dispose();
    refresher = null;
  },
};
export default OrganizationsScreen;

/**
 * Loads a view and keeps it fresh. `load()` answers the data and `draw(data)`
 * paints it; `draw` returns false once there is nothing left to wait for. A
 * failed refresh keeps what is on the screen and says so.
 */
function keepFresh(root, { load, draw, intervalMs }) {
  let drawn = false;
  const run = async () => {
    const notice = root.querySelector('[data-role="notice"]');
    try {
      const data = await load();
      if (!root.isConnected) return;
      notice.innerHTML = '';
      root.querySelector('[data-role="actions"]')?.removeAttribute('hidden');
      const body = root.querySelector('[data-role="body"]');
      if (!drawn) body.innerHTML = '';
      drawn = true;
      if (draw(body, data) === false) refresher?.stop();
    } catch (err) {
      if (!root.isConnected) return;
      if (isDenied(err)) {
        refresher?.stop();
        root.innerHTML = deniedHtml();
        return;
      }
      if (drawn) {
        patchHtml(notice, `<tf-alert tone="warning" message="${escapeAttr(O('refresh_error'))}"></tf-alert>`);
        return;
      }
      root.querySelector('[data-role="body"]').innerHTML = `
        <div class="section-card">
          <tf-empty-state badge icon="alert" title="${escapeAttr(O('load_error'))}" message="${escapeAttr(errorText(err))}">
            <tf-button variant="primary" icon="refresh" data-act="retry">${escapeHtml(T('shell.retry'))}</tf-button>
          </tf-empty-state>
        </div>`;
    }
  };
  root.addEventListener('click', (e) => { if (e.target.closest('[data-act="retry"]')) run(); });
  refresher = createRefresher({ run, intervalMs, immediate: true });
  refresher.start();
  return run;
}

/** What a user who is not the administrator of the platform sees, also when the address was typed. */
function deniedHtml() {
  return `
    <div class="page-header">
      <div><h1><svg class="icon icon-lg" aria-hidden="true"><use href="#i-globe"/></svg>${escapeHtml(O('title'))}</h1></div>
    </div>
    <div class="section-card" data-role="denied">
      <tf-empty-state badge icon="lock" message="${escapeAttr(O('denied'))}"></tf-empty-state>
    </div>`;
}

// -----------------------------------------------------------------------------
// The list
// -----------------------------------------------------------------------------

function listShellHtml() {
  return `
    <div class="tb-root" data-role="orgs">
      <div class="page-header">
        <div>
          <h1><svg class="icon icon-lg" aria-hidden="true"><use href="#i-globe"/></svg>${escapeHtml(O('title'))}</h1>
          <div class="sub">${escapeHtml(O('subtitle'))}</div>
        </div>
        <div class="actions" data-role="actions" hidden><tf-button variant="primary" icon="plus" data-act="add">${escapeHtml(O('add.button'))}</tf-button></div>
      </div>
      <div data-role="notice"></div>
      <div class="stack" data-role="body">${loadingHtml(T('shell.loading'))}</div>
    </div>`;
}

function listRow(org) {
  return {
    name: `${title(nameOf(org))}${sub(sublineOf(org))}`,
    members: Number(org.members),
    topics: fmtCount(Number(org.topics)),
    bytes: fmtBytes(Number(org.bytes)),
    nodes: escapeHtml(org.nodes.join(', ') || '-'),
    state: chip(stateOf(org.deletion)),
    _org: org,
  };
}

function rowButton({ act, icon, label, name, disabled = false, onClick }) {
  const button = document.createElement('tf-button');
  button.setAttribute('variant', 'ghost');
  button.setAttribute('size', 'sm');
  button.setAttribute('icon', icon);
  button.setAttribute('aria-label', `${label}: ${name}`);
  button.title = label;
  button.dataset.act = act;
  button.toggleAttribute('disabled', disabled);
  button.addEventListener('click', (e) => {
    e.stopPropagation();
    onClick();
  });
  return button;
}

/** The buttons of a row: the members and deleting what is in use, the progress of what is being deleted. */
function listActions({ onDelete, onMembers }) {
  return (row, _idx, currentRow) => {
    const org = () => (currentRow?.() ?? row)._org;
    const { deletion, isDefault } = row._org;
    const name = nameOf(row._org);
    const wrap = document.createElement('div');
    wrap.className = 'tf-table__row-actions';
    if (deletion) {
      wrap.appendChild(rowButton({ act: 'progress', icon: 'chevron-right', label: O('action_progress'), name, onClick: () => openProgress(org().orgId) }));
      return wrap;
    }
    wrap.appendChild(rowButton({ act: 'members', icon: 'users', label: O('action_members'), name, onClick: () => onMembers(org()) }));
    wrap.appendChild(rowButton({
      act: 'delete',
      icon: isDefault ? 'lock' : 'trash',
      label: O(isDefault ? 'default_locked' : 'action_delete'),
      name,
      disabled: isDefault,
      onClick: () => { if (!org().isDefault) onDelete(org()); },
    }));
    return wrap;
  };
}

function listHtml() {
  return `
    <div data-role="unanswered" hidden></div>
    <div class="section-card">
      <tf-table data-role="current">
        <tf-column key="name" label="${escapeAttr(O('col_org'))}" renderer="html" fill></tf-column>
        <tf-column key="members" label="${escapeAttr(O('col_users'))}" renderer="num" hide-below="900"></tf-column>
        <tf-column key="topics" label="${escapeAttr(O('col_topics'))}" renderer="num"></tf-column>
        <tf-column key="bytes" label="${escapeAttr(O('col_data'))}" align="num"></tf-column>
        <tf-column key="nodes" label="${escapeAttr(O('col_nodes'))}" renderer="html" hide-below="900"></tf-column>
        <tf-column key="state" label="${escapeAttr(O('col_state'))}" renderer="html"></tf-column>
      </tf-table>
    </div>
    <div class="section-card" data-role="deleted-card">
      <div class="section-card-head"><div class="title">${sprite('trash')} ${escapeHtml(O('deleted_title'))}</div></div>
      <tf-table data-role="deleted">
        <tf-column key="name" label="${escapeAttr(O('col_org'))}" renderer="html" fill></tf-column>
        <tf-column key="state" label="${escapeAttr(O('col_state'))}" renderer="html"></tf-column>
      </tf-table>
    </div>`;
}

function mountList(root) {
  const reload = keepFresh(root, {
    intervalMs: LIST_REFRESH_MS,
    load: () => ApiBinary.action('iamOrganizationsOverviewRequest'),
    draw(body, { orgs }) {
      if (!body.querySelector('[data-role="current"]')) {
        body.innerHTML = listHtml();
        for (const table of body.querySelectorAll('tf-table')) {
          table.rowActions = listActions({ onDelete: (org) => openDelete(org, reload), onMembers: (org) => openMembers(org, reload) });
          table.rowActionsKey = (row) => `${row._org.orgId}|${nameOf(row._org)}|${row._org.deletion ? 'deletion' : ''}`;
        }
      }
      const { current, deleted } = splitOrganizations(orgs);
      const unanswered = unansweredText(orgs);
      const note = body.querySelector('[data-role="unanswered"]');
      note.hidden = !unanswered;
      patchHtml(note, unanswered ? `<tf-alert tone="warning" message="${escapeAttr(unanswered)}"></tf-alert>` : '');
      setRowsIfChanged(body.querySelector('[data-role="current"]'), current.map(listRow));
      setRowsIfChanged(body.querySelector('[data-role="deleted"]'), deleted.map(listRow));
      body.querySelector('[data-role="deleted-card"]').hidden = deleted.length === 0;
    },
  });
  root.querySelector('[data-act="add"]').addEventListener('click', () => openAdd(reload));
}

function openAdd(onAdded) {
  openChangeWindow({
    title: O('add.button'),
    icon: 'plus',
    width: 520,
    current: { name: '' },
    fields: () => `<tf-input data-role="name" label="${escapeAttr(O('add.name'))}" hint="${escapeAttr(O('add.hint'))}" maxlength="100" autocomplete="off" required></tf-input>`,
    wire(win, sync) {
      const input = win.querySelector('[data-role="name"]');
      input.addEventListener('input', sync);
      input.addEventListener('change', sync);
    },
    draft: (win) => ({ name: win.querySelector('[data-role="name"]').value.trim() }),
    impact: ({ name }) => [O('add.effect', { name })],
    save: ({ name }) => ApiBinary.action('iamCreateOrganizationRequest', { name }),
    describeError: errorText,
    saveLabel: O('add.save'),
    saveIcon: 'plus',
    onSaved({ name }) {
      toast(O('add.done', { name }), 'success');
      onAdded();
    },
  });
}

// -----------------------------------------------------------------------------
// Members: who works in the organization and with which role, as
// `tentaflow-cli org invite|remove` sets it
// -----------------------------------------------------------------------------

function memberRowHtml(member, roles) {
  const known = roles.includes(member.role) ? roles : [member.role, ...roles];
  const options = known.map((role) => `<option value="${escapeAttr(role)}"${role === member.role ? ' selected' : ''}>${escapeHtml(roleText(role))}</option>`).join('');
  const login = member.username && member.username !== memberName(member) ? member.username : '';
  return `
    <div class="tb-member-row" data-user="${escapeAttr(member.userId)}">
      <div class="tb-member-name">${title(memberName(member))}${sub(login)}</div>
      <tf-select data-role="member-role" value="${escapeAttr(member.role)}" aria-label="${escapeAttr(O('members.role_of', { name: memberName(member) }))}">${options}</tf-select>
      <tf-button variant="ghost" size="sm" icon="trash" data-act="remove" title="${escapeAttr(O('members.remove'))}" aria-label="${escapeAttr(`${O('members.remove')}: ${memberName(member)}`)}"></tf-button>
    </div>`;
}

/**
 * The members of one organization: each with a role that changes as soon as
 * another is picked, and a button that takes them out; below, a person who is
 * not a member yet with the role they get. Every change goes to the server at
 * once and the list is read again; a refusal is said in the window.
 */
function openMembers(org, onChanged) {
  const name = nameOf(org);
  const win = windowEl({ title: O('members.title', { name }), icon: 'users', width: 680, cls: 'tb-change-window tb-members-window' });
  win.innerHTML = `
    <div slot="body" class="stack">
      <div class="muted">${escapeHtml(O('members.lead', { name }))}</div>
      <div data-role="members">${loadingHtml(T('shell.loading'))}</div>
      <div class="tb-member-add" data-role="add" hidden>
        <tf-select data-role="user" label="${escapeAttr(O('members.add_user'))}"></tf-select>
        <tf-select data-role="role" label="${escapeAttr(O('members.add_role'))}"></tf-select>
        <tf-button variant="primary" icon="plus" data-act="add">${escapeHtml(O('members.add'))}</tf-button>
      </div>
      <div class="tb-window-error" role="alert" data-role="error" hidden>${sprite('alert')}<span></span></div>
    </div>
    <div slot="footer"><tf-button variant="ghost" data-act="close">${escapeHtml(I18n.t('common.close'))}</tf-button></div>`;
  document.body.appendChild(win);
  const list = win.querySelector('[data-role="members"]');
  const errorLine = win.querySelector('[data-role="error"]');
  const say = (err) => {
    errorLine.querySelector('span').textContent = err ? errorText(err) : '';
    errorLine.hidden = !err;
  };
  let changed = false;
  let users = [];
  let roles = [];

  const draw = (members) => {
    list.innerHTML = members.length
      ? members.map((member) => memberRowHtml(member, roles)).join('')
      : `<div class="muted">${escapeHtml(O('members.none'))}</div>`;
    const inside = new Set(members.map((member) => member.userId));
    const outside = users.filter((user) => !inside.has(user.id));
    const add = win.querySelector('[data-role="add"]');
    add.hidden = false;
    add.querySelector('[data-role="user"]').setOptions(outside.length
      ? outside.map((user) => ({ value: user.id, label: user.displayName ? `${user.displayName} (${user.username})` : user.username }))
      : [{ value: '', label: O('members.add_nobody') }], outside[0]?.id ?? '');
    add.querySelector('[data-role="role"]').setOptions(
      roles.map((role) => ({ value: role, label: roleText(role) })),
      roles.includes('org_viewer') ? 'org_viewer' : roles[0] ?? '',
    );
    add.querySelector('[data-act="add"]').toggleAttribute('disabled', outside.length === 0);
  };
  const load = async () => {
    const [answer, all] = await Promise.all([
      ApiBinary.action('iamOrganizationMembersRequest', { orgId: org.orgId }),
      ApiBinary.action('iamListUsersRequest'),
    ]);
    roles = answer.roles || [];
    users = (all?.users || []).filter((user) => user.isActive !== false);
    draw(answer.members || []);
  };
  const run = async (button, work, done) => {
    button?.setAttribute('disabled', '');
    say(null);
    try {
      await work();
      changed = true;
      toast(done, 'success');
      await load();
    } catch (err) {
      say(err);
      button?.removeAttribute('disabled');
    }
  };
  load().catch((err) => {
    list.innerHTML = '';
    say(err);
  });

  win.addEventListener('change', (e) => {
    const select = e.target.closest('[data-role="member-role"]');
    if (!select) return;
    const row = select.closest('[data-user]');
    const role = e.detail?.value ?? select.value;
    const who = row.querySelector('.tf-table__cell-title').textContent;
    run(null, () => ApiBinary.action('iamSetOrganizationMemberRequest', { orgId: org.orgId, userId: row.dataset.user, role }), O('members.role_changed', { name: who, role: roleText(role) }));
  });
  win.addEventListener('click', (e) => {
    const button = e.target.closest('[data-act]');
    if (!button || button.hasAttribute('disabled')) return;
    if (button.dataset.act === 'close') win.close(true);
    else if (button.dataset.act === 'remove') {
      const row = button.closest('[data-user]');
      const who = row.querySelector('.tf-table__cell-title').textContent;
      run(button, () => ApiBinary.action('iamRemoveOrganizationMemberRequest', { orgId: org.orgId, userId: row.dataset.user }), O('members.removed', { name: who }));
    } else if (button.dataset.act === 'add') {
      const userId = win.querySelector('[data-role="user"]').value;
      const role = win.querySelector('[data-role="role"]').value;
      const user = users.find((u) => u.id === userId);
      if (!user) return;
      run(button, () => ApiBinary.action('iamSetOrganizationMemberRequest', { orgId: org.orgId, userId, role }), O('members.added', { name: user.displayName || user.username, role: roleText(role) }));
    }
  });
  win.addEventListener('closed', () => { if (changed) onChanged(); });
}

// -----------------------------------------------------------------------------
// Deleting
// -----------------------------------------------------------------------------

function previewHtml(preview) {
  if (preview.blockers.length) {
    return `
      <tf-alert tone="warning" title="${escapeAttr(O('delete.blocked_title'))}"></tf-alert>
      <ul class="tb-impact-list" data-role="blockers">${preview.blockers.map((b) => `<li>${sprite('alert')}<span>${escapeHtml(blockerText(b))}</span></li>`).join('')}</ul>`;
  }
  const lost = [
    preview.topics.length ? O('delete.topics', { names: namesText(preview.topics) }) : '',
    preview.bridges.length ? O('delete.bridges', { names: namesText(preview.bridges) }) : '',
  ].filter(Boolean);
  return `
    <div class="tb-danger-box">${sprite('alert')}<div><b>${escapeHtml(O('delete.irreversible'))}</b> ${escapeHtml(O('delete.everything', { name: preview.name }))}</div></div>
    <tf-table data-role="places">
      <tf-column key="where" label="${escapeAttr(O('place.col_where'))}" renderer="html"></tf-column>
      <tf-column key="what" label="${escapeAttr(O('delete.what'))}" renderer="html" fill></tf-column>
    </tf-table>
    ${lost.length ? `<ul class="tb-impact-list">${lost.map((line) => `<li>${sprite('trash')}<span>${escapeHtml(line)}</span></li>`).join('')}</ul>` : ''}
    <div class="tb-kept-box">${escapeHtml(O('delete.members_kept', { count: fmtCount(Number(preview.members)) }))} ${escapeHtml(O('delete.copies_kept'))}</div>`;
}

const placeRow = (row) => ({
  where: `${title(row.where)}${sub(row.place)}${row.state ? `<div>${chip({ tone: row.tone, label: [row.state, row.since].filter(Boolean).join(' ') })}</div>` : ''}`,
  what: escapeHtml(row.what),
});

/**
 * The delete window: what every server holds, read when the window opens, and
 * the name to retype. The button stays locked until that answer is there and
 * nothing stands in the way.
 */
function openDelete(org, onRefused) {
  const name = org.name.trim();
  let allowed = false;
  openRetypeDialog({
    title: O('delete.title', { name }),
    icon: 'alert',
    name,
    modal: true,
    className: 'tb-window tb-delete-window',
    width: 720,
    bodyHtml: `<div class="stack" data-role="preview">${loadingHtml(O('delete.loading'))}</div>`,
    retypeLabel: `${escapeHtml(O('delete.retype'))} <code class="tb-retype-name">${escapeHtml(name)}</code>`,
    confirmLabel: O('delete.confirm'),
    describeError: errorText,
    alsoArmed: () => allowed,
    wire(win, syncButton) {
      const host = win.querySelector('[data-role="preview"]');
      const retype = win.querySelector('.confirm-type');
      retype.hidden = true;
      ApiBinary.action('iamOrganizationDeletionPreviewRequest', { orgId: org.orgId }).then(({ preview }) => {
        host.innerHTML = previewHtml(preview);
        const places = host.querySelector('[data-role="places"]');
        if (places) places.rows = previewRows(preview).map(placeRow);
        allowed = preview.blockers.length === 0;
        retype.hidden = !allowed;
        syncButton();
      }).catch((err) => {
        host.innerHTML = `<tf-alert tone="danger" title="${escapeAttr(O('load_error'))}" message="${escapeAttr(errorText(err))}"></tf-alert>`;
        onRefused();
      });
    },
    onConfirm: async () => {
      await ApiBinary.action('iamDeleteOrganizationRequest', { orgId: org.orgId, confirmName: name });
      queueMicrotask(() => openProgress(org.orgId));
      return true;
    },
  });
}

// -----------------------------------------------------------------------------
// The progress of one deletion
// -----------------------------------------------------------------------------

function progressShellHtml() {
  return `
    <div class="tb-root" data-role="orgs">
      <div class="page-header">
        <div>
          <h1><svg class="icon icon-lg" aria-hidden="true"><use href="#i-globe"/></svg><span data-role="title">${escapeHtml(O('title'))}</span></h1>
          <div class="sub" data-role="requested"></div>
        </div>
        <div class="actions"><tf-button variant="secondary" icon="arrow-left" data-act="back">${escapeHtml(O('title'))}</tf-button></div>
      </div>
      <div data-role="notice"></div>
      <div class="stack" data-role="body">${loadingHtml(T('shell.loading'))}</div>
    </div>`;
}

function progressHtml() {
  return `
    <div data-role="overall"></div>
    <div class="section-card">
      <div class="section-card-head"><div class="title">${sprite('host')} ${escapeHtml(O('progress.table_title'))}</div></div>
      <tf-table data-role="steps">
        <tf-column key="where" label="${escapeAttr(O('place.col_where'))}" renderer="html"></tf-column>
        <tf-column key="state" label="${escapeAttr(O('col_state'))}" renderer="html"></tf-column>
        <tf-column key="removed" label="${escapeAttr(O('progress.col_removed'))}" renderer="html"></tf-column>
        <tf-column key="note" label="${escapeAttr(O('progress.col_note'))}" renderer="html" fill></tf-column>
      </tf-table>
    </div>`;
}

const stepRow = (row) => ({
  where: `${title(row.where)}${sub(row.place)}`,
  state: chip({ tone: row.tone, label: row.state }),
  removed: escapeHtml(row.removed),
  note: `${escapeHtml(row.note)}${row.reason ? sub(O('step.reason', { reason: row.reason })) : ''}`,
  _script: row.script ? row.key : '',
});

function mountProgress(root, orgId) {
  let progress = null;
  const reload = keepFresh(root, {
    intervalMs: PROGRESS_REFRESH_MS,
    load: () => ApiBinary.action('iamOrganizationDeletionProgressRequest', { orgId }),
    draw(body, answer) {
      progress = answer.progress;
      if (!body.querySelector('[data-role="steps"]')) {
        body.innerHTML = progressHtml();
        const table = body.querySelector('[data-role="steps"]');
        table.rowActions = (row) => scriptButton(row._script, (targetId) => {
          const database = progress.databases.find((d) => d.targetId === targetId);
          if (database) openScript(progress, database, reload);
        });
        table.rowActionsKey = (row) => row._script;
      }
      root.querySelector('[data-role="title"]').textContent = O('progress.title', { name: progress.name });
      root.querySelector('[data-role="requested"]').textContent = requestedText(progress);
      const notice = overallNotice(progress.overall);
      patchHtml(body.querySelector('[data-role="overall"]'), `<tf-alert tone="${notice.tone}" title="${escapeAttr(notice.title)}" message="${escapeAttr(notice.text)}"></tf-alert>`);
      setRowsIfChanged(body.querySelector('[data-role="steps"]'), progressRows(progress).map(stepRow));
      return progress.overall.state !== 'done';
    },
  });
  root.querySelector('[data-act="back"]').addEventListener('click', openList);
}

function scriptButton(targetId, onOpen) {
  const wrap = document.createElement('div');
  wrap.className = 'tf-table__row-actions';
  if (!targetId) return wrap;
  const button = document.createElement('tf-button');
  button.setAttribute('variant', 'secondary');
  button.setAttribute('size', 'sm');
  button.setAttribute('icon', 'file-text');
  button.dataset.act = 'script';
  button.textContent = O('script.button');
  button.addEventListener('click', () => onOpen(targetId));
  wrap.appendChild(button);
  return wrap;
}

/** What the administrator of the database runs, and the word that it was run. */
function openScript(progress, database, onConfirmed) {
  const win = windowEl({ title: O('script.title', { name: database.label }), icon: 'database', width: 760, cls: 'tb-change-window' });
  win.innerHTML = `
    <div slot="body" class="stack">
      <div class="muted">${escapeHtml(O('script.lead'))} ${escapeHtml(O('script.where', { place: database.place }))}</div>
      <pre class="tb-stats-preview" data-role="script">${escapeHtml(database.script)}</pre>
      <div class="tb-will-happen">${sprite('info')}<div>${escapeHtml(O('script.note'))}</div></div>
      <div class="tb-window-error" role="alert" data-role="error" hidden>${sprite('alert')}<span></span></div>
    </div>
    <div slot="footer">
      <tf-button variant="secondary" icon="copy" data-act="copy">${escapeHtml(I18n.t('common.copy'))}</tf-button>
      <tf-button variant="secondary" icon="download" data-act="download">${escapeHtml(O('script.download'))}</tf-button>
      <tf-button variant="primary" icon="check" data-act="confirm">${escapeHtml(O('script.confirm'))}</tf-button>
    </div>`;
  document.body.appendChild(win);
  const confirm = win.querySelector('[data-act="confirm"]');
  const actions = {
    async copy() {
      try {
        await navigator.clipboard.writeText(database.script);
        toast(I18n.t('common.copied'), 'success');
      } catch { toast(I18n.t('tentabus_bridges.journal.script_copy_failed'), 'error'); }
    },
    download: () => downloadText(`tentaflow-${progress.orgId}.sql`, database.script, 'application/sql'),
    async confirm() {
      confirm.setAttribute('disabled', '');
      try {
        await ApiBinary.action('iamConfirmDatabaseClearedRequest', { orgId: progress.orgId, targetId: database.targetId });
      } catch (err) {
        confirm.removeAttribute('disabled');
        const line = win.querySelector('[data-role="error"]');
        line.querySelector('span').textContent = errorText(err);
        line.hidden = false;
        return;
      }
      win.close(true);
      toast(O('script.confirmed'), 'success');
      onConfirmed();
    },
  };
  win.addEventListener('click', (e) => {
    const button = e.target.closest('[data-act]');
    if (button && !button.hasAttribute('disabled')) actions[button.dataset.act]?.();
  });
}
