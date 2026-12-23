// =============================================================================
// File: modules/org-structure/panel.js
// Description: The details of the selected unit or position at the right of the
//   chart (from the bottom of a phone). Read by everybody; while the structure
//   is edited the same places are fields that write into the draft at once.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { formatDay } from '/js/lib/date-format.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-chip.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { positionLabel, shareText } from '/js/modules/org-structure/diff.js';
import {
  addFunctionalLine, moveUnit, setHead, setLine, transferPosition, updateAssignment, updatePosition, updateUnit,
} from '/js/modules/org-structure/edit-ops.js';
import {
  assignmentTypes, formGrid, managerOptions, parseShare, roleOptions, selectInput, textInput, toggleInput, typeOptions, unitOptions,
} from '/js/modules/org-structure/form.js';
import { rangeLabel, scopeLabel } from '/js/modules/org-structure/cover-actions.js';
import { lastDayOf } from '/js/modules/org-structure/cover-model.js';
import { button, icon } from '/js/lib/workspace.js';
import { et, personHtml } from '/js/modules/org-structure/texts.js';

const pill = (text, tone = '') => `<span class="os-pill${tone && ` is-${tone}`}">${escapeHtml(text)}</span>`;

export class DetailsPanel {
  constructor(app, host) {
    this.app = app;
    this.host = host;
    this.tab = 'details';
    // Absences and covers of the people shown, read when somebody asks.
    this.covers = new Map();
    this.chains = new Map();
    host.addEventListener('change', (e) => {
      if (!e.target.matches('.os-panel-tabs')) return;
      this.tab = String(e.detail?.value ?? 'details');
      this.drawBody();
    });
  }

  /** Forgets what was read about people; they are asked for again when shown. */
  forget() {
    this.covers.clear();
    this.chains.clear();
  }

  draw() {
    const { selection, structure: s } = this.app;
    if (!selection) {
      this.host.replaceChildren();
      this.shown = null;
      return;
    }
    const key = `${selection.kind}:${selection.id}`;
    const scroll = this.shown === key ? this.host.querySelector('.os-panel-body')?.scrollTop ?? 0 : 0;
    this.shown = key;
    this.view = { unit: () => this.unitView(s, selection.id), position: () => this.positionView(s, selection.id), person: () => this.personView(selection.id) }[selection.kind]();
    const { type, sprite, code, title, sub, tabs } = this.view;
    if (!tabs.some((x) => x.id === this.tab)) this.tab = 'details';
    this.host.innerHTML = `
      <div class="os-grip-bar" data-role="grip"></div>
      <header>
        <div class="os-panel-bar"><span class="os-panel-type">${icon(sprite)}${escapeHtml(type)}</span>${code ? `<code>${escapeHtml(code)}</code>` : ''}<span class="tf-toolbar-spacer"></span>
          ${button('panel-menu', et('more'), { variant: 'ghost', icon: 'more', only: 'icon' })}${button('panel-close', et('close'), { variant: 'ghost', icon: 'panel-right', only: 'icon' })}</div>
        <h2>${escapeHtml(title)}</h2>
        <div class="os-panel-sub">${sub}</div>
        ${tabs.length > 1 ? `<tf-tabs class="os-panel-tabs" variant="underline" value="${this.tab}">${tabs.map((x) => `<tf-tab id="${x.id}"${x.count ? ` count="${x.count}"` : ''}>${escapeHtml(x.label)}</tf-tab>`).join('')}</tf-tabs>` : ''}
      </header>
      <div class="os-panel-body"></div>`;
    this.drawBody();
    this.host.querySelector('.os-panel-body').scrollTop = scroll;
  }

  drawBody() {
    const body = this.host.querySelector('.os-panel-body');
    if (!body || !this.view) return;
    body.replaceChildren(...this.view.tabs.find((x) => x.id === this.tab).render().filter(Boolean).map((part) => {
      if (typeof part !== 'string') return part;
      const box = document.createElement('div');
      box.innerHTML = part;
      return box;
    }));
  }

  // ---- pieces ---------------------------------------------------------------------------------------

  properties(rows) {
    return `<dl class="os-props">${rows.filter(Boolean).map(([k, v]) => `<dt>${escapeHtml(k)}</dt><dd>${v}</dd>`).join('')}</dl>`;
  }

  unitLink(id) { return button('show-unit', this.app.structure.unit(id).name, { id, variant: 'link' }); }

  /** Picture and name of whoever holds a position, leading to it. */
  positionLink(id) {
    const s = this.app.structure;
    const holder = s.holder(id);
    return `<tf-button variant="ghost" size="sm" class="os-plink" data-act="show-position" data-id="${escapeAttr(id)}">${avatarHtml(holder, holder && this.app.photo(holder.key), 'sm')}<span>${escapeHtml(holder?.name ?? et('vacancy'))}</span></tf-button>`;
  }

  /** The line under a person's name: the address when it is known to the reader. */
  contact(key) {
    const email = this.app.emailOf(key);
    return email || et(key.startsWith('user:') ? 'has_account' : 'no_email');
  }

  positionRow(id) {
    const s = this.app.structure;
    return `<tf-button variant="ghost" class="os-prow" data-act="show-position" data-id="${escapeAttr(id)}">${personHtml(this.app, s.holder(id), s.position(id).name)}</tf-button>`;
  }

  change(build, name) { this.app.change(et('done.changed', { name }), build); }

  /** A name may not be empty; the field then takes the old one back. */
  nameField(value, label, write) {
    const input = textInput(value, {
      'aria-label': label,
      changed: (next) => {
        if (next) write(next);
        else {
          input.value = value;
          this.app.toast(et('name_needed'), 'warning');
        }
      },
    });
    return input;
  }

  // ---- unit -------------------------------------------------------------------------------------------

  unitView(s, id) {
    const u = s.unit(id);
    const type = s.types.get(u.typeId);
    const own = s.rows(id);
    return {
      type: type?.name ?? et('unit'), sprite: type?.icon || 'users', code: u.code, title: u.name,
      sub: escapeHtml(s.path(id).slice(0, -1).map((x) => x.name).join(' / ')),
      tabs: [
        { id: 'details', label: et('details'), render: () => (this.app.options.edit ? this.unitFields(s, u) : [this.unitFacts(s, u)]) },
        {
          id: 'people', label: et('people'), count: own.length,
          render: () => [
            own.length ? `<div class="os-rows">${own.map((r) => this.positionRow(r.id)).join('')}</div>` : `<div class="os-hint">${escapeHtml(et('no_positions'))}</div>`,
            this.app.options.edit ? button('new-position', et('add_position'), { id, icon: 'plus' }) : '',
          ],
        },
      ],
    };
  }

  unitFacts(s, u) {
    const vacancies = s.vacanciesIn(u.id).length;
    return this.properties([
      [et('head'), u.headId ? this.positionLink(u.headId) : `<span class="os-warn">${escapeHtml(et('no_head'))}</span>`],
      u.deputyIds.length && [et('deputies'), u.deputyIds.map((id) => this.positionLink(id)).join('')],
      [et('people'), escapeHtml(`${s.peopleIn(u.id).size}${vacancies ? `, ${et('vacancies_count', { count: vacancies })}` : ''}`)],
      u.parentId && [et('under_short'), this.unitLink(u.parentId)],
      u.childIds.length && [et('units'), u.childIds.map((id) => this.unitLink(id)).join('')],
    ]);
  }

  unitFields(s, u) {
    const own = u.positionIds.map((id) => [id, `${s.holder(id)?.name ?? et('vacancy')} · ${s.position(id).name}`]);
    const patch = (fields) => this.change((now) => updateUnit(now, u.id, fields), fields.name ?? u.name);
    return [
      formGrid([
        [et('name'), this.nameField(u.name, et('name'), (name) => patch({ name }))],
        [et('short_name'), textInput(u.short, { placeholder: et('short_name_use'), changed: (shortName) => patch({ shortName }) })],
        [et('type'), selectInput([...(u.typeId ? [] : [['', et('none')]]), ...typeOptions(s)], u.typeId, (typeId) => patch({ typeId }))],
        [et('under_short'), selectInput([['', et('top_level')], ...unitOptions(s, new Set(s.subtree(u.id)))], u.parentId, (parentId) => this.change(() => moveUnit(u.id, parentId), u.name))],
        [et('head'), selectInput([['', et('no_head')], ...own], u.headId, (id) => this.change((now) => setHead(now, u.id, id), u.name))],
        [et('deputies'), Object.assign(document.createElement('span'), { textContent: u.deputyIds.map((id) => s.holder(id)?.name ?? et('vacancy')).join(', ') || et('none') })],
      ], { panel: true }),
      `<div class="os-actions">${button('edit-unit', et('unit_more_fields'), { id: u.id, icon: 'sliders' })}${button('new-position', et('position'), { id: u.id, icon: 'plus' })}`
        + `${button('add-child', et('unit'), { id: u.id, icon: 'plus' })}${button('remove-unit', et('remove'), { id: u.id, icon: 'trash', variant: 'ghost' })}</div>`,
    ];
  }

  // ---- a person without a position ------------------------------------------------------------------------

  personView(key) {
    const { app } = this;
    const person = { key, name: app.personName(key) };
    const account = key.startsWith('user:');
    return {
      type: et('person'), sprite: 'user', title: person.name, sub: escapeHtml(et('no_position')),
      tabs: [{
        id: 'details', label: et('details'),
        render: () => [
          `<div class="os-face">${personHtml(app, person, this.contact(person.key), { size: 'xl' })}</div>`,
          `<div class="os-hint">${escapeHtml(et('no_position_note'))}</div>`,
          app.isAdmin ? `<div class="os-actions">${button('place-person', et('place_on'), { id: key, icon: 'user-plus', variant: 'primary' })}</div>` : '',
          account ? this.coverHtml(person) : '',
        ],
      }],
    };
  }

  // ---- position -----------------------------------------------------------------------------------------

  positionView(s, id) {
    const { app } = this;
    const p = s.position(id);
    const holder = s.holder(id);
    const unit = s.unit(p.unitId);
    const marks = [
      holder && s.isAway(holder.key) ? pill(et(app.day === app.today || app.editing ? 'away_today' : 'away'), 'warn') : '',
      holder?.type === 'acting' ? pill(et('acting_short'), 'info') : '',
      holder?.key.startsWith('external:') ? pill(et('external_word')) : '',
    ].join('');
    return {
      type: et(holder ? 'person' : 'vacancy_title'), sprite: holder ? 'user' : 'user-plus', title: holder?.name ?? p.name,
      sub: `<span>${escapeHtml(`${p.name}, ${unit.name}`)}</span>${marks}`,
      tabs: [
        { id: 'details', label: et('details'), render: () => this.positionDetails(s, p, holder) },
        ...(p.reportIds.length ? [{
          id: 'reports', label: et('reports'), count: p.reportIds.length, render: () => [`<div class="os-rows">${p.reportIds.map((x) => this.positionRow(x)).join('')}</div>`],
        }] : []),
        ...(p.parentId ? [{ id: 'managers', label: et('managers'), render: () => [this.managersHtml(s, id)] }] : []),
      ],
    };
  }

  positionDetails(s, p, holder) {
    const { app } = this;
    const account = holder?.key.startsWith('user:');
    const photo = holder && (app.isAdmin || s.isMe(holder.key));
    const face = holder ? `<div class="os-face">${personHtml(app, holder, this.contact(holder.key), { size: 'xl' })}`
      + `${photo ? button('photo', et(app.photos.has(holder.key) ? 'photo_change' : 'photo_add'), { id: holder.key, icon: 'image', variant: 'ghost', only: 'icon' }) : ''}</div>` : '';
    return [
      face,
      ...(app.options.edit ? this.positionFields(s, p, holder) : [this.positionFacts(s, p, holder)]),
      account && !app.options.edit ? this.coverHtml(holder) : '',
    ];
  }

  positionFacts(s, p, holder) {
    const { app } = this;
    const others = holder ? s.person(holder.key).assignments.filter((a) => a.positionId !== p.id) : [];
    return this.properties([
      [et('position'), escapeHtml(p.name)],
      [et('role'), escapeHtml(s.roles.get(p.roleId)?.name ?? et('none'))],
      [et('unit'), this.unitLink(p.unitId)],
      [et('manager'), p.parentId ? this.positionLink(p.parentId) : escapeHtml(et(p.staff ? 'outside_line' : 'none'))],
      p.functionalIds.length && [et('works_with'), p.functionalIds.map((id) => this.positionLink(id)).join('')],
      holder && (holder.type !== 'permanent' || holder.share !== 1)
        && [et('contract'), escapeHtml(`${et(`assignment_${holder.type}`)}, ${shareText(holder.share, et)}`)],
      others.length && [et('also'), others.map((a) => button('show-position', `${s.position(a.positionId).name}, ${s.unit(s.position(a.positionId).unitId).name}`, { id: a.positionId, variant: 'link' })).join('')],
      holder?.to && [et('until'), escapeHtml(formatDay(lastDayOf(holder.to)))],
      app.departureOf(holder?.key) && [et('departure_word'), escapeHtml(et('last_day_is', { date: formatDay(lastDayOf(app.departureOf(holder.key).date)) }))],
    ]);
  }

  positionFields(s, p, holder) {
    const { app } = this;
    const label = positionLabel(s, p.id, et);
    const patch = (fields) => this.change((now) => updatePosition(now, p.id, fields), label);
    const assignment = (fields) => this.change((now) => updateAssignment(now.holder(p.id), fields), label);
    const below = new Set([p.id, ...s.below(p.id)]);
    const person = document.createElement('div');
    person.className = 'os-actions';
    person.innerHTML = button('assign', et(holder ? 'person_change' : 'person_assign'), { id: p.id, icon: 'user-plus' }) + (holder ? button('free-position', et('person_free_short'), { id: p.id, variant: 'ghost' }) : '');
    const lines = document.createElement('div');
    lines.className = 'os-lines';
    lines.innerHTML = p.functionalIds.map((id) => `<tf-chip removable data-line="${escapeAttr(id)}">${escapeHtml(s.holder(id)?.name ?? s.position(id).name)}</tf-chip>`).join('');
    // The chip does not let the event bubble.
    lines.addEventListener('remove', (e) => app.act('end-line', p.id, null, { target: e.target.dataset.line }), true);
    lines.append(selectInput([['', et('functional_add')], ...managerOptions(s, new Set([p.id, ...p.functionalIds]))], '', (id) => id && this.change(() => addFunctionalLine(p.id, id), label)));
    const many = holder && s.person(holder.key).assignments.length > 1;
    const share = holder && textInput(holder.share, {
      type: 'number', min: 0.05, max: 1, step: 0.05,
      changed: (text) => {
        const next = parseShare(text);
        if (next) assignment({ share: next });
        else {
          share.value = String(holder.share);
          app.toast(et('share_range'), 'warning');
        }
      },
    });
    return [
      formGrid([
        [et('person'), person],
        [et('position'), this.nameField(p.name, et('position'), (name) => patch({ name }))],
        [et('role'), selectInput(roleOptions(s), p.roleId, (roleId) => patch({ roleId }))],
        [et('unit'), selectInput(unitOptions(s), p.unitId, (unitId) => this.change(() => transferPosition(p.id, unitId), label))],
        [et('reports_to'), selectInput([['', et('place_head')], ...managerOptions(s, below)], p.parentIsDefault ? '' : p.parentId, (id) => this.change(() => setLine(p.id, id), label))],
        holder && [et('assignment_kind'), selectInput(assignmentTypes(), holder.type, (assignmentType) => assignment({ assignmentType }))],
        holder && [et('job_share'), share],
        many && [et('main_word'), toggleInput(holder.primary, et(holder.primary ? 'yes' : 'no'), () => app.act('main-position', p.id))],
        [et('works_with'), lines, et('functional_hint')],
      ], { panel: true }),
      `<div class="os-actions">${button('edit-position', et('position_all_fields'), { id: p.id, icon: 'sliders' })}${button('close-position', et('position_close'), { id: p.id, icon: 'trash', variant: 'ghost' })}</div>`,
    ];
  }

  // ---- what the server knows about people --------------------------------------------------------------------

  /** An answer kept until the structure is read again; the panel is drawn anew once it has come. */
  ask(kept, key, kind, payload) {
    if (!kept.has(key)) {
      kept.set(key, null);
      this.app.send(kind, payload).then((body) => { kept.set(key, body); }, () => { kept.set(key, { failed: true }); })
        .then(() => { if (this.host.querySelector('[data-waiting]')) this.drawBody(); });
    }
    return kept.get(key);
  }

  managersHtml(s, id) {
    const { app } = this;
    const holder = s.holder(id);
    const chain = holder?.key.startsWith('user:') && !app.past && !app.preview && !app.editing
      ? this.ask(this.chains, holder.key, 'orgEscalationChainRequest', { userId: holder.key.slice(5), scope: 'approvals' }) : null;
    // Who answers instead of a manager who is away or missing is the server's answer, as in every escalation.
    const standIn = (positionId) => {
      const step = (chain?.steps ?? []).find((x) => x.positionId === positionId && x.via !== 'holder');
      return step ? et('stands_in', { person: step.displayName }) : et('goes_higher');
    };
    const waiting = holder && chain === null && this.chains.has(holder.key) ? ' data-waiting' : '';
    return `<ol class="os-chain"${waiting}>${s.above(id).map((x) => {
      const who = s.holder(x);
      const gone = !who || s.isAway(who.key);
      return `<li>${this.positionRow(x)}${gone ? `<div class="os-sub">${escapeHtml(`${et(who ? 'away' : 'vacancy')}${chain?.steps ? `, ${standIn(x)}` : ''}`)}</div>` : ''}</li>`;
    }).join('')}</ol>`;
  }

  coverHtml(holder) {
    const { app } = this;
    const userId = holder.key.slice(5);
    const cover = this.ask(this.covers, holder.key, 'orgCoverRequest', { userId });
    const own = app.structure.isMe(holder.key);
    const may = own || app.isAdmin;
    let list = `<div class="os-hint"${cover ? '' : ' data-waiting'}>${escapeHtml(et(app.structure.isAway(holder.key) ? 'person_away' : 'person_available'))}</div>`;
    if (cover && !cover.failed && (may || cover.absences?.length)) {
      const rows = [
        ...(cover.absences ?? []).map((x) => `<div class="os-prow is-flat">${icon('calendar')}<span class="oc-who"><b>${escapeHtml(rangeLabel(x))}</b><small>${escapeHtml(et('absence_word'))}</small></span></div>`),
        ...(cover.coveredBy ?? []).map((x) => `<div class="os-prow is-flat">${personHtml(app, { key: `user:${x.deputyUserId}`, name: x.deputyName }, et('covers_scope', { scope: scopeLabel(x.scope), range: rangeLabel(x) }))}</div>`),
      ];
      list = rows.join('') || `<div class="os-hint">${escapeHtml(et('nothing_entered'))}</div>`;
    }
    const actions = may ? `<div class="os-actions">${button('add-absence', et('absence'), { id: holder.key, icon: 'plus' })}${button('add-cover', et('cover'), { id: holder.key, icon: 'plus' })}`
      + `${app.isAdmin && !app.departureOf(holder.key) ? button('departure', et('departure'), { id: holder.key, variant: 'ghost' }) : ''}</div>` : '';
    return `<h3 class="os-section">${icon('calendar')}${escapeHtml(et('absence_and_cover'))}</h3>${list}${actions}`;
  }
}
