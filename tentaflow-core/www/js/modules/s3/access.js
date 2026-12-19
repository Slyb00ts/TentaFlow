// ===== File: modules/s3/access.js - "Dostęp": who may use a bucket, what they may do and where =====
//
// A change is remembered as what it does (this person gets that right), not
// as the new list. When somebody else has saved in the meantime the list is
// read again, the window shows what they changed, and the same change is
// saved on top of it: nobody's work is lost (S3-7-KOMUNIKATY.md, `access_changed`).

import { T, fmtList, folderPath, folderShown, isOddFolder, tailOf, twins } from '/js/modules/s3/format.js';
import { brokenRules, errorText, localError, reasonCode } from '/js/modules/s3/errors.js';
import { accessRows, changeAccess, changedRows, isPattern, organizationIn, rowsAt } from '/js/modules/s3/access-model.js';
import { nowText } from '/js/modules/s3/rights.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { GO, btn, cancelBtn, chip, closeBtn, common, disclosure, emptyState, esc, fillTable, finds, goCell, hint, ico, input, loading, mark, metBox, openWindow, radios, seg, spacer, table, text } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-combobox.js';

const TYPES = ['user', 'group', 'key'];

/** The programs of the store: their keys stand for them on the access list. */
export const programsOf = (keys) => keys.filter((k) => k.kind === 'service' && k.status === 'active')
  .map((k) => ({ type: 'key', id: k.accessKeyId, login: k.accessKeyId, name: k.name })).sort((a, b) => a.name.localeCompare(b.name));

/** People and groups as the server finds them for an owner of a bucket, in the shape of the directory's. */
const subjectsOf = (found) => found.map((n) => ({ type: n.subjectType, id: n.subjectId, login: n.login, name: n.name, members: n.members, arn: n.arn }));
const FIND_FROM = 2;
const FIND_AFTER_MS = 250;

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
const whereText = (r) => (r.kind === 'rule' ? T('where.rule') : r.folder ? T('where.folder', { name: folderShown(r.folder) }) : T('where.bucket'));
const rowText = (r) => `${whoText(r)}: ${levelWords(r)}, ${whereText(r)}`;

/** What somebody else changed, one sentence each. */
const differences = (before, after) => changedRows(before, after).map(({ before: b, after: a }) => (!b ? T('access.added', { row: rowText(a) }) : !a ? T('access.removed', { row: rowText(b) }) : T('access.now_is', { row: rowText(a) })));

export function accessSection(ctx, view, first, page) {
  const name = first.name;
  const readings = createReadings();
  let bucket = first;
  let access = null;
  let people = { user: [], group: [], key: [], org: null, refused: true };
  let rows = [];
  let query = '';
  let at = 1;
  const el = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  /** The access as one window knows it: the rows on the screen with the mark of the list they were read from. */
  const hold = (now) => ({ access: snapshot(now), rows: accessRows(now, name) });

  const order = { owner: 0, grant: 1, folder: 2, rule: 3 };
  const draw = () => {
    if (ctx.draw('access', () => `<div class="s3p-bar"><tf-searchbox data-role="search" placeholder="${escapeAttr(T('access.search'))}"></tf-searchbox><span class="s3p-space"></span>${btn(T('access.add'), { variant: 'primary', icon: 'plus', act: 'add' })}</div>
      ${table('rows', [['who', T('access.col_who'), { width: '42%' }], ['what', T('access.col_what')], ['where', T('access.col_where')], GO], { empty: T('common.nothing_found') })}`)) {
      el('search').addEventListener('search', (e) => { query = e.detail.value || ''; at = 1; draw(); });
      el('rows').addEventListener('page-change', (e) => { at = e.detail.page; draw(); });
    }
    const found = rows.filter((r) => finds(query, whoText(r), kindText(r))).sort((a, b) => order[a.kind] - order[b.kind] || whoText(a).localeCompare(whoText(b)));
    const doubled = twins(rows.filter((r) => r.kind === 'grant' && r.type === 'key').map((r) => r.name));
    at = fillTable(el('rows'), found.map((r) => {
      const tail = r.kind === 'grant' && r.type === 'key' && doubled.has(r.name) ? `, ${tailOf(r.subjectId)}` : '';
      const who = `<span>${esc(kindText(r) + tail)}</span>`;
      const opens = r.kind !== 'owner';
      return {
        who: `<div class="s3p-cell">${opens ? `<a role="button" tabindex="0" data-open="${escapeAttr(r.id)}">${esc(whoText(r))}</a>` : `<b>${esc(whoText(r))}</b>`}${who}</div>`,
        what: r.level === 'deny' ? chip('err', levelWords(r)) : esc(levelWords(r)),
        where: esc(whereText(r)),
        go: opens ? goCell : '',
      };
    }), at);
  };

  const load = () => readings.read(() => Promise.all([ctx.api.access(name), ctx.directory(), ctx.api.keys().catch(() => [])]), ([next, directory, keys]) => {
    people = { user: directory.users, group: directory.groups, key: programsOf(keys), org: directory.org, refused: directory.refused };
    access = next;
    rows = accessRows(next, name);
    draw();
  });

  // ---- the windows ----

  /**
   * Saves one change of an open window on the list the window was opened
   * with (`held`). `change(rows)` gives `{ remove, put }`. Answers whether it
   * was saved; when somebody else was first, the window shows their changes,
   * holds their list from then on, and the next press saves on top of it.
   */
  async function save(w, held, change) {
    const asked = change(held.rows);
    const needsOrg = asked.put?.folder && !asked.put.subject.arn;
    const org = needsOrg ? organizationIn(held.access.policy) || people.org : null;
    if (needsOrg && !org) throw localError('organization_unknown');
    try {
      await ctx.api.slow('BucketAccessSet', { bucket: name, revision: held.access.revision, ...changeAccess(held.access, name, asked, org) });
      return true;
    } catch (err) {
      if (reasonCode(err) !== 'access_changed') throw err;
      const before = held.rows;
      Object.assign(held, hold(await ctx.api.access(name)));
      w.met(metBox(T('access.met'), differences(before, held.rows), T('access.met_again')));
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
    <div data-role="folder-field"${folder ? '' : ' hidden'}>${input('folder', T('where.folder_name'), !folder || isOddFolder(folder) ? folder || '' : folder.replace(/\/$/, ''), { placeholder: T('where.folder_example') })}<div class="s3p-hint s3p-exact" data-role="exact" aria-live="polite"></div></div>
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
  /** A `/` in front or a space at an end makes another folder: what will be saved is shown to the letter. */
  const showExact = (w, type) => { const f = folderOf(w, type); w.role('exact').textContent = f && isOddFolder(f) ? T('where.saved_as', { name: folderShown(f) }) : ''; };
  /** Calls `changed` whenever the place in the window is another one. */
  function wirePlace(w, typeOf, changed) {
    const redraw = () => { showExact(w, typeOf()); changed(); w.sync(); };
    w.role('place').addEventListener('change', () => { syncFields(w, typeOf()); redraw(); });
    w.role('folder').addEventListener('change', () => markFolder(w, typeOf()));
    w.role('folder').addEventListener('input', redraw);
    redraw();
  }

  function openAdd() {
    const held = hold(access);
    const types = ['user', 'group', ...(people.key.length || bucket.admin ? ['key'] : [])];
    const doubled = twins(people.key.map((k) => k.name));
    const found = createReadings();
    const looked = createReadings();
    let type = types[0];
    let picked = null;
    let offered = [];
    let timer = null;
    // Who may not read the directory asks for a name; who may has the list at hand.
    const asks = () => people.refused && type !== 'key';
    const taken = (w, all = held.rows) => (picked ? rowsAt(all, picked, folderOf(w, type)) : []);
    const about = (s) => (s.type === 'group' ? T('who.group_of', { n: Number(s.members) }) : s.type === 'key' ? (doubled.has(s.name) ? tailOf(s.id) : '') : s.login !== s.name ? s.login : '');
    const offer = (w, list) => { offered = list; w.role('subject').options = list.map((s) => ({ value: s.id, label: s.name, description: about(s) })); };
    const line = (w, message) => { w.role('now').textContent = message; };

    const fill = (w) => {
      picked = null;
      clearTimeout(timer);
      const box = w.role('subject');
      box.value = '';
      box.setAttribute('aria-label', T(`who.pick_${type}`));
      box.setAttribute('placeholder', T(`who.pick_${type}`));
      box.toggleAttribute('min-chars', false);
      if (asks()) box.setAttribute('min-chars', String(FIND_FROM));
      offer(w, asks() ? [] : people[type]);
      line(w, asks() ? T('who.type_name', { n: FIND_FROM }) : people[type].length ? '' : T(`who.no_${type}`));
      syncFields(w, type);
      showTaken(w);
    };
    /** Looks for what was typed; only the answer to the last thing typed is offered. */
    const look = (w, typed) => {
      clearTimeout(timer);
      if (typed.length < FIND_FROM) { offer(w, []); line(w, T('who.type_name', { n: FIND_FROM })); return; }
      timer = setTimeout(async () => {
        const of = type;
        try {
          await found.read(() => ctx.api.findSubjects(typed), ({ subjects, more }) => {
            if (!w.open || picked || of !== type) return;
            const fits = subjectsOf(subjects).filter((s) => s.type === type);
            offer(w, fits);
            line(w, fits.length ? '' : T(more ? 'who.longer' : 'who.not_found'));
          });
        } catch (err) {
          if (w.open) line(w, errorText(err));
        }
      }, FIND_AFTER_MS);
    };
    /** One person has one entry for one place: which one goes is said, and the button no longer says "add". */
    const showTaken = (w) => {
      const there = taken(w);
      w.role('takes').textContent = there.length ? T('access.replaces', { row: there.map(rowText).join('; ') }) : '';
      const label = T(there.length ? 'access.change' : 'access.add_do');
      if (w.role('footer').dataset.label !== label) {
        w.role('footer').dataset.label = label;
        w.footer(cancelBtn() + btn(label, { variant: 'primary', act: 'save', main: true }));
      }
      w.sync();
    };
    const say = async (w) => {
      line(w, '');
      if (!picked) return;
      const who = picked;
      if (who.type === 'group') {
        const has = held.rows.filter((r) => r.type === 'group' && r.subjectId === who.id);
        if (has.length) line(w, T('access.now', { level: has.map((r) => (r.folder ? `${levelWords(r)} (${whereText(r)})` : levelWords(r))).join(', ') }));
        return;
      }
      // A help beside the choice, not a condition of it.
      await looked.read(() => ctx.api.rights(name, who.type, who.id), (now) => { if (w.open && picked === who) line(w, now.usable ? nowText(now.rights) : T('access.not_usable')); }).catch(() => {});
    };
    openWindow({
      title: T('access.add'), subtitle: name, icon: 'users',
      body: `<div class="field"><label>${esc(T('access.col_who'))}</label>${seg('type', T('access.col_who'), types.map((t) => [t, T(`who.tab_${t}`)]), type)}<tf-combobox data-role="subject" clearable></tf-combobox><div class="s3p-hint" data-role="now" aria-live="polite"></div></div>
        ${levelField('read')}${placeField(null)}<div class="s3p-hint is-warn" data-role="takes" aria-live="polite"></div>`,
      footer: cancelBtn() + btn(T('access.add_do'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        const box = w.role('subject');
        w.role('type').addEventListener('change', (e) => { e.stopPropagation(); type = e.detail.value; fill(w); });
        box.addEventListener('change', (e) => {
          picked = offered.find((s) => s.id === e.detail?.value) || null;
          showTaken(w);
          say(w);
        });
        box.addEventListener('input', () => {
          // Typing after a choice means the choice is no longer what the field says.
          if (picked && box.value !== picked.name) { picked = null; line(w, ''); showTaken(w); }
          if (!picked && asks()) look(w, box.value.trim());
        });
        fill(w);
        wirePlace(w, () => type, () => showTaken(w));
      },
      ready: (w) => Boolean(picked) && folderFits(w, type),
      dirty: () => Boolean(picked),
      onClosed: () => clearTimeout(timer),
      on: {
        async save(w) {
          const put = { subject: picked, level: w.role('level').value, folder: folderOf(w, type) };
          if (await save(w, held, (all) => ({ remove: taken(w, all), put }))) await saved(w, T('access.added_done', { name: picked.name }));
          else showTaken(w);
        },
      },
    });
  }

  function openChange(id) {
    const held = hold(access);
    const row = held.rows.find((r) => r.id === id);
    const { type } = row;
    const subject = { type, id: row.subjectId, login: row.login || '', arn: row.arn || '', name: row.name };
    const was = { level: row.level, folder: row.folder };
    const level = ['read', 'write', 'full', 'deny'].includes(row.level) ? row.level : '';
    const asked = (w) => ({ level: w.role('level').value, folder: folderOf(w, type) });
    const changed = (w) => { const now = asked(w); return now.level !== level || now.folder !== was.folder; };
    /** The other entries of the same person where this one will stand. */
    const beside = (w, all = held.rows) => rowsAt(all, subject, folderOf(w, type)).filter((r) => r.id !== row.id);
    const moved = (w) => folderOf(w, type) !== was.folder;
    // Somebody who is gone can lose the access but not get another.
    const fixed = !row.name || (row.kind === 'folder' && type === 'other');
    // A folder is in the policy: without the right to change it the row is only shown.
    const locked = row.kind === 'folder' && !bucket.admin;
    openWindow({
      title: T('access.change'), subtitle: T('access.of_in', { name: whoText(row), bucket: name }), icon: 'users',
      body: `${row.level === 'mixed' ? text(T('access.mixed', { what: levelWords(row) })) : ''}${locked ? text(T('where.admin_only')) : ''}
        <div class="stack" data-role="fields"${fixed || locked ? ' hidden' : ''}>${levelField(level)}${placeField(row.folder)}<div class="s3p-hint is-warn" data-role="takes" aria-live="polite"></div></div>
        ${fixed ? text(T('access.gone_only_remove')) : ''}${type === 'user' && !locked ? hint(T('access.remove_hint')) : ''}`,
      footer: (locked ? '' : btn(T('access.remove'), { variant: 'ghost', act: 'remove' })) + spacer + cancelBtn(locked ? common('close') : undefined) + (fixed || locked ? '' : btn(common('save'), { variant: 'primary', act: 'save', main: true })),
      wire(w) {
        syncFields(w, type);
        // The whole bucket is written for somebody by their identity, a folder by their login.
        if ((row.kind === 'folder' && !row.subjectId) || (row.kind === 'grant' && !subject.login && !subject.arn)) w.role('place').setAttribute('disabled', '');
        wirePlace(w, () => type, () => {
          const others = beside(w);
          w.role('takes').textContent = others.length ? T(moved(w) ? 'access.replaces' : 'access.beside', { row: others.map(rowText).join('; ') }) : '';
        });
      },
      ready: (w) => changed(w) && w.role('level').value !== '' && folderFits(w, type),
      dirty: changed,
      on: {
        async save(w) {
          const put = { subject, ...asked(w) };
          const change = (all) => ({ remove: [...all.filter((r) => r.id === row.id), ...(moved(w) ? beside(w, all) : [])], put });
          if (await save(w, held, change)) await saved(w, T('access.saved', { name: row.name }));
        },
        async remove(w) {
          if (await save(w, held, (all) => ({ remove: all.filter((r) => r.id === row.id) }))) await saved(w, T('access.removed_done', { name: whoText(row) }));
        },
      },
    });
  }

  const onOpen = (id) => {
    const row = rows.find((r) => r.id === id);
    if (!row) return;
    if (row.kind === 'rule') openPolicy(ctx, bucket, { onSaved: () => page.changed() });
    else openChange(id);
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
      try { await load(); } catch (err) { broken(ctx, err, bucket); }
    },
    update(next) { bucket = next; },
    async refresh() {
      if (!access) return;
      try { await load(); } catch (err) { ctx.refused(err); }
    },
    stop() {
      readings.stop();
      ctx.body.removeEventListener('click', onClick);
      ctx.body.removeEventListener('keydown', onKey);
    },
  };
}

/** The rules of a bucket do not read: the way out is the repair window. */
function broken(ctx, err, bucket) {
  if (!brokenRules(err) || !bucket.admin) { ctx.failed(err); return; }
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
    body: `${text(T(bucket.admin ? 'policy.hint' : 'where.admin_only'))}<tf-textarea class="tb-mono-input" data-role="json" rows="16" spellcheck="false" aria-label="${escapeAttr(T('policy.title'))}"${bucket.admin ? '' : ' readonly'}></tf-textarea>`,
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
          // The text stays as it was typed; what is there now stands above it to compare.
          access = await ctx.api.access(bucket.name);
          w.met(`<div class="tb-window-error" role="alert">${ico('info')}<div><div><b>${esc(T('access.met'))}</b></div>${disclosure(T('policy.theirs'), `<div class="s3-tech"><code>${esc(access.policy ? pretty(access.policy) : T('common.none'))}</code></div>`, { open: true })}<div>${esc(T('policy.met_again'))}</div></div></div>`);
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

/**
 * "Napraw dostęp": takes broken rules off, and says who gets in again at
 * once. Only rules that really do not read are taken off: the button waits
 * for that refusal, and the server checks it again at the write.
 */
export async function openRepair(ctx, bucket) {
  let broken = false;
  let repaired = false;
  const already = (w) => {
    repaired = true;
    w.content(text(T('error.policy_readable')));
    w.footer(closeBtn());
  };
  const reload = async () => {
    ctx.buckets.delete(bucket);
    await ctx.store(true).catch(() => {});
    ctx.reload();
  };
  const w = openWindow({
    title: T('repair.title', { name: bucket }), icon: 'alert',
    body: `<div data-role="who">${loading()}</div>`,
    footer: cancelBtn() + btn(T('repair.do'), { variant: 'danger', act: 'repair-now', main: true }),
    ready: () => broken,
    onClosed: () => { if (repaired) reload(); },
    on: {
      async 'repair-now'(win) {
        try {
          await ctx.api.slow('BucketPolicySet', { bucket, policy: null, onlyIfUnreadable: true });
        } catch (err) {
          if (reasonCode(err) !== 'policy_readable') throw err;
          already(win);
          return;
        }
        repaired = true;
        win.close();
        ctx.said(T('repair.done', { name: bucket }));
      },
    },
  });
  await w.run(async () => {
    const fault = await ctx.api.access(bucket).then(() => null, (err) => err);
    if (!fault) { already(w); return; }
    if (!brokenRules(fault)) throw fault;
    const [grants, list, directory, keys] = await Promise.all([ctx.api.ask('AclList', { bucket }).then((a) => a.grants), ctx.api.bucketList(), ctx.directory(), ctx.api.keys()]);
    const people = { user: directory.users, group: directory.groups, key: programsOf(keys) };
    const owner = list.buckets.find((b) => b.name === bucket)?.owner || '';
    const ownerKey = keys.find((k) => k.subject === owner);
    const ownerName = ownerKey?.name || people.user.find((u) => `user:${u.id}` === owner)?.name || '';
    const back = accessRows({ owner, ownerName, grants, names: [...directory.users, ...directory.groups, ...people.key].map((s) => ({ subjectType: s.type, subjectId: s.id, name: s.name, members: s.members ?? null })), policy: null }, bucket)
      .filter((r) => r.level !== 'deny');
    broken = true;
    const icons = { user: 'user', group: 'users', key: 'key' };
    w.role('who').innerHTML = `<div class="stack">${text(T('repair.broken'))}${text(T('repair.gets_back'))}
      <div class="s3p-list">${back.map((r) => `<div class="s3p-item">${ico(icons[r.type] || 'user')}<div class="s3p-main"><div class="s3p-name">${esc(whoText(r))}</div><div class="s3p-sub">${esc(r.kind === 'owner' ? T('repair.owner', { kind: T(`who.${r.type === 'user' ? 'user' : 'key'}`) }) : `${T(`who.${TYPES.includes(r.type) ? r.type : 'other'}`)}, ${levelWords(r)}`)}</div></div></div>`).join('')}</div>
      ${text(T('repair.folders'))}${fault.message ? disclosure(T('common.tech'), `<div class="s3-tech"><code>${esc(fault.message)}</code></div>`) : ''}</div>`;
  });
}
