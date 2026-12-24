// ============ File: users-data-access.js - Let an organization administrator decide which registers one member may open. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ROLES as READY_ROLES, roleName as readyRoleName } from '/js/lib/ready-roles.js';

const t = (key, vars) => I18n.t(`member_access.${key}`, vars);

// Names of things stand apart from what the registers say about people.
const SECTIONS = [
  { id: 'names', areas: [
    { id: 'catalog', icon: 'database', operations: ['read', 'review'] },
    { id: 'links', icon: 'link', operations: ['read'] },
  ] },
  { id: 'records', sensitive: true, areas: [
    { id: 'activities', icon: 'list', operations: ['read', 'write', 'export'] },
    { id: 'breaches', icon: 'alert', operations: ['read', 'write', 'export'] },
    { id: 'jobs', icon: 'brain', operations: ['read', 'write', 'correct', 'export'] },
  ] },
];
const RIGHTS = SECTIONS.flatMap(({ areas }) => areas)
  .flatMap(({ id, operations }) => operations.map((operation) => `compliance.${id}.${operation}`));
const ROLES = ['org_admin', 'org_operator', 'org_viewer', 'dpo', 'supervisor'];

/** The rights an operation is refused without; Core checks the same. */
function needs(right) {
  const [area, operation] = [right.slice(0, right.lastIndexOf('.')), right.slice(right.lastIndexOf('.') + 1)];
  if (operation === 'read') return [];
  return operation === 'correct' ? [`${area}.read`, `${area}.write`] : [`${area}.read`];
}

const same = (a, b) => a.size === b.size && [...a].every((right) => b.has(right));

async function request(orgId, action, fields) {
  const answer = await ApiBinary.action('governanceRequest', { orgId, action, fields });
  const access = answer.result?.MemberAccess;
  if (answer.orgId !== orgId || access?.userId !== fields.userId) {
    throw Object.assign(new Error('answer for another member'), { code: 'PolicyDenied' });
  }
  return access;
}

function reason(error) {
  if (error.code === 'NotFound') return t('not_member');
  if (error.code === 'PolicyDenied') return t('denied');
  return t('unavailable');
}

function areaRow({ id, icon, operations }, chosen, usable) {
  const boxes = operations.map((operation) => {
    const right = `compliance.${id}.${operation}`;
    const label = t(`op_${operation}`);
    return `<tf-checkbox class="ma-${operation}" data-right="${right}" label="${escapeAttr(label)}"
      aria-label="${escapeAttr(`${label}, ${t(`${id}_name`)}`)}" ${chosen.has(right) ? 'checked' : ''} ${usable(right) ? '' : 'disabled'}></tf-checkbox>`;
  }).join('');
  return `
    <div class="ma-area" role="group" aria-labelledby="ma-${id}" aria-describedby="ma-${id}-hint">
      <span class="ma-icon" aria-hidden="true"><svg viewBox="0 0 24 24"><use href="#i-${icon}"/></svg></span>
      <div class="ma-text">
        <div class="ma-name" id="ma-${id}">${escapeHtml(t(`${id}_name`))}</div>
        <div class="ma-hint" id="ma-${id}-hint">${escapeHtml(t(`${id}_hint`))}</div>
      </div>
      <div class="ma-rights">${boxes}</div>
    </div>`;
}

/**
 * Shows the rights of `user` in `host` and saves what the administrator changes.
 * An answer that comes after the tab was left changes nothing on the screen.
 */
export async function showDataAccess(host, user, orgId, notice = '') {
  const userId = String(user.id);
  host.innerHTML = `<div class="users-empty">${escapeHtml(I18n.t('common.loading'))}</div>`;
  let access;
  try {
    access = await request(orgId, 'MemberAccess', { userId });
  } catch (error) {
    if (!host.isConnected) return;
    host.innerHTML = `
      <tf-alert live tone="${error.code === 'NotFound' ? 'info' : 'warning'}" message="${escapeAttr(reason(error))}"></tf-alert>
      <div class="section-footer"><tf-button variant="ghost" data-access="retry">${escapeHtml(t('retry'))}</tf-button></div>`;
    host.querySelector('[data-access="retry"]').addEventListener('click', () => showDataAccess(host, user, orgId));
    return;
  }
  if (host.isConnected) edit(host, user, orgId, access, notice);
}

function edit(host, user, orgId, access, notice) {
  const { own, role: roleName } = access.rights;
  const fromRole = new Set(access.rights.fromRole);
  const current = new Set(own ?? fromRole);
  const allowed = new Set([...current, ...access.grantable]);
  const chosen = new Set(current);
  // The member's own set may equal the role's, so only Core or the restore button
  // says that the rights follow the role, never the list of them.
  let follow = !own;
  const apart = () => !follow || !same(chosen, fromRole);
  const changed = () => RIGHTS.filter((right) => chosen.has(right) !== current.has(right)).length;
  const dirty = () => changed() > 0 || apart() !== Boolean(own);
  const usable = (right) => access.editable && [right, ...needs(right)].every((r) => allowed.has(r));
  const role = ROLES.includes(roleName) ? t(`role_${roleName}`) : READY_ROLES.includes(roleName) ? readyRoleName(roleName) : roleName;
  const sections = SECTIONS.map(({ id, sensitive, areas }) => `
    <section class="ma-section">
      <header>
        <h4>${escapeHtml(t(`${id}_title`))}</h4>
        ${sensitive ? `<tf-chip variant="outline" status="warn" label="${escapeAttr(t('sensitive'))}"></tf-chip>` : ''}
        <p>${escapeHtml(t(`${id}_note`))}</p>
      </header>
      ${areas.map((area) => areaRow(area, chosen, usable)).join('')}
    </section>`).join('');
  const limited = access.editable && !RIGHTS.every(usable);
  host.innerHTML = `
    <div class="ma-who">
      <strong>${escapeHtml(access.organization)}</strong>
      <span>${escapeHtml(t('role', { role }))}</span>
      <tf-chip variant="outline" data-access="source"></tf-chip>
    </div>
    ${notice ? `<tf-alert live tone="warning" message="${escapeAttr(notice)}"></tf-alert>` : ''}
    ${access.editable ? '' : `<tf-alert tone="info" message="${escapeAttr(t('own'))}"></tf-alert>`}
    ${sections}
    ${limited ? `<p class="ma-foot-note">${escapeHtml(t('limited'))}</p>` : ''}
    ${access.editable ? `
      <div class="ma-footer">
        <span class="ma-state" role="status" data-access="state"></span>
        <div class="ma-actions">
          <tf-button variant="outline" wrap data-access="restore">${escapeHtml(t('restore'))}</tf-button>
          <tf-button variant="primary" data-access="save">${escapeHtml(t('save'))}</tf-button>
        </div>
      </div>` : ''}`;

  const part = (name) => host.querySelector(`[data-access="${name}"]`);
  const boxes = [...host.querySelectorAll('[data-right]')];
  let saving = false;
  const refresh = () => {
    for (const box of boxes) {
      box.checked = chosen.has(box.dataset.right);
      box.toggleAttribute('disabled', saving || !usable(box.dataset.right));
    }
    part('source').setAttribute('status', apart() ? 'accent' : 'neutral');
    part('source').setAttribute('label', t(apart() ? 'set_apart' : 'follows_role'));
    if (!access.editable) return;
    const count = changed();
    part('state').textContent = count ? t('unsaved', { count }) : t(dirty() ? 'unsaved_follow' : 'takes_effect');
    part('save').toggleAttribute('disabled', saving || !dirty());
    part('restore').toggleAttribute('disabled', saving || !apart());
  };
  refresh();
  if (!access.editable) return;

  for (const box of boxes) {
    box.addEventListener('change', (event) => {
      const { right } = box.dataset;
      if (event.detail.checked) for (const each of [right, ...needs(right)]) chosen.add(each);
      else for (const each of [...chosen]) if (each === right || needs(each).includes(right)) chosen.delete(each);
      refresh();
    });
  }
  part('restore').addEventListener('click', () => {
    chosen.clear();
    for (const right of fromRole) chosen.add(right);
    follow = true;
    refresh();
  });
  part('save').addEventListener('click', async () => {
    if (saving || !dirty()) return;
    saving = true;
    refresh();
    const name = user.displayName || user.username;
    let saved;
    try {
      saved = await request(orgId, 'SetMemberAccess', {
        userId: access.userId, previous: access.rights, permissions: apart() ? [...chosen] : null,
      });
    } catch (error) {
      if (!host.isConnected) {
        toast(t(error.code ? 'not_saved' : 'unconfirmed_for', { name }), 'error');
        return;
      }
      // Without an answer nobody knows what was stored, so the rights are read again.
      const refused = error.code === 'Conflict' ? t('conflict') : `${t('refused')} ${reason(error)}`;
      showDataAccess(host, user, orgId, error.code ? refused : t('unconfirmed'));
      return;
    }
    toast(t('saved', { name }), 'success');
    if (host.isConnected) edit(host, user, orgId, saved, '');
  });
}
