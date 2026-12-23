// ===== File: modules/s3/units.js - the page "Buckety dla jednostek": one press makes them all, each open to its own unit =====

import { patchKeyedList } from '/js/lib/dom-patch.js';
import { nodeOf, placeOf } from '/js/modules/s3/bucket-model.js';
import { T, fmtList } from '/js/modules/s3/format.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { makeUnits } from '/js/modules/s3/units-make.js';
import { NEW_GROUP, NOBODY, bucketsFor, groupName, groupOf, layoutFrom, layoutText, unitProblems, whoGetsIn } from '/js/modules/s3/units-model.js';
import { btn, common, emptyState, esc, hint, ico, input, mark, select, warning } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';

export function unitsPage(ctx, view) {
  const readings = createReadings();
  const layout = layoutFrom(view.units);
  /** `{ groups, admins, nodes, there, keptDays }`; `there` holds the names of the buckets the store has. */
  let known = null;
  /** The access of the buckets that are there, read once; `null` when it could not be read. */
  const access = new Map();
  const asked = new Set();
  let failed = [];
  let working = false;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const unitField = (i, role) => ctx.body.querySelector(`[data-unit="${i}"] [data-role="${role}"]`);
  const plan = () => bucketsFor(layout, known.groups);

  const groupNames = () => [...known.groups].sort((a, b) => a.name.localeCompare(b.name)).map((g) => [g.id, g.name]);
  const unitGroups = (u) => {
    const name = groupName(u.label.trim());
    const own = u.label.trim() && !known.groups.some((g) => g.name === name) ? [[NEW_GROUP, T('units.new_group', { name })]] : [];
    return [...own, ...groupNames(), [NOBODY, T('units.only_admin')]];
  };
  const sharedGroups = () => [[NOBODY, T('units.only_admin')], ...groupNames()];

  const rowHtml = (u, i) => `<div class="s3p-pair" data-unit="${i}">${input('label', i ? '' : T('units.unit'), u.label, { aria: T('units.unit'), maxlength: 40 })}
    ${select('group', i ? '' : T('bucket.who'), unitGroups(u), groupOf(u, known.groups), { aria: T('units.who_in', { unit: u.label }) })}
    ${btn('', { act: 'drop', id: String(i), icon: 'trash', variant: 'ghost', aria: T('units.drop_what', { unit: u.label }), title: T('units.drop') })}</div>`;

  function drawUnits() {
    at('units').innerHTML = layout.units.map(rowHtml).join('');
    follow();
  }

  /** What follows from the choices: the address, what is there already, and how many buckets are left to make. */
  function follow() {
    ctx.address({ make: 'units', units: layoutText(layout) });
    const left = plan().filter((b) => !known.there.has(b.name)).length;
    const button = at('make');
    button.textContent = left ? T('units.make', { n: left }) : T('units.all_there');
    button.toggleAttribute('disabled', working || !left || Object.keys(unitProblems(layout.units)).length > 0);
    drawNotes();
    look();
  }

  function noteOf(b) {
    if (!access.has(b.name)) return '';
    const seen = access.get(b.name);
    const who = seen && whoGetsIn(seen, b.name, b.group, known.admins);
    if (who?.asWanted) return '';
    const said = !who ? T('units.there_unknown', { bucket: b.name })
      : who.names.length ? T('units.there_open', { bucket: b.name, list: fmtList(who.names) }) : T('units.there_closed', { bucket: b.name });
    return `<div class="s3p-warning" role="status">${ico('warning')}<span>${esc(said)} <a href="${escapeAttr(ctx.href({ bucket: b.name, section: 'access' }))}">${esc(T('units.see_access'))}</a></span></div>`;
  }
  /** What did not work at the last press, and the buckets that are there already and open to others than they would be made for. */
  function drawNotes() {
    const refused = failed.map((f) => `<div class="tb-window-error" role="alert">${ico('alert')}<div>${esc(`${f.name}: ${f.text}`)}</div></div>`);
    const there = plan().filter((b) => known.there.has(b.name));
    const calm = there.length ? hint(T('units.there', { n: there.length })) : '';
    patchKeyedList(at('notes'), [...refused, ...there.map(noteOf), calm].filter(Boolean).map((html) => ({ key: html, html })));
  }

  /** A bucket that is there stays as it is, so whoever gets into it now will get in later. */
  async function look() {
    for (const { name } of plan().filter((b) => known.there.has(b.name) && !asked.has(b.name))) {
      asked.add(name);
      access.set(name, await ctx.api.access(name).catch(() => null));
      if (readings.open) drawNotes();
    }
  }

  const frame = () => ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [T('units.title')]], title: esc(T('units.title')), sub: esc(T('units.what')) });

  function draw() {
    const { warn } = placeOf(known.nodes, 'dicom', '');
    ctx.redraw();
    ctx.draw('units', () => `<div class="section-card s3p-units"><div class="stack">
      <div class="stack" data-role="units"></div>
      <div class="s3p-act">${btn(T('units.add'), { act: 'add', size: 'sm', variant: 'ghost', icon: 'plus' })}</div>
      ${select('projects', T('units.who_projects'), sharedGroups(), layout.projects)}
      ${select('passed-on', T('units.who_passed_on'), sharedGroups(), layout.passedOn, { hint: known.keptDays ? T('units.kept_days', { n: known.keptDays }) : '' })}
      ${warn ? warning(warn) : ''}
      <div class="stack" data-role="notes" aria-live="polite"></div>
      ${hint(T('units.two_each'))}
      <div class="s3p-act"><tf-button variant="primary" data-act="make" data-role="make"></tf-button>${btn(common('cancel'), { act: 'leave', variant: 'ghost' })}<span class="s3p-hint" data-role="progress" role="status"></span></div>
    </div></div>`);
    drawUnits();
  }

  const read = () => readings.read(async () => {
    const [store, { users, groups }, me, { buckets }, { templates }] = await Promise.all([ctx.store(), ctx.directory(), ctx.me(), ctx.api.bucketList(), ctx.api.ask('SpaceTemplateList')]);
    return {
      groups: [...groups], admins: new Set([me.id, ...users.filter((u) => u.admin).map((u) => u.id)]), there: new Set(buckets.map((b) => b.name)),
      nodes: store.addresses.map((a) => ({ id: a.nodeId, ...nodeOf(a.nodeId, store) })).filter((n) => !n.down),
      keptDays: templates.find((t) => t.id === 'export')?.expireDays || null,
    };
  }, (next) => { known = next; });

  async function make() {
    working = true;
    failed = [];
    ctx.refused(null);
    at('make').setAttribute('disabled', '');
    let done = null;
    try {
      done = await makeUnits({
        api: ctx.api, layout, known, wanted: () => readings.open,
        onStep: (n, all) => { at('progress').textContent = T('units.progress', { n, all }); },
      });
      failed = done.failed;
    } catch (err) {
      ctx.refused(err);
    }
    working = false;
    if (!readings.open) return;
    if (done?.made) ctx.said(T('units.done', { n: done.made }));
    if (done && !failed.length) { ctx.go({ tab: 'buckets' }); return; }
    draw();
  }

  const onClick = (e) => {
    const b = e.target.closest?.('[data-act]');
    if (!b || b.hasAttribute('disabled') || working) return;
    if (b.dataset.act === 'add') {
      layout.units.push({ label: '', group: null });
      drawUnits();
      unitField(layout.units.length - 1, 'label').querySelector('input')?.focus();
    }
    if (b.dataset.act === 'drop') { layout.units.splice(Number(b.dataset.id), 1); drawUnits(); }
    if (b.dataset.act === 'leave') ctx.go({ tab: 'buckets' });
    if (b.dataset.act === 'make') make();
  };
  const onEdit = (e) => {
    const { role } = e.target.dataset;
    const i = e.target.closest('[data-unit]')?.dataset.unit;
    const unit = layout.units[i];
    if (role === 'label') {
      unit.label = e.target.value;
      // The proposed group goes by the name of the unit until somebody picks another one.
      if (unit.group === null) unitField(i, 'group').setOptions(unitGroups(unit).map(([value, label]) => ({ value, label })), groupOf(unit, known.groups));
      if (e.type === 'change') layout.units.forEach((_, n) => mark(unitField(n, 'label'), unitProblems(layout.units)[n] || ''));
    } else if (role === 'group') unit.group = e.target.value === NEW_GROUP ? null : e.target.value;
    else if (role === 'projects') layout.projects = e.target.value;
    else if (role === 'passed-on') layout.passedOn = e.target.value;
    else return;
    follow();
  };

  return {
    async start() {
      frame();
      ctx.body.addEventListener('click', onClick);
      for (const name of ['input', 'change']) ctx.body.addEventListener(name, onEdit);
      ctx.busy();
      try {
        // Groups and what they may do in the application are given by an administrator of the platform.
        if (!(await ctx.me()).platform) { ctx.draw('closed', () => emptyState('lock', T('units.title'), T('units.not_yours'))); return; }
        if (await read()) draw();
      } catch (err) { ctx.failed(err); }
    },
    /** Leaving stops the work; the address of the page leads back to what is left. */
    unsaved: () => working,
    stop() {
      readings.stop();
      ctx.body.removeEventListener('click', onClick);
      for (const name of ['input', 'change']) ctx.body.removeEventListener(name, onEdit);
    },
  };
}
