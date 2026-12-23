// =============================================================================
// File: modules/users/rights.js
// Purpose: "What this person can do" on the page of a person or a group: one
//          list of modules, models, aliases, flows, topics and buckets, with
//          the answer and where it comes from (a role, a group, an exception).
//          A click opens the rights of one thing, and there an administrator
//          changes them. Under the list: what was refused and changed lately.
// Example: mountRights(host, { subjectType: 'user', subjectId: u.id, name: u.username })
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { groupName, isRoleGroup } from '/js/lib/ready-roles.js';
import { readsOnly } from '/js/lib/read-only.js';
import { entryRowHtml, showEntry } from '/js/modules/audit/entry.js';
import { groundText, scopeLines } from '/js/modules/s3/rights.js';
import { href as bucketHref } from '/js/modules/s3/routes.js';
import '/js/components/tf-button.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';

const KINDS = ['module', 'model', 'alias', 'flow', 'topic', 'bucket'];
const LATEST = 10;
/** An instance of the S3 store among the modules. */
const STORE = /^s3-[0-9a-f]{8}$/;

const t = (key, vars) => I18n.t(`users.rights.${key}`, vars);

const nameOf = (thing) => (thing.id === '*' ? t(`every.${thing.kind}`) : thing.name);

/** What one right of a module or a topic is called. */
export const rightName = (thing, right) => {
  if (thing.kind === 'topic') return t(`topic.${right.right}`);
  return right.name || (right.right === '*' ? t('use') : right.right);
};

/** Where an answer comes from, in words. `subjectType` = whose page it is. */
export function whereFrom(right, thing, subjectType) {
  const every = right.every && thing.id !== '*' ? t(`by_every.${thing.kind}`) : '';
  const said = {
    own: () => t(subjectType === 'group' ? 'from.own_group' : 'from.own'),
    group: () => right.groups.map((g) => t(isRoleGroup(g) ? 'from.role' : 'from.group', { name: groupName(g) })).join(', '),
    default: () => t('from.default'),
    module: () => t(right.allowed ? 'from.module' : 'from.module_missing', { right: right.needs }),
    target: () => t('from.target', { name: right.needs }),
    none: () => t('from.none'),
  }[right.from]();
  return [said, every].filter(Boolean).join(', ');
}

/** `[tone, text]`: may, may not, or may do some of it. */
export function answerOf(thing) {
  if (thing.kind === 'bucket') return ['ok', scopeLines(thing).join('; ')];
  const may = thing.rights.filter((r) => r.allowed);
  if (!may.length) return ['neutral', t('may_not')];
  if (may.length === thing.rights.length) return ['ok', t('may')];
  if (thing.kind === 'topic') return ['info', may.map((r) => rightName(thing, r)).join(', ')];
  return ['info', t('may_some', { n: may.length, all: thing.rights.length })];
}

/** The sources of what is allowed, or of why nothing is. */
export function sourceOf(thing, subjectType) {
  if (thing.kind === 'bucket') return groundText((thing.read.allowed || thing.read.folders.length ? thing.read : thing.write).reason);
  const may = thing.rights.filter((r) => r.allowed);
  const told = (may.length ? may : thing.rights).map((right) => whereFrom(right, thing, subjectType));
  return [...new Set(told)].join('; ');
}

function rowOf(thing, index, subjectType) {
  const [tone, answer] = answerOf(thing);
  return {
    what: `<span class="tf-table__cell-title">${escapeHtml(nameOf(thing))}</span>${thing.place ? `<div class="tf-table__cell-sub">${escapeHtml(thing.place)}</div>` : ''}`,
    kind: escapeHtml(t(`kind.${thing.kind}`)),
    may: `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(answer)}</span>`,
    from: escapeHtml(sourceOf(thing, subjectType)),
    _key: `${thing.kind}:${thing.id}`,
    _index: index,
  };
}

/** Sends the change of one right and waits until all of it is stored. */
async function change(thing, right, level, subject) {
  if (thing.kind === 'module') {
    await ApiBinary.action('addonPermissionSetRequest', { addonId: thing.id, permissionId: right.right, grantMode: level, ...subject });
    return;
  }
  if (thing.kind === 'topic' && thing.id !== '*') {
    // A topic's entries belong to its TentaBus, which keeps one per right.
    const { buildAclRequests, currentRights, subjectRows } = await import('/js/modules/tentabus/topic-access.js');
    const where = { instanceId: thing.instance, topic: thing.name };
    const { payload } = await ApiBinary.action('busAclListRequest', where);
    const row = subjectRows(payload.AclListResponse.entries)
      .find((r) => r.subjectType === subject.subjectType && r.subjectId === subject.subjectId);
    const next = { ...(row ? currentRights(row) : {}), [right.right]: level === 'inherit' ? '' : level };
    for (const request of buildAclRequests(where.instanceId, where.topic, subject, row, next)) {
      await ApiBinary.action('busAclSetRequest', request);
    }
    return;
  }
  const entry = { resourceType: thing.kind, resourceId: thing.id, ...subject };
  if (level === 'inherit') await ApiBinary.action('iamClearPermissionRequest', entry);
  else await ApiBinary.action('iamSetPermissionRequest', { ...entry, accessLevel: level });
}

const bucketsOf = async (instances, person) => {
  const answers = await Promise.all(instances.map((instance) => ApiBinary
    .action('s3SharedBucketListRequest', { instanceId: instance.id, person })
    .then((said) => ({ instance, ...said }))
    // A store that does not answer must not hide the rest of the list.
    .catch(() => ({ instance, buckets: [], away: [{ name: instance.name }] }))));
  return {
    away: answers.flatMap((a) => a.away.map((node) => node.name || node.nodeId)),
    things: answers.flatMap((a) => a.buckets.map((b) => ({
      kind: 'bucket', id: `${a.instance.id}:${b.name}`, name: b.name, instance: a.instance.id, place: a.instance.name, read: b.read, write: b.write,
    }))),
  };
};

/** Draws the rights of a person or a group into `host`. */
export async function mountRights(host, { subjectType, subjectId, name }) {
  const subject = { subjectType, subjectId };
  const filters = { text: '', kind: '', may: '' };
  let things = [];
  let away = [];
  let shown = null; // the open window: which thing it is about and its body

  async function load() {
    const { rights } = await ApiBinary.action('iamSubjectRightsRequest', subject);
    things = rights.things;
    if (subjectType === 'user') {
      const stores = things.filter((thing) => thing.kind === 'module' && STORE.test(thing.id));
      const buckets = await bucketsOf(stores, subjectId);
      things = [...things, ...buckets.things];
      away = buckets.away;
    }
    return rights;
  }

  const say = (text) => { host.innerHTML = `<p class="perm-header-hint">${escapeHtml(text)}</p><div data-part="latest"></div>`; };

  function paintList() {
    const text = filters.text.toLowerCase();
    const wanted = things.map((thing, index) => ({ thing, index })).filter(({ thing }) => {
      if (filters.kind && thing.kind !== filters.kind) return false;
      const may = thing.kind === 'bucket' || thing.rights.some((r) => r.allowed);
      if (filters.may && (filters.may === 'yes') !== may) return false;
      return !text || nameOf(thing).toLowerCase().includes(text);
    });
    const table = host.querySelector('[data-part="list"]');
    table.rows = wanted.map(({ thing, index }) => rowOf(thing, index, subjectType));
    table.hidden = !wanted.length;
    host.querySelector('[data-part="empty"]').hidden = wanted.length > 0;
  }

  function rightHtml(thing, right) {
    const control = readsOnly() ? '' : `
      <tf-segmented size="sm" value="${escapeAttr(right.own || 'inherit')}" data-right="${escapeAttr(right.right)}" aria-label="${escapeAttr(rightName(thing, right))}">
        <option value="inherit" variant="neutral">${escapeHtml(t(subjectType === 'group' ? 'level.none' : 'level.inherit'))}</option>
        <option value="allow" variant="ok">${escapeHtml(t('level.allow'))}</option>
        <option value="deny" variant="err">${escapeHtml(t('level.deny'))}</option>
      </tf-segmented>`;
    return `
      <div class="perm-row">
        <div class="meta">
          <div class="name">${escapeHtml(rightName(thing, right))}: ${escapeHtml(t(right.allowed ? 'may' : 'may_not').toLowerCase())}</div>
          <div class="descr">${escapeHtml(whereFrom(right, thing, subjectType))}</div>
        </div>
        ${control}
      </div>`;
  }

  function paintWindow() {
    const thing = things.find((x) => x.kind === shown.kind && x.id === shown.id);
    const hint = readsOnly() ? '' : `<p class="form-hint">${escapeHtml(t(subjectType === 'group' ? 'hint_group' : 'hint_person'))}</p>`;
    shown.body.innerHTML = `${hint}${thing.rights.map((right) => rightHtml(thing, right)).join('')}`;
  }

  function open(thing) {
    if (thing.kind === 'bucket') {
      window.location.hash = bucketHref({ instance: thing.instance, bucket: thing.name, section: 'access' });
      return;
    }
    shown = { kind: thing.kind, id: thing.id, body: document.createElement('div') };
    shown.body.addEventListener('change', async (e) => {
      const control = e.target.closest('tf-segmented[data-right]');
      if (!control) return;
      const now = things.find((x) => x.kind === shown.kind && x.id === shown.id);
      const right = now.rights.find((r) => r.right === control.dataset.right);
      try {
        await change(now, right, e.detail.value, subject);
        toast(t('saved'), 'success');
      } catch (err) {
        toast(err.message || t('not_saved'), 'error');
      }
      // Several requests may have gone through before one was refused: both the
      // window and the list show what the server holds either way.
      await load();
      paintWindow();
      paintList();
      latest.load();
    });
    paintWindow();
    TfWindow.open({ title: nameOf(thing), width: 640, body: shown.body });
  }

  const latest = {
    kind: 'rights',
    entries: [],
    async load() {
      const part = host.querySelector('[data-part="latest-rows"]');
      if (!part) return;
      try {
        const said = await ApiBinary.one('auditLogListRequest', { subject: `${subjectType}:${subjectId}`, kind: latest.kind, offset: 0, limit: LATEST });
        latest.entries = said.entries ?? [];
        part.innerHTML = latest.entries.length
          ? latest.entries.map(entryRowHtml).join('')
          : `<div class="users-empty">${escapeHtml(t('latest_none'))}</div>`;
      } catch (err) {
        part.innerHTML = `<div class="users-empty" role="alert">${escapeHtml(err.message)}</div>`;
      }
    },
    mount() {
      host.querySelector('[data-part="latest"]').innerHTML = `
        <div class="perm-section-head" data-finds>
          <span>${escapeHtml(t('latest'))}</span>
          <tf-select data-f="latest" value="rights">
            <option value="rights">${escapeHtml(t('latest_all'))}</option>
            <option value="refusals">${escapeHtml(I18n.t('audit.kind_refusals'))}</option>
            <option value="changes">${escapeHtml(t('latest_changes'))}</option>
          </tf-select>
        </div>
        <div data-part="latest-rows"></div>
        ${subjectType === 'user' ? `<p><a href="#/audit?${new URLSearchParams({ person: name })}">${escapeHtml(t('latest_more'))}</a></p>` : ''}`;
      host.querySelector('[data-part="latest-rows"]').addEventListener('click', (e) => {
        const row = e.target.closest('.audit-row');
        if (row) showEntry(latest.entries[Number(row.dataset.idx)]);
      });
      host.querySelector('[data-f="latest"]').addEventListener('change', (e) => {
        latest.kind = e.detail.value;
        latest.load();
      });
      latest.load();
    },
  };

  let rights;
  try {
    rights = await load();
  } catch (err) {
    host.innerHTML = `<p class="users-empty" role="alert">${escapeHtml(err.message)}</p>`;
    return;
  }
  if (rights.administrator || !rights.active) {
    say(t(rights.active ? 'administrator' : 'account_off'));
    latest.mount();
    return;
  }
  host.innerHTML = `
    <div class="audit-filters" data-finds style="margin-bottom: 12px;">
      <tf-searchbox data-f="text" debounce="150" placeholder="${escapeAttr(t('search'))}"></tf-searchbox>
      <tf-select data-f="kind" value="">
        <option value="">${escapeHtml(t('kind_all'))}</option>
        ${KINDS.filter((kind) => kind !== 'bucket' || subjectType === 'user').map((kind) => `<option value="${kind}">${escapeHtml(t(`kinds.${kind}`))}</option>`).join('')}
      </tf-select>
      <tf-select data-f="may" value="">
        <option value="">${escapeHtml(t('may_any'))}</option>
        <option value="yes">${escapeHtml(t('may'))}</option>
        <option value="no">${escapeHtml(t('may_not'))}</option>
      </tf-select>
    </div>
    <tf-table data-part="list">
      <tf-column key="what" label="${escapeAttr(t('col_what'))}" renderer="html" fill></tf-column>
      <tf-column key="kind" label="${escapeAttr(t('col_kind'))}" renderer="html"></tf-column>
      <tf-column key="may" label="${escapeAttr(t('col_may'))}" renderer="html"></tf-column>
      <tf-column key="from" label="${escapeAttr(t('col_from'))}" renderer="html"></tf-column>
    </tf-table>
    <p class="users-empty" data-part="empty" hidden>${escapeHtml(t('nothing_found'))}</p>
    ${away.length ? `<p class="form-hint">${escapeHtml(t('buckets_away', { names: away.join(', ') }))}</p>` : ''}
    <p class="form-hint">${escapeHtml(t(subjectType === 'user' ? 'buckets_hint' : 'buckets_hint_group'))}</p>
    <div data-part="latest"></div>`;
  host.querySelector('[data-finds]').addEventListener('change', (e) => {
    if (!(e.target.dataset?.f in filters) || !e.detail) return;
    filters[e.target.dataset.f] = String(e.detail.value ?? '');
    paintList();
  });
  host.querySelector('tf-searchbox').addEventListener('search', (e) => { filters.text = e.detail.value.trim(); paintList(); });
  host.querySelector('[data-part="list"]').addEventListener('row-click', (e) => open(things[e.detail.row._index]));
  paintList();
  latest.mount();
}
