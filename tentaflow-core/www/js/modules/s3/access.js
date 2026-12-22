// ===== File: modules/s3/access.js - "Dostęp": who may use a bucket, what they may do and where =====
//
// A change is remembered as what it does (this person gets that right), not
// as the new list. When somebody else has saved in the meantime the list is
// read again and the window shows what they changed and what a second save
// will leave. Where both changed the same person in the same place, the
// window shows both and the person chooses: nothing is given back or taken
// away without them seeing it (S3-7-KOMUNIKATY.md, `access_changed`).

import { T, fmtList, folderPath, folderShown, isOddFolder, tailOf, twins } from '/js/modules/s3/format.js';
import { brokenRules, reasonCode } from '/js/modules/s3/errors.js';
import { accessRows, changeAccess, changedRows, changeWithout, isNoChange, isPattern, placeOfRow, placesOf, policyLoss, rowsAfter, rowsAt } from '/js/modules/s3/access-model.js';
import { nowText } from '/js/modules/s3/rights.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { GO, btn, cancelBtn, chip, choicesIn, closeBtn, common, disclosure, emptyState, esc, fillTable, finds, goCell, hint, ico, input, loading, mark, meetingBox, openWindow, radios, resultHtml, seg, spacer, table, text } from '/js/modules/s3/ui.js';
import { whoBox } from '/js/modules/s3/who-box.js';
import { escapeAttr } from '/js/utils.js';

const TYPES = ['user', 'group', 'key'];

/** The programs of the store: their keys stand for them on the access list. */
export const programsOf = (keys) => keys.filter((k) => k.kind === 'service' && k.status === 'active')
  .map((k) => ({ type: 'key', id: k.accessKeyId, login: k.accessKeyId, name: k.name })).sort((a, b) => a.name.localeCompare(b.name));

const whoText = (r) => {
  if (r.kind === 'rule') return r.who.includes('*') ? T('who.everybody') : T('who.rule');
  if (r.name) return r.name;
  // The name is not known because the list of people may not be read, not because the account is gone.
  return r.hidden ? T('who.hidden', { kind: T(`who.${TYPES.includes(r.type) ? r.type : 'other'}`), tail: tailOf(r.subjectId || r.login || '') }) : T('who.gone');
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

/** One difference between two lists, as a sentence. */
const differenceText = ({ before: b, after: a }) => (!b ? T('access.added', { row: rowText(a) }) : !a ? T('access.removed', { row: rowText(b) }) : T('access.now_is', { row: rowText(a) }));
/** What one person may do in one place, in words. */
const levelAt = (rows, place) => {
  const here = rows.filter((r) => (r.kind === 'grant' || r.kind === 'folder') && placeOfRow(r) === place);
  return here.length ? here.map(levelWords).join(', ') : T('met.no_access');
};
/** The other rows of the same person: "ma też: czytanie, folder badania/2026". */
const sameSubject = (a, b) => a.id !== b.id && a.type === b.type && (a.subjectId && b.subjectId ? a.subjectId === b.subjectId : a.login === b.login);
const otherRows = (rows, r) => (r.kind === 'grant' || r.kind === 'folder' ? rows.filter((o) => (o.kind === 'grant' || o.kind === 'folder') && sameSubject(o, r)) : []);
const placeWords = (rows) => rows.map((o) => `${levelWords(o)}, ${whereText(o)}`).join('; ');

export function accessSection(ctx, view, first, page) {
  const name = first.name;
  const readings = createReadings();
  let bucket = first;
  let access = null;
  let programs = [];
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
    // The rows of one person stand together: the whole bucket first, then the folders.
    const rank = (r) => (r.kind === 'owner' ? 0 : r.kind === 'rule' ? 2 : 1);
    const found = rows.filter((r) => finds(query, whoText(r), kindText(r)))
      .sort((a, b) => rank(a) - rank(b) || whoText(a).localeCompare(whoText(b)) || a.type.localeCompare(b.type) || (a.folder || '').localeCompare(b.folder || '') || order[a.kind] - order[b.kind]);
    const doubled = twins(rows.filter((r) => r.kind === 'grant' && r.type === 'key').map((r) => r.name));
    at = fillTable(el('rows'), found.map((r) => {
      const tail = r.kind === 'grant' && r.type === 'key' && doubled.has(r.name) ? `, ${tailOf(r.subjectId)}` : '';
      const also = otherRows(rows, r);
      const who = `<span>${esc(kindText(r) + tail)}</span>${also.length ? `<span>${esc(T('access.also', { list: placeWords(also) }))}</span>` : ''}`;
      const opens = r.kind !== 'owner';
      return {
        who: `<div class="s3p-cell">${opens ? `<a role="button" tabindex="0" data-open="${escapeAttr(r.id)}">${esc(whoText(r))}</a>` : `<b>${esc(whoText(r))}</b>`}${who}</div>`,
        what: r.level === 'deny' ? chip('err', levelWords(r)) : esc(levelWords(r)),
        where: esc(whereText(r)),
        go: opens ? goCell : '',
      };
    }), at);
  };

  const load = () => readings.read(() => Promise.all([ctx.api.access(name), ctx.api.keys().catch(() => [])]), ([next, keys]) => {
    programs = programsOf(keys);
    access = next;
    rows = accessRows(next, name);
    draw();
  });

  // ---- the windows ----

  /**
   * Saves one change of an open window on the list the window was opened
   * with (`held`). `change(rows)` gives `{ remove, put }`. Answers `true`
   * when it was saved, `kept` when nothing is left to save because the
   * person chose the other person's change, `false` when somebody else was
   * first: the window then shows what a second press will save.
   */
  async function save(w, held, change) {
    const plan = changeWithout(change(held.rows), given(held));
    if (held.clashes && isNoChange(plan)) return 'kept';
    try {
      await ctx.api.slow('BucketAccessSet', { bucket: name, revision: held.access.revision, ...changeAccess(held.access, name, plan) });
      return true;
    } catch (err) {
      if (reasonCode(err) !== 'access_changed') throw err;
      meet(w, held, change, await ctx.api.access(name));
      return false;
    }
  }

  /**
   * Somebody else saved first. The change made here is laid on what is
   * there now. Their change of the same person in the same place is not
   * overwritten and not lost: both are shown, and the person chooses.
   */
  function meet(w, held, change, now) {
    const [base, baseAccess] = [held.rows, held.access];
    const nowRows = accessRows(now, name);
    const theirs = changedRows(base, nowRows);
    const theirPlaces = new Set(theirs.map((c) => placeOfRow(c.after || c.before)));
    const mine = change(base);
    const minePlaces = placesOf(mine);
    const mineRows = rowsAfter(baseAccess, name, mine);
    const clashes = [...minePlaces].filter((place) => theirPlaces.has(place)).map((place, i) => {
      const row = theirs.map((c) => c.after || c.before).find((r) => placeOfRow(r) === place);
      return { id: String(i), place, what: `${whoText(row)}, ${whereText(row)}`, theirs: levelAt(nowRows, place), mine: levelAt(mineRows, place), chosen: '' };
    });
    Object.assign(held, hold(now));
    held.clashes = clashes;
    const result = () => {
      const open = new Set(clashes.filter((k) => !k.chosen).map((k) => k.place));
      const theirsKept = given(held);
      return changedRows(base, rowsAfter(now, name, changeWithout(change(nowRows), theirsKept))).filter((c) => !open.has(placeOfRow(c.after || c.before))).map((c) => {
        const place = placeOfRow(c.after || c.before);
        const by = theirPlaces.has(place) && (!minePlaces.has(place) || theirsKept.has(place)) ? 'met.by_theirs' : 'met.by_mine';
        return T(by, { line: differenceText(c).replace(/\.$/, '') });
      });
    };
    w.met(meetingBox({ title: T('access.met'), theirs: theirs.map(differenceText), clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
    const box = w.role('met');
    box.onchange = () => {
      const chosen = choicesIn(box, clashes);
      for (const k of clashes) k.chosen = chosen[k.id];
      box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result());
      w.sync();
    };
  }
  /** A choice is still to be made after a meeting. */
  const undecided = (held) => Boolean(held.clashes?.some((k) => !k.chosen));
  /** The places where the person chose to keep the other person's change. */
  const given = (held) => new Set((held.clashes || []).filter((k) => k.chosen === 'theirs').map((k) => k.place));

  const saved = async (w, message) => {
    w.close();
    ctx.said(message);
    // The person may have changed what they themselves may do here.
    await page.changed();
  };
  /** What a press of the main button ended with. */
  const ended = async (w, outcome, message) => {
    if (outcome === 'kept') await saved(w, T('met.kept_theirs'));
    else if (outcome) await saved(w, message);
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
    const types = ['user', 'group', ...(programs.length || bucket.admin ? ['key'] : [])];
    const looked = createReadings();
    let type = types[0];
    let who = null;
    const taken = (w, all = held.rows) => (who.picked ? rowsAt(all, who.picked, folderOf(w, type)) : []);
    const line = (w, message) => { w.role('now').textContent = message; };
    /** The access the one chosen has in the chosen place already, when it is exactly what the window says. */
    const already = (w) => { const there = taken(w); return there.length === 1 && there[0].level === w.role('level').value; };
    /** One person has one entry for one place: which one goes is said, and the button no longer says "add". */
    const showTaken = (w) => {
      const there = taken(w);
      const same = already(w);
      w.role('same').textContent = same ? T('access.same', { name: who.picked.name }) : '';
      w.role('takes').textContent = there.length && !same ? T('access.replaces', { row: there.map(rowText).join('; ') }) : '';
      const label = T(there.length ? 'access.change' : 'access.add_do');
      if (w.role('footer').dataset.label !== label) {
        w.role('footer').dataset.label = label;
        w.footer(cancelBtn() + btn(label, { variant: 'primary', act: 'save', main: true }));
      }
      w.sync();
    };
    /** What the one just chosen may do already. */
    const say = async (w, subject) => {
      line(w, '');
      if (subject.type === 'group') {
        const has = held.rows.filter((r) => r.type === 'group' && r.subjectId === subject.id);
        if (has.length) line(w, T('access.now', { level: has.map((r) => (r.folder ? `${levelWords(r)} (${whereText(r)})` : levelWords(r))).join(', ') }));
        return;
      }
      // A help beside the choice, not a condition of it.
      await looked.read(() => ctx.api.rights(name, subject.type, subject.id), (now) => { if (w.open && who.picked === subject) line(w, now.usable ? nowText(now.rights) : T('access.not_usable')); }).catch(() => {});
    };
    openWindow({
      title: T('access.add'), subtitle: name, icon: 'users',
      body: `<div class="field"><label>${esc(T('access.col_who'))}</label>${seg('type', T('access.col_who'), types.map((t) => [t, T(`who.tab_${t}`)]), type)}<tf-combobox data-role="subject" clearable></tf-combobox><div class="s3p-hint" data-role="now" aria-live="polite"></div></div>
        ${levelField('read')}${placeField(null)}<div class="s3p-hint" data-role="same" aria-live="polite"></div><div class="s3p-hint is-warn" data-role="takes" aria-live="polite"></div>`,
      footer: cancelBtn() + btn(T('access.add_do'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        const box = w.role('subject');
        const start = () => {
          for (const at of ['aria-label', 'placeholder']) box.setAttribute(at, T(`who.pick_${type}`));
          who.start(type);
          syncFields(w, type);
          showTaken(w);
        };
        who = whoBox(box, { api: ctx.api, programs, say: (message) => line(w, message), onPick(subject) {
          if (subject) {
            say(w, subject);
            // Somebody with access here starts from what they have: "replaces" is then said only of a real change.
            const there = taken(w);
            if (there.length === 1 && ['read', 'write', 'full', 'deny'].includes(there[0].level)) { w.role('level').value = there[0].level; syncFields(w, type); }
          }
          showTaken(w);
        } });
        w.role('level').addEventListener('change', () => showTaken(w));
        w.role('type').addEventListener('change', (e) => { e.stopPropagation(); type = e.detail.value; start(); });
        start();
        wirePlace(w, () => type, () => showTaken(w));
      },
      ready: (w) => Boolean(who?.picked) && folderFits(w, type) && !already(w) && !undecided(held),
      dirty: () => Boolean(who.picked),
      onClosed: () => who.stop(),
      on: {
        async save(w) {
          const { picked } = who;
          const put = { subject: picked, level: w.role('level').value, folder: folderOf(w, type) };
          const outcome = await save(w, held, (all) => ({ remove: taken(w, all), put }));
          if (outcome) await ended(w, outcome, T('access.added_done', { name: picked.name }));
          else showTaken(w);
        },
      },
    });
  }

  function openChange(id) {
    const held = hold(access);
    const row = held.rows.find((r) => r.id === id);
    const { type } = row;
    const subject = { type, id: row.subjectId, login: row.login, arn: row.arn, name: row.name };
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
        ${fixed ? text(T('access.gone_only_remove')) : ''}${type === 'user' && !locked ? hint(T('access.remove_hint')) : ''}${!locked && otherRows(held.rows, row).length ? hint(T('access.stays', { list: placeWords(otherRows(held.rows, row)) })) : ''}`,
      footer: (locked ? '' : btn(T('access.remove'), { variant: 'ghost', act: 'remove' })) + spacer + cancelBtn(locked ? common('close') : undefined) + (fixed || locked ? '' : btn(common('save'), { variant: 'primary', act: 'save', main: true })),
      wire(w) {
        syncFields(w, type);
        // The whole bucket is written for somebody by their identity, a folder by their name in the policy.
        if (!row.subjectId || !subject.arn) w.role('place').setAttribute('disabled', '');
        wirePlace(w, () => type, () => {
          const others = beside(w);
          w.role('takes').textContent = others.length ? T(moved(w) ? 'access.replaces' : 'access.beside', { row: others.map(rowText).join('; ') }) : '';
        });
      },
      ready: (w) => (changed(w) || Boolean(held.clashes)) && w.role('level').value !== '' && folderFits(w, type) && !undecided(held),
      dirty: changed,
      on: {
        async save(w) {
          const put = { subject, ...asked(w) };
          const change = (all) => ({ remove: [...all.filter((r) => r.id === row.id), ...(moved(w) ? beside(w, all) : [])], put });
          await ended(w, await save(w, held, change), T('access.saved', { name: row.name }));
        },
        async remove(w) {
          // Taking the access away is a decision of its own: it is made on what is there now, shown above.
          await ended(w, await save(w, held, (all) => ({ remove: all.filter((r) => r.id === row.id) })), T('access.removed_done', { name: whoText(row) }));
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
      try { await load(); } catch (err) { if (!ctx.lost(err)) ctx.refused(err); }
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
          // The text stays as it was typed; what a second save would cost is named rule by rule.
          const base = access.policy;
          access = await ctx.api.access(bucket.name);
          const loss = policyLoss(base, typed(w), access.policy);
          const code = (list) => `<div class="s3-tech"><code>${esc(list.join('\n'))}</code></div>`;
          const lost = !loss ? `<div>${esc(T('policy.unreadable'))}</div>`
            : `${loss.lost.length ? `<div>${esc(T('policy.lost', { n: loss.lost.length }))}${code(loss.lost)}</div>` : ''}${loss.back.length ? `<div>${esc(T('policy.back', { n: loss.back.length }))}${code(loss.back)}</div>` : ''}${!loss.lost.length && !loss.back.length ? `<div>${esc(T('policy.nothing_lost'))}</div>` : ''}`;
          w.met(meetingBox({ title: T('access.met'), lost: lost + disclosure(T('policy.theirs'), `<div class="s3-tech"><code>${esc(access.policy ? pretty(access.policy) : T('common.none'))}</code></div>`), then: T('policy.met_again') }));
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
      .filter((r) => r.level !== 'deny')
      .map((r) => (r.kind === 'owner' ? { ...r, subjectId: owner.replace(/^[a-z]+:/, '') } : r))
      .map((r) => ({ ...r, hidden: !directory.known && r.type !== 'key' }));
    broken = true;
    const icons = { user: 'user', group: 'users', key: 'key' };
    w.role('who').innerHTML = `<div class="stack">${text(T('repair.broken'))}${text(T('repair.gets_back'))}
      <div class="s3p-list">${back.map((r) => `<div class="s3p-item">${ico(icons[r.type] || 'user')}<div class="s3p-main"><div class="s3p-name">${esc(whoText(r))}</div><div class="s3p-sub">${esc(r.kind === 'owner' ? T('repair.owner', { kind: T(`who.${r.type === 'user' ? 'user' : 'key'}`) }) : `${T(`who.${TYPES.includes(r.type) ? r.type : 'other'}`)}, ${levelWords(r)}`)}</div></div></div>`).join('')}</div>
      ${text(T('repair.folders'))}${fault.message ? disclosure(T('common.tech'), `<div class="s3-tech"><code>${esc(fault.message)}</code></div>`) : ''}</div>`;
  });
}
