// =============================================================================
// File: modules/org-structure/side.js
// Description: The left panel of the structure screen: the views, the people to
//   put on the chart while it is edited, the tree of units and the warnings.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-tree.js';
import '/js/components/tf-searchbox.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { unitColors } from '/js/components/org-chart/layout.js';
import { fold } from '/js/modules/org-structure/structure.js';
import { button, icon } from '/js/lib/workspace.js';
import { et, personHtml } from '/js/modules/org-structure/texts.js';

const PEOPLE = 8;

/** The views the panel lists. */
export const VIEWS = {
  chart: { icon: 'sitemap' }, list: { icon: 'users' }, covers: { icon: 'calendar' }, history: { icon: 'history', admin: true },
  roles: { icon: 'tag', admin: true }, types: { icon: 'layers', admin: true },
};
const MAIN = ['chart', 'list', 'covers', 'history'];
const DICTIONARIES = ['roles', 'types'];

export class SidePanel {
  constructor(app, host) {
    this.app = app;
    this.host = host;
    this.folded = new Set();
    host.innerHTML = `
      <header class="os-side-head">${icon('sitemap')}<div><b>${escapeHtml(et('title'))}</b><small data-role="stats"></small></div>
        ${button('side-toggle', et('panel_side'), { variant: 'ghost', icon: 'panel-left', only: 'icon' })}</header>
      <div class="os-side-scroll">
        <section><h3>${escapeHtml(et('views'))}</h3><div data-role="views"></div></section>
        <section data-role="people" hidden><h3>${escapeHtml(et('people'))}<em data-role="free"></em></h3>
          <tf-searchbox data-role="people-search" debounce="0" placeholder="${escapeAttr(et('people_search'))}" aria-label="${escapeAttr(et('people_search'))}"></tf-searchbox>
          <div data-role="people-list"></div></section>
        <section data-role="units" hidden><h3>${escapeHtml(et('units'))}</h3><tf-tree variant="compact"></tf-tree></section>
        <section data-role="dictionaries" hidden><h3>${escapeHtml(et('dictionaries'))}</h3><div data-role="dictionary-views"></div></section>
      </div>
      <footer data-role="footer" hidden></footer>`;
    this.tree = host.querySelector('tf-tree');
    this.tree.addEventListener('select', (e) => app.show('unit', e.detail.id));
    this.tree.addEventListener('expand', (e) => { this.folded.delete(e.detail.id); this.drawTree(); });
    this.tree.addEventListener('collapse', (e) => { this.folded.add(e.detail.id); this.drawTree(); });
    this.tree.addEventListener('menu', (e) => app.screen.cardMenu(e.detail.anchor.getBoundingClientRect(), 'unit', e.detail.id));
    host.addEventListener('change', (e) => { if (e.target.matches('tf-tabs')) app.act('view', String(e.detail?.value ?? '')); });
    host.addEventListener('search', (e) => { if (e.target.dataset.role === 'people-search') this.drawPeople(); });
    host.addEventListener('pointerdown', (e) => this.grab(e));
  }

  part(role) { return this.host.querySelector(`[data-role="${role}"]`); }

  /** A person is picked up from the list; on a phone only by the grip, the rest of the row scrolls the list. */
  grab(e) {
    const row = e.target.closest('[data-person]');
    if (!row || e.button !== 0 || e.target.closest('tf-button') || (e.pointerType === 'touch' && !e.target.closest('.os-grip'))) return;
    e.preventDefault();
    const { app } = this;
    const id = row.dataset.person;
    const name = app.personName(id);
    app.screen.chart().startDrag(e, { kind: 'person', id, name }, `${avatarHtml({ key: id, name }, app.photo(id), 'sm')}${escapeHtml(name)}`);
  }

  views(host, ids, counts) {
    const { app } = this;
    const shown = ids.filter((id) => app.isAdmin || !VIEWS[id].admin);
    const key = shown.join();
    if (host.drawn !== key) {
      host.innerHTML = `<tf-tabs orientation="vertical" variant="soft" value="" aria-label="${escapeAttr(et('views'))}">`
        + `${shown.map((id) => `<tf-tab id="${id}" icon="${VIEWS[id].icon}">${escapeHtml(et(`view_${id}`))}</tf-tab>`).join('')}</tf-tabs>`;
      host.drawn = key;
    }
    const tabs = host.firstElementChild;
    tabs.setAttribute('value', shown.includes(app.view) ? app.view : '');
    for (const [id, count] of Object.entries(counts)) {
      const tab = tabs.querySelector(`tf-tab[id="${id}"]`);
      if (!tab) continue;
      if (count) tab.setAttribute('count', String(count));
      else tab.removeAttribute('count');
      if (id === 'history') tab.setAttribute('count-tone', 'hot');
    }
  }

  draw() {
    const { app } = this;
    const s = app.structure;
    const st = s.stats();
    this.part('stats').textContent = `${et('people_count', { count: st.people })}, ${et('units_count', { count: st.units })}`;
    this.views(this.part('views'), MAIN, { list: st.positions, history: app.waiting });
    this.part('dictionaries').hidden = !app.isAdmin;
    if (app.isAdmin) this.views(this.part('dictionary-views'), DICTIONARIES, { roles: app.roles.length, types: s.unitTypes.length });
    this.part('people').hidden = !(app.options.edit && app.view === 'chart' && !s.empty);
    if (!this.part('people').hidden) this.drawPeople();
    this.part('units').hidden = s.empty;
    this.drawTree();
    this.part('footer').hidden = !app.isAdmin || s.empty;
    if (this.part('footer').hidden) return;
    const warnings = s.warnings().length;
    this.part('footer').innerHTML = `<tf-button variant="ghost" size="sm" icon="alert" data-act="warnings"><b>${escapeHtml(et('warnings'))}</b>${warnings ? `<em>${warnings}</em>` : ''}</tf-button>`;
  }

  drawTree() {
    const s = this.app.structure;
    const colors = unitColors(s);
    const node = (id) => {
      const u = s.unit(id);
      const dot = document.createElement('i');
      dot.className = 'os-dot';
      dot.style.background = colors.get(id);
      return {
        id, label: u.short || u.name, icon: dot, count: s.peopleIn(id).size, menu: true, children: u.childIds.map(node),
      };
    };
    this.tree.nodes = s.rootUnits.map(node);
    this.tree.expandedIds = [...s.units.keys()].filter((id) => !this.folded.has(id));
    this.mark();
  }

  mark() {
    const { selection, view } = this.app;
    this.tree.selectedId = view === 'chart' && selection?.kind === 'unit' ? selection.id : null;
  }

  /** Without a typed name the list holds people who have no position yet. */
  drawPeople() {
    const { app } = this;
    const words = fold(this.part('people-search').querySelector('input')?.value ?? '').split(/\s+/).filter(Boolean);
    const all = app.people();
    const found = (words.length ? all.filter((p) => words.every((w) => fold(p.name).includes(w))) : all.filter((p) => p.free))
      .sort((a, b) => Number(b.free) - Number(a.free) || a.name.localeCompare(b.name, I18n.getLanguage()));
    this.part('free').textContent = et('without_position', { count: all.filter((p) => p.free).length });
    const more = found.length - PEOPLE;
    const html = found.slice(0, PEOPLE).map((p) => (
      `<div class="os-person" data-person="${escapeAttr(p.key)}" title="${escapeAttr(et('drag_person'))}"><i class="os-grip">${icon('grip')}</i>${personHtml(app, p, p.note)}`
      + `${button('place-person', et('place_person', { person: p.name }), { id: p.key, icon: 'plus', variant: 'ghost', only: 'icon' })}</div>`
    )).join('') + (found.length && more <= 0 ? '' : `<div class="os-hint">${escapeHtml(more > 0 ? et('search_more', { count: more }) : et(words.length ? 'nobody_matches' : 'everybody_placed'))}</div>`);
    const list = this.part('people-list');
    if (list.drawn !== html) {
      list.innerHTML = html;
      list.drawn = html;
    }
  }
}
