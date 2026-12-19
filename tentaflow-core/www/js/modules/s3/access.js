// ===== File: modules/s3/access.js - "Dostęp": who may use a bucket, what they may do and where =====
//
// A change is remembered as what it does (this person gets that right), not
// as the new list. When somebody else has saved in the meantime the list is
// read again, the window shows what they changed, and the same change is
// saved on top of it: nobody's work is lost (S3-7-KOMUNIKATY.md, `access_changed`).

import { T, fmtList } from '/js/modules/s3/format.js';
import { localError, reasonCode } from '/js/modules/s3/errors.js';
import { accessRows, changeAccess, changedRows, folderPath, isPattern, organizationIn } from '/js/modules/s3/access-model.js';
import { nowText } from '/js/modules/s3/rights.js';
import { GO, btn, cancelBtn, chip, common, disclosure, emptyState, esc, fillTable, finds, goCell, ico, input, loading, mark, openWindow, radios, seg, spacer, table, text, windowOpen } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-combobox.js';

const TYPES = ['user', 'group', 'key'];

/** The programs of the store: their keys stand for them on the access list. */
export const programsOf = (keys) => keys.filter((k) => k.kind === 'service' && k.status === 'active')
  .map((k) => ({ type: 'key', id: k.accessKeyId, login: k.accessKeyId, name: k.name })).sort((a, b) => a.name.localeCompare(b.name));

/** Who a principal of the policy is, as the directory knows them. */
const knower = (people) => ({ type, name }) => {
  const found = people[type]?.find((s) => s.login === name);
  return found ? { id: found.id, name: found.name, members: found.members } : null;
};

const whoText = (r) => {
  if (r.kind === 'rule') return r.who.includes('*') ? T('who.everybody') : T('who.rule');
  return r.name || T('who.gone');
};
const kindText = (r) => {
  if (r.kind === 'rule') return T('who.rule_kind');
  const kind = r.type === 'group' && r.members != null ? T('who.group_of', { n: Number(r.members) }) : T(`who.${TYPES.includes(r.type) ? r.type : 'other'}`);
  return r.kind === 'owner' ? T('who.owner', { kind }) : kind;
};
const actionList = (actions) => fmtList(actions.map((a) => T(['read', 'write', 'admin'].includes(a) ? `action.${a}` : 'action.other')));

/** What a row allows, as plain text. */
export function levelWords(r) {
  if (r.level === 'mixed') return [r.allow.length ? actionList(r.allow) : '', r.deny.length ? T('level.denied', { list: actionList(r.deny) }) : ''].filter(Boolean).join(', ');
  return T(`level.${r.level}`);
}
const whereText = (r) => (r.kind === 'rule' ? T('where.rule') : r.folder ? T('where.folder', { name: r.folder.replace(/\/$/, '') }) : T('where.bucket'));
const rowText = (r) => `${whoText(r)}: ${levelWords(r)}, ${whereText(r)}`;

/** What somebody else changed, one sentence each. */
const differences = (before, after) => changedRows(before, after).map(({ before: b, after: a }) => (!b ? T('access.added', { row: rowText(a) }) : !a ? T('access.removed', { row: rowText(b) }) : T('access.now_is', { row: rowText(a) })));

export function accessSection(ctx, view, bucket, page) {
  const name = bucket.name;
  let alive = true;
  let access = null;
  let people = { user: [], group: [], key: [], org: null, refused: true };
  let rows = [];
  let query = '';
  let at = 1;
  const el = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const rowsOf = (a) => accessRows(a, name, knower(people));

  const order = { owner: 0, grant: 1, folder: 2, rule: 3 };
  const draw = () => {
    if (ctx.draw('access', () => `<div class="s3p-bar"><tf-searchbox data-role="search" placeholder="${escapeAttr(T('access.search'))}"></tf-searchbox><span class="s3p-space"></span>${btn(T('access.add'), { variant: 'primary', icon: 'plus', act: 'add' })}</div>
      ${table('rows', [['who', T('access.col_who'), { width: '42%' }], ['what', T('access.col_what')], ['where', T('access.col_where')], GO], { empty: T('common.nothing_found') })}`)) {
      el('search').addEventListener('search', (e) => { query = e.detail.value || ''; at = 1; draw(); });
      el('rows').addEventListener('page-change', (e) => { at = e.detail.page; draw(); });
    }
    const found = rows.filter((r) => finds(query, whoText(r), kindText(r))).sort((a, b) => order[a.kind] - order[b.kind] || whoText(a).localeCompare(whoText(b)));
    at = fillTable(el('rows'), found.map((r) => {
      const who = `<span>${esc(kindText(r))}</span>`;
      const opens = r.kind !== 'owner';
      return {
        who: `<div class="s3p-cell">${opens ? `<a role="button" tabindex="0" data-open="${escapeAttr(r.id)}">${esc(whoText(r))}</a>` : `<b>${esc(whoText(r))}</b>`}${who}</div>`,
        what: r.level === 'deny' ? chip('err', levelWords(r)) : esc(levelWords(r)),
        where: esc(whereText(r)),
        go: opens ? goCell : '',
      };
    }), at);
  };

  async function load() {
    const [next, directory, keys] = await Promise.all([ctx.api.access(name), ctx.directory(), ctx.api.keys().catch(() => [])]);
    if (!alive) return;
    people = { user: directory.users, group: directory.groups, key: programsOf(keys), org: directory.org, refused: directory.refused };
    access = next;
    rows = rowsOf(next);
    draw();
  }

  // ---- the windows ----

  /**
   * Saves one change in an open window. `change` is `{ remove, put }`.
   * Answers whether it was saved; when somebody else was first, the window
   * shows their changes and the next press saves on top of them.
   */
  async function save(w, change) {
    const folder = change.put?.folder;
    const org = folder ? organizationIn(access.policy) || people.org : null;
    if (folder && !org) throw localError('organization_unknown');
    try {
      const next = changeAccess(access, name, change, org);
      await ctx.api.slow('BucketAccessSet', { bucket: name, revision: access.revision, ...next });
      return true;
    } catch (err) {
      if (reasonCode(err) !== 'access_changed') throw err;
      const before = rows;
      access = await ctx.api.accessAfter(name, access.revision);
      rows = rowsOf(access);
      draw();
      const said = differences(before, rows);
      w.role('met').innerHTML = `<div class="tb-window-error" role="alert">${ico('info')}<div><div><b>${esc(T('access.met'))}</b></div>${said.map((s) => `<div>${esc(s)}</div>`).join('')}<div>${esc(T('access.met_again'))}</div></div></div>`;
      w.role('met').scrollIntoView?.({ block: 'nearest' });
      return false;
    }
  }

  const saved = async (w, message) => {
    w.close();
    ctx.said(message);
    // The person may have changed what they themselves may do here.
    await page.changed();
  };

  const LEVEL_OPTIONS = [['read', 'grant.read', 'grant.read_hint'], ['write', 'grant.write', 'grant.write_hint'], ['full', 'grant.full', 'grant.full_hint'], ['deny', 'grant.deny', 'grant.deny_hint']];
  const levelField = (value) => radios('level', T('access.col_what'), value, LEVEL_OPTIONS.map(([v, l, h]) => [v, T(l), T(h)]));
  const placeField = (folder) => `<div data-role="place-field"><div class="field"><label>${esc(T('access.col_where'))}</label>${seg('place', T('access.col_where'), [['bucket', T('where.whole')], ['folder', T('where.one_folder')]], folder ? 'folder' : 'bucket')}</div>
    <div data-role="folder-field"${folder ? '' : ' hidden'}>${input('folder', T('where.folder_name'), folder ? folder.replace(/\/$/, '') : '', { placeholder: T('where.folder_example') })}</div>
    ${bucket.admin ? '' : `<div class="s3p-hint">${esc(T('where.admin_only'))}</div>`}</div>`;

  /** A folder is written in the policy, which only an administrator of the store may change; full rights to a folder do not exist. */
  function syncFields(w, type) {
    const placed = w.role('place');
    placed.toggleAttribute('disabled', !bucket.admin);
    const program = type === 'key';
    w.role('place-field').hidden = program;
    const folder = !program && placed.value === 'folder';
    w.role('folder-field').hidden = !folder;
    const levels = w.role('level');
    const full = levels.querySelector('tf-radio[value="full"]');
    full.hidden = folder;
    if (folder && levels.value === 'full') levels.value = 'write';
    levels.refresh();
  }
  const folderOf = (w, type) => (type !== 'key' && w.role('place').value === 'folder' ? folderPath(w.role('folder').value) : null);
  const folderFits = (w, type) => { const f = folderOf(w, type); return f === null || (f !== '' && !isPattern(f)); };
  const markFolder = (w, type) => { const f = folderOf(w, type); mark(w.role('folder'), f && isPattern(f) ? T('where.folder_wrong') : ''); };

  function openAdd() {
    const types = people.refused ? ['key'] : TYPES;
    let type = types[0];
    let picked = null;
    let turn = 0;
    const pickerOf = (w) => w.role('subject');
    const fill = (w) => {
      picked = null;
      const box = pickerOf(w);
      box.value = '';
      box.setAttribute('aria-label', T(`who.pick_${type}`));
      box.setAttribute('placeholder', T(`who.pick_${type}`));
      box.options = people[type].map((s) => ({ value: s.id, label: s.name, description: type === 'group' ? T('who.group_of', { n: s.members }) : type === 'user' && s.login !== s.name ? s.login : '' }));
      w.role('now').textContent = people[type].length ? '' : T(`who.no_${type}`);
      syncFields(w, type);
      w.sync();
    };
    const say = async (w) => {
      turn += 1;
      const mine = turn;
      const line = w.role('now');
      line.textContent = '';
      if (!picked) return;
      if (picked.type === 'group') {
        const has = rows.filter((r) => r.type === 'group' && r.subjectId === picked.id);
        if (has.length) line.textContent = T('access.now', { level: has.map((r) => (r.folder ? `${levelWords(r)} (${whereText(r)})` : levelWords(r))).join(', ') });
        return;
      }
      try {
        const now = await ctx.api.rights(name, picked.type, picked.id);
        if (w.open && mine === turn) line.textContent = now.usable ? nowText(now.rights) : T('access.not_usable');
      } catch {
        // A help beside the choice, not a condition of it.
      }
    };
    openWindow({
      title: T('access.add'), subtitle: name, icon: 'users',
      body: `<div data-role="met"></div>
        <div class="field"><label>${esc(T('access.col_who'))}</label>${seg('type', T('access.col_who'), types.map((t) => [t, T(`who.tab_${t}`)]), type)}<tf-combobox data-role="subject" clearable></tf-combobox><div class="s3p-hint" data-role="now" aria-live="polite"></div>${people.refused ? `<div class="s3p-hint">${esc(T('who.refused'))}</div>` : ''}</div>
        ${levelField('read')}${placeField(null)}`,
      footer: cancelBtn() + btn(T('access.add_do'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        w.role('type').addEventListener('change', (e) => { e.stopPropagation(); type = e.detail.value; fill(w); });
        pickerOf(w).addEventListener('change', (e) => {
          picked = people[type].find((s) => s.id === e.detail?.value) || null;
          w.sync();
          say(w);
        });
        // Typing after a choice means the choice is no longer what the field says.
        pickerOf(w).addEventListener('input', () => { if (picked && pickerOf(w).value !== picked.name) { picked = null; w.role('now').textContent = ''; } });
        w.role('place').addEventListener('change', () => { syncFields(w, type); w.sync(); });
        w.role('folder').addEventListener('change', () => markFolder(w, type));
        fill(w);
      },
      ready: (w) => Boolean(picked) && folderFits(w, type),
      dirty: () => Boolean(picked),
      on: {
        async save(w) {
          const put = { subject: picked, level: w.role('level').value, folder: folderOf(w, type) };
          // One person has one entry for one place: a new one takes its place.
          if (await save(w, { put })) await saved(w, T('access.added_done', { name: picked.name }));
        },
      },
    });
  }

  function openChange(row) {
    const type = row.type;
    const whole = row.kind === 'grant' && people[type]?.find((s) => s.id === row.subjectId);
    const subject = { type, id: row.subjectId, login: row.login || whole?.login || '', name: row.name };
    const was = { level: row.level, folder: row.folder };
    const level = ['read', 'write', 'full', 'deny'].includes(row.level) ? row.level : '';
    const asked = (w) => ({ level: w.role('level').value, folder: folderOf(w, type) });
    const changed = (w) => { const now = asked(w); return now.level !== level || now.folder !== was.folder; };
    // A person who is gone, or one the directory does not name, can lose the access but not get another.
    const fixed = !row.name || (row.kind === 'folder' && !row.subjectId && !subject.login);
    // A folder is in the policy: without the right to change it the row is only shown.
    const locked = row.kind === 'folder' && !bucket.admin;
    openWindow({
      title: T('access.change'), subtitle: T('access.of_in', { name: whoText(row), bucket: name }), icon: 'users',
      body: `<div data-role="met"></div>${row.level === 'mixed' ? text(T('access.mixed', { what: levelWords(row) })) : ''}${locked ? text(T('where.admin_only')) : ''}
        <div class="stack" data-role="fields"${fixed || locked ? ' hidden' : ''}>${levelField(level)}${placeField(row.folder)}</div>${fixed ? text(T('access.gone_only_remove')) : ''}`,
      footer: (locked ? '' : btn(T('access.remove'), { variant: 'ghost', act: 'remove' })) + spacer + cancelBtn(locked ? common('close') : undefined) + (fixed || locked ? '' : btn(common('save'), { variant: 'primary', act: 'save', main: true })),
      wire(w) {
        syncFields(w, type);
        // The whole bucket is written for a person by their identity, a folder by their login.
        if ((row.kind === 'folder' && !row.subjectId) || (row.kind === 'grant' && !subject.login)) w.role('place').setAttribute('disabled', '');
        w.role('place').addEventListener('change', () => { syncFields(w, type); w.sync(); });
        w.role('folder').addEventListener('change', () => markFolder(w, type));
      },
      ready: (w) => changed(w) && w.role('level').value !== '' && folderFits(w, type),
      dirty: changed,
      on: {
        async save(w) {
          if (await save(w, { remove: row, put: { subject, ...asked(w) } })) await saved(w, T('access.saved', { name: row.name }));
        },
        async remove(w) {
          if (await save(w, { remove: row })) await saved(w, T('access.removed_done', { name: whoText(row) }));
        },
      },
    });
  }

  const onOpen = (id) => {
    const row = rows.find((r) => r.id === id);
    if (!row) return;
    if (row.kind === 'rule') openPolicy(ctx, bucket, { onSaved: () => page.changed() });
    else openChange(row);
  };
  const onClick = (e) => {
    if (!access) return;
    if (e.target.closest?.('[data-act="add"]')) { openAdd(); return; }
    const path = e.composedPath();
    const link = path.find((n) => n.dataset?.open) || path.find((n) => n.tagName === 'TR')?.querySelector('[data-open]');
    if (link) onOpen(link.dataset.open);
  };
  const onKey = (e) => {
    const link = e.composedPath()[0];
    if ((e.key === 'Enter' || e.key === ' ') && link?.dataset?.open) { e.preventDefault(); onOpen(link.dataset.open); }
  };

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      ctx.body.addEventListener('keydown', onKey);
      ctx.busy();
      try { await load(); } catch (err) { if (alive) broken(ctx, err, bucket); }
    },
    async refresh() {
      // An open window holds a change made on what is shown: the list is read again when it is saved.
      if (!access || windowOpen()) return;
      try { await load(); } catch (err) { if (alive) ctx.refused(err); }
    },
    stop() {
      alive = false;
      ctx.body.removeEventListener('click', onClick);
      ctx.body.removeEventListener('keydown', onKey);
    },
  };
}

/** The rules of a bucket do not read: the way out is the repair window. */
function broken(ctx, err, bucket) {
  if (reasonCode(err) !== 'settings_unreadable' || err.reason.params?.part !== 'policy' || !bucket.admin) { ctx.failed(err); return; }
  ctx.draw('broken', `<div class="section-card">${emptyState('alert', T('repair.broken_title'), T('repair.broken'), btn(T('repair.open'), { act: 'repair' }))}</div>`);
}

/** "Reguły dostępu (JSON)": the bucket's policy as it is kept, to read and to change whole. */
export async function openPolicy(ctx, bucket, { onSaved }) {
  let access;
  try {
    access = await ctx.api.access(bucket.name);
  } catch (err) {
    ctx.refused(err);
    return;
  }
  const was = access.policy ? pretty(access.policy) : '';
  const typed = (w) => w.role('json').value;
  openWindow({
    title: T('policy.title'), subtitle: bucket.name, icon: 'file-code', width: 720,
    body: `${text(T(bucket.admin ? 'policy.hint' : 'where.admin_only'))}<div data-role="met"></div><tf-textarea class="tb-mono-input" data-role="json" rows="16" spellcheck="false" aria-label="${escapeAttr(T('policy.title'))}"${bucket.admin ? '' : ' readonly'}></tf-textarea>`,
    footer: bucket.admin ? cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }) : cancelBtn(common('close')),
    wire: (w) => { w.role('json').value = was; },
    ready: (w) => typed(w) !== was,
    dirty: (w) => typed(w) !== was,
    on: {
      async save(w) {
        const policy = typed(w).trim() || null;
        try {
          await ctx.api.slow('BucketAccessSet', { bucket: bucket.name, revision: access.revision, grants: access.grants, policy });
        } catch (err) {
          if (reasonCode(err) !== 'access_changed') throw err;
          // The text stays as it was typed; what is there now stands beside it to compare.
          access = await ctx.api.accessAfter(bucket.name, access.revision);
          w.role('met').innerHTML = `<div class="tb-window-error" role="alert">${ico('info')}<div><div><b>${esc(T('access.met'))}</b></div>${disclosure(T('policy.theirs'), `<div class="s3-tech"><code>${esc(access.policy ? pretty(access.policy) : T('common.none'))}</code></div>`, { open: true })}<div>${esc(T('access.met_again'))}</div></div></div>`;
          return;
        }
        w.close();
        ctx.said(T('policy.saved'));
        onSaved();
      },
    },
  });
}
const pretty = (json) => { try { return JSON.stringify(JSON.parse(json), null, 2); } catch { return json; } };

/** "Napraw dostęp": takes broken rules off, and says who gets in again at once. */
export async function openRepair(ctx, bucket) {
  let shown = null;
  const w = openWindow({
    title: T('repair.title', { name: bucket }), icon: 'alert',
    body: `<div data-role="who">${loading()}</div>`,
    footer: cancelBtn() + btn(T('repair.do'), { variant: 'danger', act: 'repair-now', main: true }),
    ready: () => shown !== null,
    on: {
      async 'repair-now'(win) {
        await ctx.api.slow('BucketPolicySet', { bucket, policy: null });
        win.close();
        ctx.said(T('repair.done', { name: bucket }));
        ctx.buckets.delete(bucket);
        await ctx.store(true).catch(() => {});
        ctx.reload();
      },
    },
  });
  await w.run(async () => {
    const [grants, buckets, directory, keys, fault] = await Promise.all([
      ctx.api.ask('AclList', { bucket }).then((r) => r.grants), ctx.api.buckets(), ctx.directory(), ctx.api.keys(),
      ctx.api.access(bucket).then(() => null, (err) => err),
    ]);
    const people = { user: directory.users, group: directory.groups, key: programsOf(keys) };
    const owner = buckets.find((b) => b.name === bucket)?.owner || '';
    const ownerKey = keys.find((k) => k.subject === owner);
    const ownerName = ownerKey?.name || people.user.find((u) => `user:${u.id}` === owner)?.name || '';
    const back = accessRows({ owner, ownerName, grants, names: [...directory.users, ...directory.groups, ...people.key].map((s) => ({ subjectType: s.type, subjectId: s.id, name: s.name, members: s.members ?? null })), policy: null }, bucket)
      .filter((r) => r.level !== 'deny');
    shown = back;
    const icons = { user: 'user', group: 'users', key: 'key' };
    w.role('who').innerHTML = `<div class="stack">${text(T('repair.broken'))}${text(T('repair.gets_back'))}
      <div class="s3p-list">${back.map((r) => `<div class="s3p-item">${ico(icons[r.type] || 'user')}<div class="s3p-main"><div class="s3p-name">${esc(whoText(r))}</div><div class="s3p-sub">${esc(r.kind === 'owner' ? T('repair.owner', { kind: T(`who.${r.type === 'user' ? 'user' : 'key'}`) }) : `${T(`who.${TYPES.includes(r.type) ? r.type : 'other'}`)}, ${levelWords(r)}`)}</div></div></div>`).join('')}</div>
      ${text(T('repair.folders'))}${fault?.message ? disclosure(T('common.tech'), `<div class="s3-tech"><code>${esc(fault.message)}</code></div>`) : ''}</div>`;
  });
}
