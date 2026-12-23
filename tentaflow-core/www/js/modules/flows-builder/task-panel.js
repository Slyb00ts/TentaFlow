// ===== File: flows-builder/task-panel.js - the panel of a person's task: who gets it, what they see, what they fill in, by when =====
//
// Who approves what, and up to which amount, is set here and nowhere else (docs/BPMN_HUMAN_TASKS_PLAN.md). Every control
// carries `data-k`, every change replaces the settings of the task as one step of the history.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { button, icon } from '/js/lib/workspace.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { fold, formHtml, hint, link, note, row, section, select, textArea, textInput, toggle } from '/js/modules/flows-builder/panel.js';
import { fieldIdFor, fieldIcon, openFieldWindow } from '/js/modules/flows-builder/process-fields.js';
import { readAnswer } from '/js/modules/flows-builder/outcomes.js';
import { defaults, openSample, personHtml, taskErrorText, unitChoices, valueText } from '/js/modules/flows-builder/task-form.js';
import { changedCondition, conditionContext, formOf, optionNamer, ownFields, partHtml, sectionFields, stageAt } from '/js/modules/flows-builder/app-form.js';
import { DEFAULT_DUE, FIRST_LIMIT, kindOf, newRule, rulesOf, unitOf, workMapping } from '/js/modules/flows-builder/task-work.js';

const t = (key, params) => I18n.t(`human_task.${key}`, params);
const choices = (prefix, ids) => ids.map((id) => [id, t(`${prefix}_${id}`)]);
const RULES = ['UnitHead', 'RoleInUnit', 'StarterManager', 'Starter', 'PeopleField', 'Person'];
const TONES = ['Ok', 'Warn', 'Bad'];
const MODES = ['Required', 'Optional', 'RequiredWhen', 'ReadOnly'];
const ESCALATIONS = [0, 1, 2, 5];
const REMINDERS = [0, 1, 2, 3];
const ASK_DELAY_MS = 180;

export const WORK_TABS = ['who', 'sees', 'form', 'due'];
const withValue = (list, value) => (list.includes(value) ? list : [...list, value].sort((a, b) => a - b));
const when = (ms) => new Date(ms).toLocaleString(I18n.getLanguage(), { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });

/** The stage the record of the application enters with a step; nothing without an application. */
export function stageRow(canvas, nodeId) {
  const form = formOf(canvas.processModel, canvas.opts.processOptions.forms);
  const label = I18n.t('app_form.stage');
  return form && form.stages.length ? row(label, select('stage', [['', I18n.t('app_form.stage_same')], ...form.stages.map((stage) => [stage.id, stage.name])], stageAt(canvas.processModel, nodeId), label, { disabled: canvas.readOnly })) : '';
}

/** Why somebody gets the task, or why nobody does: the server names the reason, the words are here. */
export function traceHtml(trace, fields = [], people = null) {
  const named = ({ field_id: field, type_id: type, amount, up_to: limit, ...rest }) => ({ ...rest,
    field: fields.find((entry) => entry.id === field)?.name ?? field, type: people?.unitTypes.find((entry) => entry.typeId === type)?.name ?? type,
    amount: amount === undefined ? '' : Number(amount).toLocaleString(I18n.getLanguage()), limit: limit === undefined ? '' : Number(limit).toLocaleString(I18n.getLanguage()) });
  return `<ol class="fb-trace">${trace.map(({ ok, code, params }) => `<li class="${ok ? 'is-ok' : 'is-no'}">${icon(ok ? 'check' : 'close')}<span>${escapeHtml(t(`trace.${code}`, named(params ?? {})))}</span></li>`).join('')}</ol>`;
}

export class TaskPanel {
  /** `opts`: those of `FlowConfig`; `redraw()` draws the panel again and keeps the reader's place. */
  constructor(opts, redraw) {
    Object.assign(this, { opts, redraw, tab: 'who', answer: null, asked: 0, why: false, apart: new Set() });
    this.acts = {
      'task-add-step': () => this._change((work) => { const { steps } = work.who.amount; const last = steps.at(-2)?.upTo ?? 0; steps.splice(-1, 0, { upTo: last ? last * 2 : FIRST_LIMIT, rule: structuredClone(steps.at(-1).rule) }); }),
      'task-del-step': (_el, id) => this._change((work) => { work.who.amount.steps.splice(Number(id), 1); }),
      'task-field-menu': (el, id) => this._fieldMenu(el, Number(id)),
      'task-add-field': (el) => this._addField(el),
      'task-add-outcome': () => this._change((work) => { const label = t('outcome_new'); work.outcomes.push({ id: fieldIdFor(label, new Set(work.outcomes.map((entry) => entry.id))), label, tone: 'Warn', requiresNote: false }); }),
      'task-del-outcome': (_el, id) => this._dropOutcome(Number(id)),
      'task-show-form': () => this.opts.onShowForm(this.node.id),
      'task-sample': (el) => this._openSample(el),
      'task-sees-apart': (_el, id) => { this.apart.add(id); this.redraw(); },
      'task-sees-fields': () => this.opts.onShowFields(),
    };
  }

  get model() { return this.opts.getCanvas().processModel; }
  get fields() { return this.model.fields ?? []; }
  get form() { return formOf(this.model, this.opts.processOptions.forms); }
  get people() { return this.opts.processOptions.people; }
  get readOnly() { return this.opts.getCanvas().readOnly; }
  get work() { return this.node.config.work; }

  tabs() {
    const { form, sees, sections = [] } = this.work;
    const counts = { form: form.length, sees: sees.length + sections.length };
    return WORK_TABS.map((id) => ({ id, label: t(`tab_${id}`), count: counts[id] }));
  }

  html(node, tab, advanced) {
    this.node = node;
    this.tab = tab;
    if (this.answeredFor !== node.id) { this.answer = null; this.answeredFor = node.id; }
    this._ask();
    return { who: () => this._whoHtml(), sees: () => this._seesHtml(), form: () => this._formHtml() + advanced, due: () => this._dueHtml() }[tab]();
  }

  // ---- who -----------------------------------------------------------------------------------------------

  _ruleHtml(rule, key) {
    const { people, readOnly: disabled } = this;
    const [kind, settings] = kindOf(rule);
    const pick = (path, list, value, label) => select(`${key}.${path}`, list, value, label, { disabled });
    const ofKind = (kinds) => this.fields.filter((field) => kinds.includes(field.kind)).map((field) => [field.id, field.name]);
    const rows = [row(t('who'), pick('kind', choices('rule', RULES), kind, t('who')))];
    if (kind === 'RoleInUnit') rows.push(row(t('role'), pick('role', [['', t('choose_role')], ...(people?.roles ?? []).map((role) => [role.roleId, role.name])], settings.roleId, t('role'))));
    const unit = unitOf(rule);
    if (unit) {
      const [source, from] = kindOf(unit);
      rows.push(row(t('unit_source'), pick('source', choices('source', ['Fixed', 'Field', 'StarterUnit']), source, t('unit_source'))));
      if (source === 'Fixed') rows.push(row(t('unit'), pick('unit', [['', t('choose_unit')], ...unitChoices(people)], from.unitId, t('unit'))));
      if (source === 'Field') rows.push(row(t('field'), pick('unitField', [['', t('choose_field')], ...ofKind(['Unit'])], from.fieldId, t('field')), ofKind(['Unit']).length ? '' : t('no_unit_field')));
      if (source === 'StarterUnit') rows.push(row(t('level'), pick('level', [['', t('level_same')], ...(people?.unitTypes ?? []).map((type) => [type.typeId, t('level_up', { type: type.name })])], from.typeId ?? '', t('level'))));
    }
    if (kind === 'PeopleField') rows.push(row(t('field'), pick('field', [['', t('choose_field')], ...ofKind(['People'])], settings.fieldId, t('field')), ofKind(['People']).length ? '' : t('no_people_field')));
    if (kind === 'Person') rows.push(row(t('person'), pick('person', [['', t('choose_person')], ...(people?.users ?? []).map((user) => [user.userId, user.displayName])], settings.userId, t('person'))));
    return formHtml(rows) + (kind === 'Person' ? note(t('person_hint')) : '');
  }

  _whoHtml() {
    const { work, readOnly: disabled } = this;
    const { who } = work;
    const amounts = this.fields.filter((field) => ['Amount', 'Number'].includes(field.kind));
    const several = rulesOf(work).some((rule) => ['RoleInUnit', 'PeopleField'].includes(kindOf(rule)[0]));
    const money = (value) => Number(value).toLocaleString(I18n.getLanguage());
    const amountField = amounts.find((field) => field.id === who.amount?.fieldId);
    const unit = amountField ? amountField.unit || (amountField.kind === 'Amount' ? 'PLN' : '') : '';
    const steps = who.amount?.steps ?? [];
    const step = ({ upTo = null, rule }, index) => `<div class="fb-step${this.answer?.matchedStep === index ? ' is-on' : ''}"><div class="fb-step-head">${upTo === null
      ? `<b>${escapeHtml(index ? t('above', { amount: [money(steps[index - 1].upTo), unit].filter(Boolean).join(' ') }) : t('any_amount'))}</b>`
      : `<b>${escapeHtml(t('up_to'))}</b>${textInput(`who.limit.${index}`, upTo, t('limit'), { type: 'number', min: 1, disabled, suffix: unit })}`}<span class="tf-toolbar-spacer"></span>
      ${upTo !== null && !disabled ? button('task-del-step', t('step_remove'), { id: String(index), icon: 'trash', variant: 'ghost', only: 'icon' }) : ''}</div>${this._ruleHtml(rule, `rule.${index}`)}</div>`;
    return `${formHtml([row(t('task'), textInput('name', this.node.label, t('task'), { disabled })), stageRow(this.opts.getCanvas(), this.node.id)])}
      <div class="fb-gap">${toggle('who.split', !!who.amount, t('split'), { disabled })}</div>
      ${who.amount ? `${formHtml([row(t('amount_field'), select('who.amount', [['', t('choose_field')], ...amounts.map((field) => [field.id, field.name])], who.amount.fieldId, t('amount_field'), { disabled }), amounts.length ? '' : t('no_amount_field'))])}
        <div class="fb-steps">${steps.map(step).join('')}</div>${disabled ? '' : `<div class="os-actions">${button('task-add-step', t('step_add'), { icon: 'plus' })}</div>`}` : this._ruleHtml(who.rule, 'rule.one')}
      <div class="fb-gap">${several ? `${formHtml([row(t('many'), select('who.many', choices('many', ['First', 'Everyone', 'HeadAssigns']), who.many, t('many'), { disabled }), who.many === 'Everyone' ? t('many_everyone_hint') : '')])}` : ''}
      ${several && who.many === 'Everyone' && work.outcomes.length > 1 ? formHtml([row(t('agree'), select('who.agree', choices('agree', ['StrictestWins', 'Majority']), who.agree, t('agree'), { disabled }), t(`agree_${who.agree}_hint`))]) : ''}
      ${toggle('who.notStarter', who.notStarter, t('not_starter'), { disabled })}</div>
      <section class="fb-try" data-role="who-today">${this._todayHtml()}</section>`;
  }

  // ---- who gets it today ---------------------------------------------------------------------------------

  /** What the answer is worked out from: the data chosen in the editor over what a case starts with. */
  sample() {
    const set = this.opts.sample();
    const amount = this.work.who.amount;
    const start = { ...defaults(this.model) };
    // Without an amount no threshold answers, so the example stands at the first one until another is typed.
    if (amount?.fieldId && start[amount.fieldId] === undefined) start[amount.fieldId] = amount.steps[0].upTo ?? FIRST_LIMIT;
    return { starterUserId: set?.starterUserId ?? this.opts.starterUserId(), awayUserIds: set?.awayUserIds ?? [], variables: { ...start, ...(set?.variables ?? {}) } };
  }

  _sampleFields() {
    const { work } = this;
    const ids = new Set([work.who.amount?.fieldId, work.due?.basis?.BeforeField?.fieldId, ...rulesOf(work).flatMap((rule) => [kindOf(rule)[1].fieldId, unitOf(rule)?.Field?.fieldId])]);
    return this.fields.filter((field) => ids.has(field.id));
  }

  _openSample(anchor) {
    openSample({ fields: this._sampleFields(), people: this.people, sample: this.sample(), anchor, save: (sample) => { this.opts.setSample(sample); this.redraw(); } });
  }

  _ask() {
    const token = ++this.asked;
    clearTimeout(this.timer);
    this.timer = setTimeout(async () => {
      const { starterUserId, awayUserIds, variables } = this.sample();
      const { workCalendar = null, timerTimezone = null } = this.model;
      let answer;
      try {
        answer = await ApiBinary.one('processTaskPeoplePreviewRequest', { work: this.work, fields: this.fields, variables, starterUserId, awayUserIds, calendar: workCalendar, timezone: timerTimezone || null });
      } catch (error) { answer = { error: taskErrorText(error) }; }
      if (token !== this.asked) return;
      this.answer = answer;
      this._showAnswer();
    }, ASK_DELAY_MS);
  }

  stop() { this.asked += 1; clearTimeout(this.timer); }

  _showAnswer() {
    const { root } = this;
    const today = root?.querySelector('[data-role="who-today"]');
    if (today) today.innerHTML = this._todayHtml();
    const time = root?.querySelector('[data-role="time"]');
    if (time) time.innerHTML = this._timeHtml();
    root?.querySelectorAll('.fb-step').forEach((step, index) => step.classList.toggle('is-on', index === this.answer.matchedStep));
  }

  _todayHtml() {
    const { answer, work } = this;
    const sample = this.sample();
    const starter = this.people?.users.find((user) => user.userId === sample.starterUserId)?.displayName ?? t('nobody');
    const facts = [t('sample_by', { name: starter }), ...this._sampleFields().map((field) => `${field.name}: ${valueText(field, sample.variables[field.id], this.people) || t('sees_empty')}`),
      sample.awayUserIds.length ? t('sample_gone', { count: sample.awayUserIds.length }) : ''].filter(Boolean).join(', ');
    const head = `<div class="os-section">${icon('eye')}${escapeHtml(t('today'))}<span class="tf-toolbar-spacer"></span>${link('task-sample', t('sample_change'))}</div><div class="fb-case">${icon('briefcase')}<span>${escapeHtml(facts)}</span></div>`;
    if (!answer) return `${head}${hint(I18n.t('common.loading'))}`;
    if (answer.error) return `${head}${note(answer.error)}`;
    const { people, chooser, next, trace } = answer;
    const all = work.who.many === 'Everyone';
    const small = (person) => [person.position, person.coveringName && t('covers', { name: person.coveringName })].filter(Boolean).join(', ');
    const others = people.slice(1).map((person) => person.name).join(', ');
    const body = !people.length || (work.who.many === 'HeadAssigns' && !chooser) ? note(t('nobody_fits'))
      : `${people.slice(0, all ? 8 : 1).map((person) => personHtml(person.name, small(person))).join('')}
        ${all && people.length > 8 ? hint(t('and_more', { count: people.length - 8 })) : ''}
        ${chooser ? hint([t('chooser', { name: chooser.name }), others && t('chooser_others', { names: others })].filter(Boolean).join(' ')) : !all && others ? hint(t('others_too', { names: others })) : ''}
        ${all ? '' : `<div class="fb-next">${icon('arrow-right')}<span>${escapeHtml(t('when_away'))} <b>${escapeHtml(next?.name ?? t('nobody_queue'))}</b></span></div>`}`;
    return `${head}${body}${fold(t('why'), '', traceHtml(trace, this.fields, this.people), this.why).replace('data-fold', 'data-why')}`;
  }

  // ---- what the person sees ------------------------------------------------------------------------------

  _seesHtml() {
    const { work, readOnly: disabled } = this;
    const card = (key, on, label, sprite, small, extra = '') => `<div class="fb-see${on ? ' is-on' : ''}">${toggle(key, on, label, { disabled })}${extra}<small>${icon(sprite)}${escapeHtml(small)}</small></div>`;
    const single = (field) => card(`sees.field.${field.id}`, work.sees.includes(field.id), field.name, fieldIcon(field.kind), I18n.t(`bpmn.field_kind_${field.kind}`));
    const own = ownFields(this.model);
    const groups = Map.groupBy(own.filter((field) => field.group), (field) => field.group);
    const html = [...groups].map(([name, list]) => {
      const seen = list.filter((field) => work.sees.includes(field.id)).length;
      if (this.apart.has(name) || (seen && seen < list.length)) return `<div class="os-section">${escapeHtml(name)}</div>${list.map(single).join('')}`;
      return card(`sees.group.${name}`, !!seen, name, 'list', list.map((field) => field.name).join(', '), !disabled && list.length > 1 ? button('task-sees-apart', t('sees_apart', { name }), { id: name, icon: 'sliders', variant: 'ghost', only: 'icon' }) : '');
    }).join('');
    const loose = own.filter((field) => !field.group);
    const { form } = this;
    const context = form && conditionContext(this.opts.getCanvas().getData(), this.opts.processOptions.forms, disabled);
    const parts = (form?.sections ?? []).map((entry) => { const shown = work.sections?.find((candidate) => candidate.section === entry.id);
      return partHtml(`sees.section.${entry.id}`, { on: !!shown, name: entry.name, sprite: entry.icon, small: [sectionFields(form, entry.id), entry.comments ? I18n.t('app_form.comments_hint') : ''].filter(Boolean).join('. '), when: shown?.when ?? null, skip: this.node.id }, context); }).join('');
    return `${hint(t('sees_lead'))}${parts ? `<div class="fb-see-list">${parts}</div>${own.length ? section(I18n.t('app_form.own_fields'), 'list') : ''}` : ''}<div class="fb-see-list">${html}${groups.size && loose.length ? `<div class="os-section">${escapeHtml(t('sees_other'))}</div>` : ''}${loose.map(single).join('')}</div>
      ${form ? `<div class="os-actions">${button('task-show-form', I18n.t('bpmn.work_show_form'), { icon: 'eye' })}${button('whole-form', I18n.t('app_form.whole'), { icon: 'table' })}</div>` : ''}
      ${this.fields.length ? '' : `${note(t('sees_no_fields'), 'info')}${disabled ? '' : `<div class="os-actions">${button('task-sees-fields', t('sees_add_fields'), { icon: 'plus' })}</div>`}`}`;
  }

  // ---- what the person fills in --------------------------------------------------------------------------

  _formHtml() {
    const { work, readOnly: disabled } = this;
    const field = (id) => this.fields.find((entry) => entry.id === id);
    const optionName = optionNamer(this.model, this.opts.processOptions.forms);
    const answers = (id) => { const entry = field(id); return entry?.kind === 'YesNo' ? [['true', I18n.t('common.yes')], ['false', I18n.t('common.no')]] : (entry?.options ?? []).map((option) => [option, optionName(option)]); };
    const line = (entry, index) => {
      const spec = field(entry.fieldId);
      const name = spec?.name ?? t('field_gone');
      const said = entry.when ? `${entry.when.negate ? '!' : '='}${entry.when.equals}` : '';
      const options = answers(entry.when?.fieldId);
      const condition = entry.mode !== 'RequiredWhen' ? '' : `<div class="fb-cond">${select(`form.${index}.whenField`, [['', t('condition_field')], ...this.fields.filter((other) => ['Choice', 'YesNo'].includes(other.kind) && other.id !== entry.fieldId).map((other) => [other.id, other.name])], entry.when?.fieldId, t('condition_field'), { disabled })}
        ${select(`form.${index}.whenValue`, [['', t('condition_value')], ...options.map(([id, label]) => [`=${id}`, t('condition_is', { value: label })]), ...options.map(([id, label]) => [`!${id}`, t('condition_not', { value: label })])], entry.when?.equals ? said : '', t('condition_value'), { disabled })}</div>`;
      return `<div class="fb-field-row" data-row="${index}"><div class="fb-field-head">${disabled ? '' : `<span class="fb-grip" data-grip="${index}" aria-hidden="true">${icon('grip')}</span>`}<b title="${escapeAttr(name)}">${escapeHtml(name)}</b>${select(`form.${index}.mode`, choices('mode', MODES), entry.mode, t('mode', { name }), { disabled })}
        ${disabled ? '' : button('task-field-menu', t('field_actions', { name }), { id: String(index), icon: 'more', variant: 'ghost', only: 'icon', menu: true })}</div>${condition}</div>`;
    };
    const outcome = (entry, index) => `<div class="fb-out is-${entry.tone.toLowerCase()}"><i class="fb-dot"></i>${textInput(`out.${index}.label`, entry.label, t('outcome_label'), { disabled })}${select(`out.${index}.tone`, choices('tone', TONES), entry.tone, t('outcome_tone'), { disabled })}
      ${!disabled && work.outcomes.length > 1 ? button('task-del-outcome', t('outcome_remove', { name: entry.label }), { id: String(index), icon: 'trash', variant: 'ghost', only: 'icon' }) : ''}${toggle(`out.${index}.note`, entry.requiresNote, t('outcome_note'), { disabled })}</div>`;
    return `<div class="fb-over"><span class="os-label">${escapeHtml(t('instructions'))}</span>${textArea('instructions', work.instructions, t('instructions'), { rows: 2, disabled, placeholder: t('instructions_example') })}</div>
      ${section(t('fields'), 'list')}<div class="fb-field-rows">${work.form.map(line).join('') || hint(t('fields_none'))}</div>${disabled ? '' : `<div class="os-actions">${button('task-add-field', t('field_add'), { icon: 'plus', menu: true })}</div>`}
      ${section(t('outcomes'), 'check-circle')}<div class="fb-outs">${work.outcomes.map(outcome).join('')}</div>
      <div class="os-actions">${disabled ? '' : button('task-add-outcome', t('outcome_add'), { icon: 'plus' })}${button('task-show-form', I18n.t('bpmn.work_show_form'), { icon: 'eye' })}</div>`;
  }

  _fieldMenu(anchor, index) {
    const { form } = this.work;
    const move = (by) => this._change((work) => { work.form.splice(index + by, 0, work.form.splice(index, 1)[0]); });
    const field = this.fields.find((entry) => entry.id === form[index].fieldId);
    openMenu(anchor, [
      index > 0 && { label: t('field_up'), icon: 'arrow-up', run: () => move(-1) },
      index < form.length - 1 && { label: t('field_down'), icon: 'arrow-down', run: () => move(1) },
      field && !field.section && { label: I18n.t('bpmn.field_edit'), icon: 'edit', run: () => openFieldWindow(this.model, field, (saved) => { this._saveFields((list) => list.map((entry) => (entry.id === saved.id ? saved : entry))); this.redraw(); }, anchor) },
      { separator: true },
      { label: t('field_remove'), icon: 'trash', danger: true, run: () => this._change((work) => { work.form.splice(index, 1); }) },
    ]);
  }

  _addField(anchor) {
    const used = new Set(this.work.form.map((entry) => entry.fieldId));
    const add = (id) => this._change((work) => { work.form.push({ fieldId: id, mode: 'Required' }); });
    const free = this.fields.filter((field) => !used.has(field.id));
    const entry = (field) => ({ label: field.name, icon: fieldIcon(field.kind), run: () => add(field.id) });
    const parts = (this.form?.sections ?? []).map((part) => ({ label: part.name, icon: part.icon, items: free.filter((field) => field.section === part.id).map(entry) })).filter((part) => part.items.length);
    openMenu(anchor, [
      ...parts,
      parts.length > 0 && free.some((field) => !field.section) && { separator: true },
      ...free.filter((field) => !field.section).map(entry),
      free.length > 0 && { separator: true },
      { label: I18n.t('bpmn.field_new'), icon: 'plus', run: () => openFieldWindow(this.model, null, (saved) => { this._saveFields((list) => [...list, saved]); add(saved.id); }, anchor) },
    ]);
  }

  _saveFields(change) { this.opts.getCanvas().updateProcessFields(change(this.fields)); }

  /** The arrows that waited for the answer lose their condition; the list of problems then names them. */
  _dropOutcome(index) {
    const canvas = this.opts.getCanvas();
    const { id } = this.work.outcomes[index];
    const waiting = canvas.edges.filter((edge) => { const said = readAnswer(canvas, edge.condition); return said?.source.id === `task:${this.node.id}` && said.value === id; });
    this._change((work) => { work.outcomes.splice(index, 1); });
    for (const edge of waiting) this.opts.onEdgeChange(edge.id, { condition: null });
  }

  // ---- by when -------------------------------------------------------------------------------------------

  _dueHtml() {
    const { work: { due }, readOnly: disabled } = this;
    const [kind, basis] = due ? kindOf(due.basis) : ['None', {}];
    const dates = this.fields.filter((field) => field.kind === 'Date').map((field) => [field.id, field.name]);
    const pick = (key, list, value, label) => select(key, list, value, label, { disabled });
    const number = (key, value, label, min) => textInput(key, value, label, { type: 'number', min, disabled });
    const days = due?.remindDaysBefore ?? 0;
    const later = due?.escalateAfterDays ?? null;
    return `${formHtml([
      row(t('due'), pick('due.kind', choices('due', ['AfterStart', 'BeforeField', 'None']), kind, t('due'))),
      kind === 'AfterStart' && row(t('due_time'), `<span class="fb-inline">${number('due.amount', basis.amount, t('due_time'), 1)}${pick('due.unit', choices('due_unit', ['WorkingDays', 'WorkingHours']), basis.unit, t('due_unit'))}</span>`),
      kind === 'BeforeField' && row(t('due_date'), pick('due.field', [['', t('choose_field')], ...dates], basis.fieldId, t('due_date')), dates.length ? '' : t('no_date_field')),
      kind === 'BeforeField' && row(t('due_before'), `<span class="fb-inline">${number('due.days', basis.workingDays, t('due_before'), 0)}<span>${escapeHtml(t('due_unit_WorkingDays'))}</span></span>`),
      due && row(t('remind'), pick('due.remind', withValue(REMINDERS, days).map((count) => [count, count ? t('remind_before', { count }) : t('remind_never')]), days, t('remind'))),
      due && row(t('late'), pick('due.escalate', [['', t('late_nothing')], ...withValue(ESCALATIONS, later ?? 0).map((count) => [count, count ? t('late_after', { count }) : t('late_now')])], later ?? '', t('late'))),
      due && later !== null && row(t('late_to'), pick('due.to', choices('late_to', ['Manager', 'ProcessOwner']), due.escalateTo, t('late_to'))),
    ])}<section class="fb-try" data-role="time">${this._timeHtml()}</section>`;
  }

  _timeHtml() {
    const { answer, work: { due } } = this;
    const head = section(t('if_now'), 'clock');
    if (!due) return `${head}${hint(t('due_never'))}`;
    if (!answer) return `${head}${hint(I18n.t('common.loading'))}`;
    if (answer.error) return `${head}${note(answer.error)}`;
    const field = this.fields.find((entry) => entry.id === due.basis.BeforeField?.fieldId);
    if (!answer.dueAtMs) return `${head}${hint(field ? t('due_no_date', { field: field.name }) : t('problem_due_field'))}${field ? link('task-sample', t('sample_change')) : ''}`;
    const who = (answer.chooser ?? answer.people[0])?.name ?? t('nobody');
    const item = (sprite, title, at, name) => `<li>${icon(sprite)}<b>${escapeHtml(title)}</b><span>${escapeHtml(when(at))}</span><small>${escapeHtml(name)}</small></li>`;
    return `${head}<ul class="fb-time">${answer.remindAtMs ? item('bell', t('time_remind'), answer.remindAtMs, who) : ''}${item('clock', t('time_due'), answer.dueAtMs, who)}${answer.escalateAtMs ? item('arrow-up', t('time_late'), answer.escalateAtMs, answer.escalateTo?.name ?? t('late_nobody')) : ''}</ul>${hint(t(this.model.workCalendar ? 'time_calendar' : 'time_default'))}`;
  }

  // ---- changes -------------------------------------------------------------------------------------------

  _change(edit) {
    if (this.readOnly) return;
    const work = structuredClone(this.work);
    edit(work);
    this.opts.onConfigChange(this.node.id, { work, outputMapping: workMapping(work, this.node.config.outputMapping) });
    this.redraw();
  }

  /** One finished change of a control; `false` when the control is not one of the task. */
  set(key, value) {
    const [part, name, ...rest] = key.split('.');
    const tail = rest.join('.');
    if (!['who', 'rule', 'sees', 'instructions', 'form', 'out', 'due'].includes(part)) return false;
    this._change((work) => {
      if (part === 'instructions') work.instructions = value.trim();
      if (part === 'who') this._setWho(work, name, tail, value);
      if (part === 'rule') this._setRule(work, name, tail, value);
      if (part === 'sees') this._setSees(work, name, tail, value);
      if (part === 'form') this._setForm(work.form[Number(name)], tail, value);
      if (part === 'out') {
        const outcome = work.outcomes[Number(name)];
        if (tail === 'label') outcome.label = value.trim() || outcome.label;
        if (tail === 'tone') outcome.tone = value;
        if (tail === 'note') outcome.requiresNote = value;
      }
      if (part === 'due') this._setDue(work, name, value);
    });
    return true;
  }

  _setWho(work, name, tail, value) {
    const { who } = work;
    if (name === 'split') {
      // The rule in force stays the one for the highest amounts; below the first threshold the starter's manager decides.
      if (value) who.amount = { fieldId: this.fields.find((field) => field.kind === 'Amount')?.id ?? '', steps: [{ upTo: FIRST_LIMIT, rule: newRule('StarterManager') }, { upTo: null, rule: who.rule }] };
      else { who.rule = who.amount.steps.at(-1).rule; who.amount = null; }
    }
    if (name === 'amount') who.amount.fieldId = value;
    if (name === 'limit' && Number(value) > 0) who.amount.steps[Number(tail)].upTo = Number(value);
    if (name === 'many' || name === 'agree') who[name] = value;
    if (name === 'notStarter') who.notStarter = value;
  }

  _setRule(work, target, what, value) {
    const holder = target === 'one' ? work.who : work.who.amount.steps[Number(target)];
    const [kind, settings] = kindOf(holder.rule);
    if (what === 'kind') { holder.rule = newRule(value, settings.unit ?? undefined); return; }
    const next = { ...settings };
    if (what === 'role') next.roleId = value;
    if (what === 'field') next.fieldId = value;
    if (what === 'person') next.userId = value;
    if (what === 'source') next.unit = { Fixed: { Fixed: { unitId: '' } }, Field: { Field: { fieldId: '' } }, StarterUnit: { StarterUnit: { typeId: null } } }[value];
    if (what === 'unit') next.unit = { Fixed: { unitId: value } };
    if (what === 'unitField') next.unit = { Field: { fieldId: value } };
    if (what === 'level') next.unit = { StarterUnit: { typeId: value || null } };
    holder.rule = { [kind]: next };
  }

  _setSees(work, what, name, on) {
    if (what === 'section') { this._setSection(work, name, on); return; }
    const ids = what === 'field' ? [name] : this.fields.filter((field) => field.group === name).map((field) => field.id);
    const seen = new Set(work.sees.filter((id) => !ids.includes(id)));
    if (on) ids.forEach((id) => seen.add(id));
    work.sees = this.fields.map((field) => field.id).filter((id) => seen.has(id));
  }

  /** `name` = `<section>.<on|kind|source|answer>`; the sections stay in the order of the form. */
  _setSection(work, name, value) {
    const [id, what] = [name.slice(0, name.lastIndexOf('.')), name.slice(name.lastIndexOf('.') + 1)];
    const shown = new Map((work.sections ?? []).map((entry) => [entry.section, entry]));
    if (what === 'on') { if (value) shown.set(id, { section: id }); else shown.delete(id); } else {
      const when = changedCondition(shown.get(id).when ?? null, what, value);
      shown.set(id, { section: id, ...(when ? { when } : {}) });
    }
    work.sections = this.form.sections.map((entry) => shown.get(entry.id)).filter(Boolean);
  }

  _setForm(entry, what, value) {
    if (what === 'mode') { entry.mode = value; if (value === 'RequiredWhen') entry.when ??= { fieldId: '', equals: '', negate: false }; else delete entry.when; }
    if (what === 'whenField') entry.when = { fieldId: value, equals: '', negate: false };
    if (what === 'whenValue') Object.assign(entry.when, { equals: value.slice(1), negate: value.startsWith('!') });
  }

  _setDue(work, name, value) {
    if (name === 'kind') {
      const { basis: _basis, ...rest } = work.due ?? DEFAULT_DUE;
      work.due = value === 'None' ? null : { basis: value === 'AfterStart' ? structuredClone(DEFAULT_DUE.basis) : { BeforeField: { fieldId: this.fields.find((field) => field.kind === 'Date')?.id ?? '', workingDays: 2 } }, ...rest };
      return;
    }
    const { due } = work;
    const count = Math.trunc(Number(value));
    const whole = value !== '' && count >= 0;
    if (name === 'amount' && count > 0) due.basis.AfterStart.amount = count;
    if (name === 'unit') due.basis.AfterStart.unit = value;
    if (name === 'field') due.basis.BeforeField.fieldId = value;
    if (name === 'days' && whole) due.basis.BeforeField.workingDays = count;
    if (name === 'remind') due.remindDaysBefore = count;
    if (name === 'escalate') due.escalateAfterDays = value === '' ? null : count;
    if (name === 'to') due.escalateTo = value;
  }

  // ---- the order of the fields ---------------------------------------------------------------------------

  /** Listens on the panel once: fields change places by their handle, the reason stays open once opened. */
  bind(root) {
    this.root = root;
    root.addEventListener('toggle', (event) => { if (event.target.matches('[data-why]')) this.why = event.detail.open; });
    root.addEventListener('pointerdown', (event) => {
      const grip = event.target.closest('[data-grip]');
      if (!grip || this.readOnly) return;
      event.preventDefault();
      const from = Number(grip.dataset.grip);
      const rows = [...root.querySelectorAll('.fb-field-row')];
      let to = from;
      grip.setPointerCapture(event.pointerId);
      rows[from].classList.add('is-drag');
      const mark = () => rows.forEach((line, index) => { line.classList.toggle('is-before', index === to && to !== from && to !== from + 1); line.classList.toggle('is-after', to === rows.length && index === rows.length - 1 && from !== index); });
      const move = (at) => { const next = rows.findIndex((line) => { const box = line.getBoundingClientRect(); return at.clientY < box.top + box.height / 2; }); to = next < 0 ? rows.length : next; mark(); };
      const end = (stopped) => {
        grip.removeEventListener('pointermove', move);
        rows.forEach((line) => line.classList.remove('is-drag', 'is-before', 'is-after'));
        if (stopped.type === 'pointerup' && to !== from && to !== from + 1) this._change((work) => { const [entry] = work.form.splice(from, 1); work.form.splice(to > from ? to - 1 : to, 0, entry); });
      };
      grip.addEventListener('pointermove', move);
      grip.addEventListener('pointerup', end, { once: true });
      grip.addEventListener('pointercancel', end, { once: true });
    });
  }
}
