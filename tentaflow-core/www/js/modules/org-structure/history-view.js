// =============================================================================
// File: modules/org-structure/history-view.js
// Description: The planned changes and the days on which the structure changed.
//   What a plan changes, and what a day changed, is the difference of two
//   structures, told the same way as in the window that saves a draft.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { addDays, formatDay } from '/js/lib/date-format.js';
import '/js/components/tf-textarea.js';
import { diffStructures } from '/js/modules/org-structure/diff.js';
import { changesHtml, emptyHtml, section } from '/js/modules/org-structure/draft-windows.js';
import { formGrid } from '/js/modules/org-structure/form.js';
import {
  approveChangeSet, getChangeSet, listHistory, previewChangeSet, rejectChangeSet, submitChangeSet, withdrawChangeSet,
} from '/js/modules/org-structure/history-api.js';
import { dayTitle, entryTitle, planState, planStep, savedDays, stampText } from '/js/modules/org-structure/history-model.js';
import { restoreOps } from '/js/modules/org-structure/restore.js';
import { button, icon } from '/js/lib/workspace.js';
import { et, personHtml } from '/js/modules/org-structure/texts.js';
import { need, openForm } from '/js/modules/org-structure/windows.js';
import { writeErrorText } from '/js/modules/org-structure/write.js';

const PAGE = 100;
const TONE = { draft: 'none', pending: 'warn', applied: 'ok', rejected: 'bad', withdrawn: 'none' };

const statePill = (state) => `<span class="os-pill is-${TONE[state]}">${escapeHtml(et(`plan_${state}`))}</span>`;
const noteHtml = (tone, sprite, text) => `<div class="os-note is-${tone}">${icon(sprite)}<span>${escapeHtml(text)}</span></div>`;

export function historyView(app, host) {
  let entries = [];
  let total = 0;
  let chosen = null;
  let asked = 0;
  // Structures and previews read for the details; a write of any plan forgets them.
  const kept = new Map();

  host.innerHTML = '<div class="os-hist"><div class="os-hist-list"></div><div class="os-hist-card"></div></div>';
  const list = host.querySelector('.os-hist-list');
  const card = host.querySelector('.os-hist-card');

  const viewAt = (day) => app.send('orgStructureRequest', { at: day }).then((body) => app.structureFrom(body.view));

  function ask(key, read) {
    if (!kept.has(key)) kept.set(key, read().catch((err) => { kept.delete(key); throw err; }));
    return kept.get(key);
  }

  const groups = () => {
    const ahead = app.plans.filter((p) => p.state !== 'withdrawn' && (p.state !== 'applied' || p.effectiveDate > app.today));
    return {
      ahead: ahead.sort((a, b) => b.effectiveDate.localeCompare(a.effectiveDate)),
      days: savedDays(entries, app.today),
      withdrawn: app.plans.filter((p) => p.state === 'withdrawn').sort((a, b) => b.createdAtMs - a.createdAtMs),
    };
  };

  /** Reads the first page, or the next one with `more`. */
  async function read(more = false) {
    const answer = await listHistory({ to: app.today, offset: more ? entries.length : 0, limit: PAGE });
    entries = more ? [...entries, ...answer.entries] : answer.entries;
    total = answer.total;
  }

  // ---- the list -----------------------------------------------------------------------------------

  const itemHtml = (id, day, title, who, extra = '') => `<tf-button variant="ghost" class="os-hist-item${id === chosen ? ' is-on' : ''}" data-act="history-pick" data-id="${escapeAttr(id)}">`
    + `<time>${escapeHtml(formatDay(day))}</time><span class="oc-who"><b>${escapeHtml(title)}</b><small>${escapeHtml(who)}</small></span>${extra}</tf-button>`;

  const planItem = (p) => itemHtml(`plan:${p.id}`, p.effectiveDate, p.name, p.authorName ?? '', statePill(planState(p)));

  function paint() {
    const { ahead, days, withdrawn } = groups();
    if (!ahead.length && !days.length && !withdrawn.length) {
      list.replaceChildren();
      card.innerHTML = emptyHtml('history', et('history_empty'));
      return;
    }
    const known = [...ahead.map((p) => `plan:${p.id}`), ...days.map((d) => `day:${d.day}`), ...withdrawn.map((p) => `plan:${p.id}`)];
    if (!known.includes(chosen)) chosen = `plan:${ahead.find((p) => p.state === 'pending')?.id}`;
    if (!known.includes(chosen)) [chosen] = known;
    list.innerHTML = `${ahead.length ? `<h3 class="os-section">${escapeHtml(et('plans'))}</h3>${ahead.map(planItem).join('')}` : ''}`
      + `<div class="os-hist-today">${escapeHtml(et('today_line', { date: formatDay(app.today) }))}</div>`
      + `${days.length ? `<h3 class="os-section">${escapeHtml(et('saved_changes'))}</h3>` : ''}${days.map((d) => itemHtml(`day:${d.day}`, d.day, dayTitle(d.entries), d.authors.join(', '))).join('')}`
      + `${total > entries.length ? button('history-more', et('history_more'), { variant: 'ghost' }) : ''}`
      + `${withdrawn.length ? `<h3 class="os-section">${escapeHtml(et('withdrawn_plans'))}</h3>${withdrawn.map(planItem).join('')}` : ''}`;
    details();
  }

  // ---- the details ------------------------------------------------------------------------------------

  const propsHtml = (rows) => `<dl class="os-props">${rows.filter(Boolean).map(([k, v]) => `<dt>${escapeHtml(k)}</dt><dd>${v}</dd>`).join('')}</dl>`;

  const whoHtml = (userId, name) => `<span class="os-who">${personHtml(app, { key: `user:${userId}`, name: name || '-' }, '', { size: 'sm' })}</span>`;

  const logHtml = (rows) => (rows.length ? `${section('clock', et('course'))}<ul class="os-log">${rows.map((x) => `<li><time>${escapeHtml(stampText(x.at))}</time>${escapeHtml(x.text)}</li>`).join('')}</ul>` : '');

  async function details() {
    const mark = ++asked;
    const [kind, id] = [chosen.slice(0, chosen.indexOf(':')), chosen.slice(chosen.indexOf(':') + 1)];
    card.setAttribute('aria-busy', 'true');
    let html;
    try {
      html = kind === 'plan' ? await planHtml(id) : await dayHtml(id);
    } catch (err) {
      html = noteHtml('warn', 'alert', et('load_failed', { message: err.message || '' }));
    }
    if (mark !== asked || !host.isConnected) return;
    card.innerHTML = html;
    card.removeAttribute('aria-busy');
  }

  async function planHtml(id) {
    const plan = app.plans.find((p) => p.id === id);
    const state = planState(plan);
    const over = state === 'withdrawn';
    const own = plan.authorUserId === app.me;
    const pending = state === 'pending';
    const [shown, course] = await Promise.all([
      ask(`plan:${id}`, () => previewChangeSet(id)),
      ask('course', () => listHistory({ limit: 200 })).then((x) => x.entries.filter((e) => e.targetId === id), () => []),
    ]);
    const before = shown.live && app.structureFrom(shown.live);
    const after = shown.preview && app.structureFrom(shown.preview);
    const changes = before && after ? diffStructures(before, after, et) : [];
    const refused = shown.results.filter((r) => !r.ok);
    const mayApprove = pending && (!own || app.soleAdmin);
    const passed = plan.effectiveDate <= app.today && !over;
    return `<header><h2>${escapeHtml(plan.name)}</h2>${statePill(state)}</header>${propsHtml([
      [et('from_day'), escapeHtml(formatDay(plan.effectiveDate))],
      [et('author'), whoHtml(plan.authorUserId, plan.authorName)],
      plan.note && [et('plan_note'), escapeHtml(plan.note)],
      plan.approverName && [et(state === 'rejected' ? 'rejected_by' : 'approved_by'), whoHtml(plan.approverUserId, plan.approverName)],
      plan.rejectReason && [et('reject_reason'), escapeHtml(plan.rejectReason)],
    ])}${passed ? noteHtml('warn', 'alert', et('plan_day_passed')) : ''}${pending && own && !app.soleAdmin ? noteHtml('info', 'clock', et('plan_waits')) : ''}`
      + `${pending && own && app.soleAdmin ? noteHtml('info', 'info', et('plan_sole_admin')) : ''}`
      + `${refused.length && !over ? `<div class="os-note is-warn">${icon('alert')}<span>${escapeHtml(et('plan_does_not_fit', { count: refused.length }))}<ul class="os-list">${[...new Set(refused.map((r) => writeErrorText(r.error)))].map((x) => `<li>${escapeHtml(x)}</li>`).join('')}</ul></span></div>` : ''}`
      + `<div class="os-actions">${[
        mayApprove && button('plan-approve', et('approve'), { id, variant: 'primary', icon: 'check', disabled: Boolean(refused.length) || passed }),
        pending && !own && button('plan-reject', et('reject'), { id, icon: 'x' }),
        !over && after && button('plan-show', et('show_on_chart'), { id, icon: 'eye' }),
        (state === 'draft' || state === 'rejected') && button('plan-submit', et('send_for_approval'), { id, icon: 'send', disabled: Boolean(refused.length) || passed }),
        ['draft', 'rejected', 'pending'].includes(state) && button('plan-edit', et(state === 'draft' ? 'edit' : 'plan_correct'), { id, icon: 'edit' }),
        !over && !(pending && !own) && button('plan-withdraw', et(state === 'applied' ? 'plan_cancel' : 'plan_withdraw'), { id, variant: 'ghost', icon: state === 'applied' ? 'x' : 'undo' }),
      ].filter(Boolean).join('')}</div>`
      + `${over ? '' : `${section('diff', et('what_changes'), changes.length)}${changesHtml(changes)}`}`
      + `${after && !over ? `<div class="os-hint">${escapeHtml(et('warnings_after', { count: after.warnings().length }))}</div>` : ''}`
      + `${logHtml(course.toReversed().map((e) => ({ at: e.at, text: et('course_line', { person: e.actorName ?? '-', what: et(`course_${planStep(e)}`) }) })))}`;
  }

  async function dayHtml(day) {
    const x = savedDays(entries, app.today).find((d) => d.day === day);
    const [before, after] = await Promise.all([
      ask(`day:${addDays(day, -1)}`, () => viewAt(addDays(day, -1))), ask(`day:${day}`, () => (day === app.today ? Promise.resolve(app.liveStructure) : viewAt(day))),
    ]);
    const changes = diffStructures(before, after, et);
    const st = after.stats();
    const last = x.entries[0];
    return `<header><h2>${escapeHtml(dayTitle(x.entries))}</h2></header>${propsHtml([
      [et('from_day'), escapeHtml(formatDay(day))],
      [et('saved_by'), `${whoHtml(last.actorUserId, last.actorName)} ${escapeHtml(stampText(last.at))}`],
      [et('state_then'), escapeHtml(`${et('people_count', { count: st.people })}, ${et('units_count', { count: st.units })}`)],
    ])}<div class="os-actions">${button('day-show', et('show_on_chart'), { id: day, icon: 'eye' })}`
      + `${app.isAdmin && day !== app.today ? button('day-restore', et('restore'), { id: day, variant: 'ghost', icon: 'restore' }) : ''}</div>`
      + `${before.empty || !changes.length ? `<div class="os-hint">${escapeHtml(et(before.empty ? 'first_state' : 'day_backdated'))}</div>` : `${section('diff', et('changes'), changes.length)}${changesHtml(changes)}`}`
      + `${x.entries.length > 1 || !changes.length ? logHtml(x.entries.map((e) => ({ at: e.at, text: et('course_line', { person: e.actorName ?? '-', what: entryTitle(e) }) }))) : ''}`;
  }

  // ---- what can be done ------------------------------------------------------------------------------------

  /** Everything is read again after a plan changed: another plan may no longer fit the structure. */
  async function refresh(message) {
    kept.clear();
    if (message) app.toast(message, 'success');
    await read();
    await app.reload();
  }

  async function decide(call, message) {
    const answer = await call;
    if (!answer.ok) throw new Error(writeErrorText(answer.error));
    await refresh(message);
  }

  function rejectWindow(id, anchor) {
    const why = document.createElement('tf-textarea');
    why.setAttribute('rows', '3');
    openForm({
      title: et('reject_title'), icon: 'x', size: 'sm', anchor, submitLabel: et('reject_title'), submitVariant: 'danger',
      sections: [formGrid([[et('reject_reason'), why, et('reject_hint')]])],
      submit: async () => {
        need(why.value.trim(), 'reject_needed');
        await decide(rejectChangeSet(id, why.value.trim()), et('plan_was_rejected'));
      },
    });
  }

  async function restore(day) {
    const then = await viewAt(day);
    app.go('chart');
    await app.change(et('done.restored', { date: formatDay(day) }), (now) => restoreOps(now, then));
    app.screen.fit();
  }

  const fresh = () => {
    paint();
    read().then(paint, (err) => { if (!entries.length) list.innerHTML = noteHtml('warn', 'alert', et('load_failed', { message: err.message || '' })); });
  };

  return {
    tools: () => `<b class="os-tools-title">${escapeHtml(et('view_history'))}</b><span class="tf-toolbar-spacer"></span>${button('plan-new', et('plan_new'), { variant: 'primary', icon: 'plus' })}`,
    draw: fresh,
    acts: {
      'history-pick': (id) => { chosen = id; paint(); },
      'history-more': () => read(true).then(paint),
      'plan-new': async () => {
        await app.startEdit();
        app.go('chart');
        app.toast(et('plan_new_how'));
      },
      'plan-approve': (id) => decide(approveChangeSet(id), et('plan_was_approved', { date: formatDay(app.plans.find((p) => p.id === id).effectiveDate) })).catch((err) => app.toast(err.message, 'danger')),
      'plan-submit': (id) => decide(submitChangeSet(id), et('plan_sent')).catch((err) => app.toast(err.message, 'danger')),
      'plan-withdraw': (id) => decide(withdrawChangeSet(id), et('plan_was_withdrawn')).catch((err) => app.toast(err.message, 'danger')),
      'plan-reject': rejectWindow,
      'plan-show': (id) => app.showPlan(id),
      'plan-edit': async (id) => app.editPlan((await getChangeSet(id)).changeSet),
      'day-show': (day) => app.showDay(day),
      'day-restore': restore,
    },
  };
}
