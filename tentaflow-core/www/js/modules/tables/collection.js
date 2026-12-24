// ===== File: modules/tables/collection.js - one collection: its tables, and who may do what in it =====
//
// Rights are given to a whole collection: to read it, to change its data, or to run
// it (give rights, rename it). A collection with personal data is given to people
// one by one, never to a group. The access tab is shared with the page of a table.

import { T, errorText, levelName } from '/js/modules/tables/words.js';
import { alertBox, attr, btn, errorHtml, esc, loading, openWindow } from '/js/modules/tables/ui.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-textarea.js';

const LEVELS = ['view', 'edit', 'manage'];
const FIND_AFTER_MS = 250;

/** The collection as the list tells this person, or `null` when it is not there for them. */
export async function findCollection(api, id) {
  const all = await api.collections();
  return all.find((c) => c.collectionId === id) || null;
}

/** Whether the person may give rights to it: they run it, or administer the app. */
export const decides = (ctx, c) => c.level === 'manage' || ctx.admin;

export function collectionPage(ctx, route) {
  let alive = true;
  let collection = null;
  const tab = route.tab === 'access' ? 'access' : 'tables';

  async function start() {
    ctx.frame({ crumbs: [[T('title'), null], ['…', null]], title: '…' });
    ctx.body.innerHTML = loading();
    try {
      collection = await findCollection(ctx.api, route.c);
    } catch (err) {
      if (alive) ctx.body.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    if (!collection) {
      ctx.frame({ crumbs: [[T('title'), null]], title: T('collection.gone_title') });
      ctx.body.innerHTML = alertBox('info', esc(T('collection.gone')));
      return;
    }
    draw();
  }

  function draw() {
    const may = decides(ctx, collection);
    const canRead = Boolean(collection.level);
    ctx.frame({
      crumbs: [[T('title'), null], [collection.name, null]],
      title: collection.name,
      sub: collection.description,
      actions: `${may ? btn(T('collection.change'), { act: 'change', icon: 'edit' }) : ''}${canRead ? btn(T('collection.ask'), { act: 'ask', variant: 'primary', icon: 'play' }) : ''}`,
    });
    const actions = document.querySelector('#tq-root [data-f="actions"]');
    actions.querySelector('[data-act="change"]')?.addEventListener('click', () => changeWindow(ctx, collection, (next) => { Object.assign(collection, next); draw(); }));
    actions.querySelector('[data-act="ask"]')?.addEventListener('click', () => ctx.go({ q: 'new', c: collection.collectionId }));
    const tabs = may ? `<tf-tabs variant="underline" value="${tab}" data-role="tabs"><tf-tab id="tables">${esc(T('collection.tab_tables'))}</tf-tab><tf-tab id="access">${esc(T('collection.tab_access'))}</tf-tab></tf-tabs>` : '';
    const personal = collection.personalData ? alertBox('info', esc(T('collection.personal_note'))) : '';
    ctx.body.innerHTML = `${tabs}${personal}<div data-role="tab"></div>`;
    ctx.body.querySelector('[data-role="tabs"]')?.addEventListener('change', (e) => {
      const next = e.detail?.value;
      if (next && next !== tab) ctx.go({ c: collection.collectionId, ...(next === 'access' && { tab: 'access' }) });
    });
    const host = ctx.body.querySelector('[data-role="tab"]');
    if (tab === 'access' && may) drawAccess(ctx, collection, host, () => alive);
    else if (canRead) drawTables(host);
    else host.innerHTML = alertBox('info', esc(T('collection.admin_only')));
  }

  async function drawTables(host) {
    host.innerHTML = loading();
    let names;
    try {
      names = await ctx.api.tables(collection.collectionId);
    } catch (err) {
      if (alive) host.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    if (!names.length) {
      const write = ['edit', 'manage'].includes(collection.level);
      host.innerHTML = `<tf-empty-state icon="table" title="${attr(T('collection.no_tables'))}" message="${attr(T(write ? 'collection.no_tables_hint' : 'collection.no_tables_reader'))}"></tf-empty-state>
        ${write ? `<div class="tq-center">${btn(T('collection.new_table'), { act: 'new-table', icon: 'plus' })}</div>` : ''}`;
      host.querySelector('[data-act="new-table"]')?.addEventListener('click', () => ctx.go({ q: 'new', c: collection.collectionId, v: 'create' }));
      return;
    }
    host.innerHTML = `<tf-table variant="list" data-role="tables"><tf-column key="name" label="${attr(T('collection.col_table'))}" fill></tf-column></tf-table>`;
    const table = host.querySelector('[data-role="tables"]');
    table.rows = names.map((name) => ({ id: name, name }));
    table.addEventListener('row-click', (e) => ctx.go({ c: collection.collectionId, t: e.detail.row.id }));
  }

  return { start, stop() { alive = false; } };
}

// ---- changing a collection ---------------------------------------------------

export function changeWindow(ctx, collection, done) {
  const w = openWindow({
    title: T('collection.change_title'),
    body: `<div class="tq-form">
      <tf-input data-role="name" label="${attr(T('collection.name'))}" value="${attr(collection.name)}" maxlength="100"></tf-input>
      <tf-textarea data-role="description" label="${attr(T('collection.description'))}" value="${attr(collection.description)}" maxlength="1000" rows="3"></tf-textarea>
      <tf-checkbox data-role="personal" label="${attr(T('collection.personal'))}"${collection.personalData ? ' checked' : ''}></tf-checkbox>
      <div class="tq-hint">${esc(T('collection.personal_hint'))}</div>
      <div class="tq-hint">${esc(T('collection.schema_is', { schema: collection.schema }))}</div></div>`,
    footer: `${btn(T('collection.remove'), { act: 'remove', variant: 'danger' })}<span class="tq-spacer"></span>${btn(T('cancel'), { act: 'cancel' })}${btn(T('save'), { act: 'save', variant: 'primary' })}`,
    on: {
      save: (win) => win.run(async () => {
        const value = (role) => win.$(`[data-role="${role}"]`);
        const next = { name: value('name').value.trim(), description: value('description').value.trim(), personalData: Boolean(value('personal').checked) };
        await ctx.api.changeCollection(collection.collectionId, next);
        win.close();
        done(next);
      }),
      remove: (win) => win.run(async () => {
        await ctx.api.removeCollection(collection.collectionId);
        win.close();
        ctx.go(null);
      }),
    },
  });
  return w;
}

/** A new collection, or a name and rights for a schema that has none (`schema`). */
export function collectionWindow(ctx, { schema = null } = {}) {
  const w = openWindow({
    title: T(schema ? 'collection.name_title' : 'collection.new_title'),
    body: `<div class="tq-form">
      <p class="tq-lead">${esc(schema ? T('collection.name_lead', { schema }) : T('collection.new_lead'))}</p>
      <tf-input data-role="name" label="${attr(T('collection.name'))}" value="${attr(schema || '')}" maxlength="100"></tf-input>
      <tf-textarea data-role="description" label="${attr(T('collection.description'))}" maxlength="1000" rows="3"></tf-textarea>
      <tf-checkbox data-role="personal" label="${attr(T('collection.personal'))}" checked></tf-checkbox>
      <div class="tq-hint">${esc(T('collection.personal_hint'))}</div></div>`,
    footer: `${btn(T('cancel'), { act: 'cancel' })}${btn(T('collection.add'), { act: 'save', variant: 'primary' })}`,
    on: {
      save: (win) => win.run(async () => {
        const value = (role) => win.$(`[data-role="${role}"]`);
        const about = { name: value('name').value.trim(), description: value('description').value.trim(), personalData: Boolean(value('personal').checked) };
        const id = await ctx.api.addCollection(about, schema);
        win.close();
        ctx.go({ c: id });
      }),
    },
  });
  return w;
}

// ---- who may do what ---------------------------------------------------------

export async function drawAccess(ctx, collection, host, alive) {
  host.innerHTML = loading();
  let grants;
  try {
    grants = await ctx.api.access(collection.collectionId);
  } catch (err) {
    if (alive()) host.innerHTML = alertBox('danger', errorHtml(err));
    return;
  }
  if (!alive()) return;
  const options = (value) => LEVELS.map((l) => `<option value="${l}"${l === value ? ' selected' : ''}>${esc(levelName(l))}</option>`).join('');
  const rows = grants.map((g) => `<div class="tq-grant" data-type="${attr(g.subjectType)}" data-id="${attr(g.subjectId)}">
      <div class="tq-grant-who"><div class="tq-strong">${esc(g.name)}</div><div class="tq-muted">${esc(T(g.subjectType === 'group' ? 'access.group' : 'access.person'))}</div></div>
      <tf-select data-role="level" aria-label="${attr(T('access.level_of', { name: g.name }))}">${options(g.level)}</tf-select>
      ${btn(T('access.take'), { act: 'take', size: 'sm', variant: 'ghost', icon: 'trash' })}</div>`).join('');
  host.innerHTML = `<div class="section-card tq-card">
    <p class="tq-lead">${esc(T('access.lead'))}</p>
    ${collection.personalData ? alertBox('info', esc(T('access.people_only'))) : ''}
    <div class="tq-grants">${rows || `<div class="tq-muted">${esc(T('access.none'))}</div>`}</div>
    <div class="tq-card-actions">${btn(T('access.give'), { act: 'give', icon: 'user-plus' })}</div>
    <div data-role="access-error"></div></div>`;
  const fail = (err) => { host.querySelector('[data-role="access-error"]').innerHTML = alertBox('danger', errorHtml(err)); };
  for (const row of host.querySelectorAll('.tq-grant')) {
    const { type, id } = row.dataset;
    row.querySelector('[data-role="level"]').addEventListener('change', async (e) => {
      try {
        await ctx.api.give(collection.collectionId, type, id, e.target.value);
      } catch (err) {
        fail(err);
        drawAccess(ctx, collection, host, alive);
      }
    });
    row.querySelector('[data-act="take"]').addEventListener('click', async () => {
      try {
        await ctx.api.give(collection.collectionId, type, id, null);
        drawAccess(ctx, collection, host, alive);
      } catch (err) { fail(err); }
    });
  }
  host.querySelector('[data-act="give"]').addEventListener('click', () => giveWindow(ctx, collection, () => drawAccess(ctx, collection, host, alive)));
}

function giveWindow(ctx, collection, done) {
  let picked = null;
  let offered = [];
  let timer = 0;
  const w = openWindow({
    title: T('access.give_title', { name: collection.name }),
    body: `<div class="tq-form">
      <tf-combobox data-role="who" label="${attr(T(collection.personalData ? 'access.who_person' : 'access.who'))}" min-chars="2" placeholder="${attr(T('access.who_placeholder'))}"></tf-combobox>
      <div class="tq-hint" data-role="said">${esc(T('access.type_two'))}</div>
      <tf-select data-role="level" label="${attr(T('access.level'))}">${LEVELS.map((l) => `<option value="${l}">${esc(levelName(l))}</option>`).join('')}</tf-select>
      <div class="tq-hint">${esc(T('access.levels_hint'))}</div></div>`,
    footer: `${btn(T('cancel'), { act: 'cancel' })}${btn(T('access.give'), { act: 'save', variant: 'primary' })}`,
    on: {
      save: (win) => win.run(async () => {
        if (!picked) throw new Error(T('access.pick_first'));
        await ctx.api.give(collection.collectionId, picked.subjectType, picked.subjectId, win.$('[data-role="level"]').value);
        win.close();
        done();
      }),
    },
  });
  const box = w.$('[data-role="who"]');
  const said = (text) => { w.$('[data-role="said"]').textContent = text; };
  box.addEventListener('input', () => {
    picked = null;
    clearTimeout(timer);
    const typed = box.value.trim();
    if (typed.length < 2) { box.options = []; said(T('access.type_two')); return; }
    timer = setTimeout(async () => {
      try {
        const { found, more } = await ctx.api.findWho(typed);
        if (box.value.trim() !== typed) return;
        offered = found.filter((f) => !collection.personalData || f.subjectType === 'user');
        box.options = offered.map((f) => ({ value: `${f.subjectType}:${f.subjectId}`, label: f.name, description: f.subjectType === 'group' ? T('access.group') : f.login }));
        said(offered.length ? '' : T(more ? 'access.type_more' : 'access.nobody'));
      } catch (err) { said(errorText(err)); }
    }, FIND_AFTER_MS);
  });
  box.addEventListener('change', (e) => {
    picked = offered.find((f) => `${f.subjectType}:${f.subjectId}` === e.detail?.value) || null;
  });
  return w;
}

