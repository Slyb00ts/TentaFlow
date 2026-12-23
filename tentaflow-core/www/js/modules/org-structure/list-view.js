// =============================================================================
// File: modules/org-structure/list-view.js
// Description: Every position and everybody without one as a table: searched,
//   filtered by unit, role and state, sorted, and changed several at a time.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import '/js/components/tf-table.js';
import '/js/components/tf-searchbox.js';
import { attachBulkBar } from '/js/lib/actions/index.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { transferPosition, updatePosition } from '/js/modules/org-structure/edit-ops.js';
import { roleOptions, unitOptions } from '/js/modules/org-structure/form.js';
import { openMenu, personMenu, positionMenu } from '/js/modules/org-structure/menus.js';
import { fold } from '/js/modules/org-structure/structure.js';
import { button, icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { choiceWindow } from '/js/modules/org-structure/windows.js';

const STATES = ['vacant', 'free', 'away', 'acting', 'external'];
// Key, label, width and the step at which the column leaves; org-structure-cells.css takes the same steps for a narrow place on a wide screen.
const COLUMNS = [
  ['name', 'person', '184px', 0], ['title', 'position', '', 480], ['unit', 'unit', '', 720], ['role', 'role', '130px', 1180], ['manager', 'manager', '130px', 900],
  ['share', 'share', '64px', 1280], ['state', 'state', '100px', 480],
];

const cell = (display, value) => ({ display, value });
const pill = (text, tone) => `<span class="os-pill is-${tone}">${escapeHtml(text)}</span>`;

/** What the table shows of a position or of a person without one. */
function rowsOf(app) {
  const s = app.structure;
  // The second line is for a phone, where the columns it repeats are gone.
  const who = (person, name, under, warn = false) => cell(`<span class="os-cell-person">${avatarHtml(person, person && app.photo(person.key))}<span class="os-cell-name"><span${warn ? ' class="is-warn"' : ''}>${escapeHtml(name)}</span><small>${escapeHtml(under)}</small></span></span>`, name);
  const positions = s.unitsInOrder().flatMap((id) => s.rows(id).map((r) => s.position(r.id)));
  const held = positions.map((p) => {
    const holder = s.holder(p.id);
    const manager = p.parentId ? s.holder(p.parentId)?.name ?? et('vacancy') : '';
    const away = holder && s.isAway(holder.key);
    const state = away ? [et('absence_word'), 'warn'] : !holder ? [et('vacancy'), 'none'] : holder.type !== 'permanent' ? [et(`assignment_${holder.type}`), 'info'] : null;
    const role = s.roles.get(p.roleId)?.name ?? '';
    const share = holder ? String(holder.share).replace('.', ',') : '';
    const unit = s.unit(p.unitId).name;
    return {
      id: p.id, kind: 'position', unitId: p.unitId, roleId: p.roleId,
      states: { vacant: !holder, away, acting: holder?.type === 'acting', external: Boolean(holder?.key.startsWith('external:')) },
      name: who(holder, holder?.name ?? et('vacancy'), away ? `${p.name}, ${state[0]}` : p.name, !holder), title: p.name, unit, role, manager, share, state: state ? cell(pill(...state), state[0]) : '',
      words: fold([holder?.name ?? et('vacancy'), p.name, unit, role, manager].join(' ')),
    };
  });
  const free = app.people().filter((p) => p.free).map((p) => ({
    id: p.key, kind: 'person', unitId: null, roleId: null, states: { free: true, away: s.isAway(p.key), external: p.key.startsWith('external:') },
    name: who(p, p.name, et('no_position')), title: cell(`<span class="is-dim">${escapeHtml(et('no_position'))}</span>`, ''), unit: '', role: '', manager: '', share: '', state: '', words: fold(p.name),
  }));
  return [...held, ...free];
}

export function listView(app, host) {
  const filter = { unit: null, role: null, state: null, ...app.listFilter };
  app.listFilter = null;
  let query = '';
  let marked = new Set();
  let drawn = null;

  host.innerHTML = `<div class="os-table"><tf-table variant="flush" sortable${app.isAdmin ? ' selectable="multi"' : ''} empty-message="${escapeAttr(et('list_empty'))}">${COLUMNS.map(([key, label, width, hide]) => (
    `<tf-column key="${key}" label="${escapeAttr(et(label))}" renderer="html" sortable${width ? ` width="${width}"` : ''}${hide ? ` hide-below="${hide}"` : ''}></tf-column>`)).join('')}</tf-table></div><footer class="os-foot"></footer>`;
  const table = host.querySelector('tf-table');
  table.rowActionsKey = (row) => row.id;
  table.rowActions = (row, _, current) => {
    const more = document.createElement('tf-button');
    for (const [name, value] of Object.entries({ variant: 'ghost', size: 'sm', icon: 'more', 'aria-label': et('more'), title: et('more') })) more.setAttribute(name, value);
    more.addEventListener('click', () => { const now = current(); openMenu(more, menuOf(now), now.name.value); });
    return more;
  };
  const bulk = app.isAdmin ? attachBulkBar(table, [
    { id: 'unit', label: et('bulk_unit'), icon: 'move', run: (rows, { anchor }) => many(rows, anchor, {
      title: 'many_move_title', icon: 'move', label: et('unit'), options: unitOptions(app.structure), submitLabel: et('move'),
      done: (count, unitId) => et('done.positions_moved', { count, unit: app.structure.unit(unitId).name }),
      build: (s, ids, unitId) => ids.filter((id) => s.position(id).unitId !== unitId).flatMap((id) => transferPosition(id, unitId)),
    }) },
    { id: 'role', label: et('many_role'), icon: 'tag', run: (rows, { anchor }) => many(rows, anchor, {
      title: 'many_role_title', icon: 'tag', label: et('role'), options: roleOptions(app.structure), submitLabel: et('change'),
      done: (count) => et('done.positions_role', { count }), build: (s, ids, roleId) => ids.flatMap((id) => updatePosition(s, id, { roleId: roleId || null })),
    }) },
  ]) : null;

  function many(rows, anchor, { title, ...rest }) {
    const ids = rows.filter((r) => r.kind === 'position').map((r) => r.id);
    if (!ids.length) {
      app.toast(et('bulk_no_positions'), 'warning');
      return;
    }
    choiceWindow(app, { ...rest, ids, title: et(title, { count: ids.length }), anchor, after: () => { marked = new Set(); bulk.clear(); } });
  }

  const menuOf = (row) => (row.kind === 'person' ? personMenu(app, row.id)
    : [{ label: et('show_on_chart'), icon: 'sitemap', run: () => app.show('position', row.id, { path: true }) }, ...positionMenu(app, row.id).filter((x) => x.label !== et('menu_managers'))]);

  const remember = () => { marked = new Set(table.rows.filter((r) => r._selected).map((r) => r.id)); };
  table.addEventListener('row-select', remember);
  table.addEventListener('select-all', remember);
  table.addEventListener('row-click', (e) => app.select({ kind: e.detail.row.kind, id: e.detail.row.id }));

  const passes = (row, units, words) => (!units || units.has(row.unitId)) && (!filter.role || row.roleId === filter.role)
    && (!filter.state || row.states[filter.state]) && words.every((w) => row.words.includes(w));

  function draw() {
    const s = app.structure;
    if (!s.unit(filter.unit)) filter.unit = null;
    const units = filter.unit ? new Set(s.subtree(filter.unit)) : null;
    const words = fold(query).split(/\s+/).filter(Boolean);
    const rows = rowsOf(app).filter((r) => passes(r, units, words)).map((r) => ({
      ...r, _selected: marked.has(r.id), _class: app.selection?.id === r.id ? 'is-open' : '',
    }));
    table.rows = rows;
    remember();
    bulk?.update();
    const positions = rows.filter((r) => r.kind === 'position');
    const free = rows.length - positions.length;
    host.querySelector('.os-foot').textContent = [
      et('positions_count', { count: positions.length }), et('vacancies_count', { count: positions.filter((r) => r.states.vacant).length }), free ? et('people_without_position', { count: free }) : '',
    ].filter(Boolean).join(', ');
  }

  const onSearch = (e) => {
    if (e.target.dataset?.role !== 'list-search') return;
    query = String(e.detail?.value ?? '');
    draw();
  };
  const tools = host.closest('.os-shell').querySelector('.os-tools');
  tools.addEventListener('search', onSearch);

  const chosen = {
    unit: () => app.structure.unit(filter.unit)?.name, role: () => app.structure.roles.get(filter.role)?.name, state: () => filter.state && et(`state_${filter.state}`),
  };
  const filterHtml = (key, sprite) => {
    const value = chosen[key]();
    return `<tf-button variant="outline" size="sm" class="os-filter${value ? ' is-on' : ''}" icon="${sprite}" data-act="list-filter" data-id="${key}"><span>${escapeHtml(value ? et('filter_is', { name: et(key), value }) : et(key))}</span>${icon('chevron-down')}</tf-button>`;
  };
  const choices = {
    unit: () => unitOptions(app.structure).map(([id, label]) => [id, label]),
    role: () => roleOptions(app.structure).slice(1),
    state: () => STATES.map((x) => [x, et(`state_${x}`)]),
  };

  return {
    tools: () => {
      // The search field stays the same element, with what is typed in it, while the filters are drawn anew.
      drawn = tools.querySelector('[data-role="list-search"]');
      return `<tf-searchbox class="os-search" data-role="list-search" debounce="120" placeholder="${escapeAttr(et('list_search'))}" aria-label="${escapeAttr(et('list_search'))}"></tf-searchbox>`
        + `<span class="os-filters">${filterHtml('unit', 'sitemap')}${filterHtml('role', 'tag')}${filterHtml('state', 'filter')}</span><span class="tf-toolbar-spacer"></span>`
        + `${button('export', et('export'), { variant: 'ghost', icon: 'download' })}${app.isAdmin ? button('list-add', et('position'), { variant: 'primary', icon: 'plus' }) : ''}`;
    },
    toolsDrawn: () => { if (drawn) tools.querySelector('[data-role="list-search"]').replaceWith(drawn); },
    draw,
    close: () => {
      tools.removeEventListener('search', onSearch);
      bulk?.destroy();
    },
    acts: {
      'list-add': (_, anchor) => app.act('new-position', filter.unit ?? '', anchor),
      'list-filter': (key, anchor) => {
        const set = (value) => {
          filter[key] = value;
          app.screen.redraw();
        };
        openMenu(anchor, [
          { label: et('filter_all'), checked: !filter[key], run: () => set(null) }, { separator: true },
          ...choices[key]().map(([value, label]) => ({ label, checked: filter[key] === value, run: () => set(value) })),
        ], et(key));
      },
    },
  };
}
