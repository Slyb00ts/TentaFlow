// ===== File: modules/project-service/list.js - the list of service reports: what ends first, or what waits for the customer =====

import { I18n } from '/js/i18n.js';
import { patchInner } from '/js/lib/patch.js';
import { openConfirmWindow } from '/js/lib/actions/index.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import { groupsOf, rowAction, rowTone, usedPercent } from './model.js';
import { categoryChip } from './parts.js';
import { stepLabel, openStepWindow } from './steps.js';
import { saveReports } from './csv.js';
import {
  T, capital, clockText, dayText, daysOffText, errorText, hoursText, isLate, isSameDay, numberWord, untilText, whenText,
} from './words.js';

const PAGE = 50;
/** The most rows the server lists at once. */
const MOST = 200;

const counted = (key, n) => T(`head.${key}`, { n, word: numberWord(n) });

/** What the person sees first: how many reports are late, end today or wait for them. */
export function headline(list) {
  if (!list.open) return T('head.none');
  if (list.customer && !list.contractor) {
    return list.myTurn ? capital(counted('mine', list.myTurn)) : T('head.mine_none');
  }
  if (list.late && list.endsToday) return capital(`${counted('late', list.late)}, ${counted('today_too', list.endsToday)}`);
  if (list.late) return capital(counted('late', list.late));
  return list.endsToday ? capital(counted('today', list.endsToday)) : T('head.quiet');
}

function subline(list) {
  if (list.customer && !list.contractor) {
    const rest = list.open > list.myTurn ? T(list.myTurn ? 'head.rest' : 'head.all_theirs') : '';
    return [rest, list.late ? capital(counted('late_too', list.late)) : ''].filter(Boolean).join(' ');
  }
  const off = list.daysOff.length ? T('hours.days_off', { days: daysOffText(list.daysOff) }) : '';
  return [hoursText(list.calendar), off].filter(Boolean).join(' ');
}

const quote = (info) => T('row.said', { who: info.lastNoteBy, text: info.lastNote });

/** The big words of a row and the line under them. */
function timeOf(info, side, nowMs) {
  const day = (ms) => whenText(ms, nowMs);
  if (info.state === 'closed') return [T('row.closed'), dayText(info.closedMs, nowMs)];
  switch (rowAction(info)) {
    case 'check': return [T('row.check'), T('row.ready_since', { when: day(info.finishedMs) })];
    case 'answer': return [T('row.answer'), T('row.asked', { when: day(info.lastNoteMs) })];
    case 'category': return [T('row.category'), T('row.arrived', { when: day(info.arrivedMs) })];
    default: break;
  }
  if (!info.clock) {
    const when = isSameDay(info.finishedMs, nowMs) ? T('today') : dayText(info.finishedMs, nowMs);
    return [T(info.outside ? 'row.outside' : 'row.repaired'), T(info.overruns ? 'row.after_time' : 'row.in_time', { when })];
  }
  const { target, dueMs } = info.clock;
  const until = untilText(dueMs, nowMs, { hour: false });
  return [clockText(info.clock, nowMs), T(`row.${isLate(info.clock, nowMs) ? 'was_due' : 'due'}_${target}`, { until })];
}

function saidOf(info, side) {
  if (info.state === 'closed') return info.overruns ? T('row.overruns', { n: info.overruns }) : T('row.no_overruns');
  const action = rowAction(info);
  if (action === 'check' || action === 'answer') return info.lastNote ? quote(info) : '';
  if (action === 'category') return T('row.watched_as_critical');
  if (info.state === 'check') return T('row.customer_checks');
  if (info.state === 'waiting') return T(side.customer && !side.contractor ? 'row.you_answer' : 'row.waits_answer');
  if (!info.category) return T('row.waits_category');
  return info.repairer ? T('row.repairs', { who: info.repairer }) : T('row.nobody');
}

function rowHtml(info, side, nowMs) {
  const [big, under] = timeOf(info, side, nowMs);
  const action = rowAction(info);
  const from = info.source === 'email' || info.source === 'phone' ? T('row.from', { who: info.reporter, source: T(`source.${info.source}_short`) }) : info.reporter;
  const label = { check: 'row.do_check', answer: 'row.do_answer' }[action];
  const button = action ? `<tf-button variant="${side.contractor ? 'secondary' : 'primary'}" size="sm" data-act="${action}" label="${escapeAttr(label ? T(label) : stepLabel(action, info, side))}"></tf-button>` : '';
  return `<li class="sr-row is-${rowTone(info, nowMs)}" id="sr-${escapeAttr(info.reportId)}" data-report="${escapeAttr(info.reportId)}">
    <div class="sr-left"><strong>${escapeHtml(big)}</strong><span>${escapeHtml(under)}</span>${info.clock && !['check', 'answer', 'category'].includes(action) ? `<i class="sr-used" style="--used:${usedPercent(info.clock)}%"></i>` : ''}</div>
    <div class="sr-what"><button type="button" class="sr-name">${escapeHtml(info.title)}</button><div class="sr-tags">${categoryChip(info.category)}<span>${escapeHtml(T('row.no', { no: info.reportNo }))}</span><span>${escapeHtml(from)}</span></div></div>
    <div class="sr-said">${escapeHtml(saidOf(info, side))}</div>
    <div class="sr-do">${button}</div></li>`;
}

function bodyHtml(view) {
  const { list } = view;
  if (!list.reports.length) {
    return view.search
      ? `<tf-empty-state icon="search" title="${escapeAttr(T('list.nothing_found'))}"></tf-empty-state>`
      : `<tf-empty-state icon="${view.closed ? 'inbox' : 'check'}" title="${escapeAttr(T(view.closed ? 'list.none_closed' : 'list.none_open'))}"></tf-empty-state>`;
  }
  const rows = (reports) => `<ul class="sr-list">${reports.map((info) => rowHtml(info, list, list.nowMs)).join('')}</ul>`;
  const groups = view.closed ? rows(list.reports) : groupsOf(list.reports, list, list.nowMs)
    .map(({ key, reports }) => `<section id="sr-group-${key}"><h3 class="sr-group is-${key}">${escapeHtml(T(`group.${key}`))}</h3>${rows(reports)}</section>`).join('');
  const more = list.total > list.reports.length && view.limit < MOST
    ? `<div class="sr-more"><tf-button variant="ghost" data-act="more" label="${escapeAttr(T('list.more'))}"></tf-button></div>` : '';
  return groups + more;
}

/** What keeps the module from working as meant: a copy of a project, or nobody to decide. */
function noticeHtml(list, ctx) {
  if (list.copy) {
    return `<tf-alert tone="warning" inline-actions message="${escapeAttr(T(list.owner ? 'copy.owner' : 'copy.other'))}">${list.owner ? `<tf-button slot="actions" variant="secondary" size="sm" data-act="watch">${escapeHtml(T('copy.take'))}</tf-button>` : ''}</tf-alert>`;
  }
  if (list.hasCustomer) return '';
  const members = ctx.canAddMembers;
  return `<tf-alert tone="warning" inline-actions message="${escapeAttr(T(members ? 'no_customer.owner' : 'no_customer.other'))}">${members ? `<tf-button slot="actions" variant="secondary" size="sm" data-act="members">${escapeHtml(T('no_customer.add'))}</tf-button>` : ''}</tf-alert>`;
}

const FRAME = () => `
  <div class="sr-top"><div class="sr-now"><h2 data-part="headline"></h2><p data-part="subline"></p></div>
    <tf-button variant="primary" icon="plus" data-act="new" data-part="new" hidden label="${escapeAttr(T('new.title'))}"></tf-button></div>
  <div data-part="notice"></div>
  <div class="sr-tools" data-part="tools">
    <tf-segmented size="md"></tf-segmented>
    <tf-searchbox debounce="250" placeholder="${escapeAttr(T('list.search'))}"></tf-searchbox><span class="sr-gap"></span>
    <tf-button variant="ghost" size="sm" icon="download" data-act="save" label="${escapeAttr(T('list.save'))}"></tf-button>
    <tf-button variant="ghost" size="sm" icon="settings" data-act="settings" label="${escapeAttr(T('settings.short'))}"></tf-button>
  </div>
  <div data-part="body"></div>`;

const firstHtml = (list) => `<tf-empty-state icon="inbox" title="${escapeAttr(T('first.title'))}" message="${escapeAttr(T('first.message'))}">
  ${list.canReport ? `<tf-button variant="primary" icon="plus" data-act="new" label="${escapeAttr(T('new.title'))}"></tf-button>` : ''}
  <tf-button variant="ghost" icon="settings" data-act="settings" label="${escapeAttr(T(list.owner ? 'first.settings_owner' : 'first.settings'))}"></tf-button></tf-empty-state>`;

export function openList(ctx, host) {
  const view = { closed: false, search: '', limit: PAGE, list: null, asked: 0, counted: '' };
  const part = (name) => host.querySelector(`[data-part="${name}"]`);
  const find = (reportId) => view.list.reports.find((info) => info.reportId === reportId);
  host.innerHTML = `<div class="sr-loading">${escapeHtml(I18n.t('project_studio.loading'))}</div>`;

  function draw() {
    const { list } = view;
    if (!list.open && !list.closed) {
      patchInner(host, noticeHtml(list, ctx) + firstHtml(list));
      return;
    }
    if (!part('body')) { host.innerHTML = FRAME(); view.counted = ''; }
    part('headline').textContent = headline(list);
    part('subline').textContent = subline(list);
    part('new').hidden = !list.canReport;
    patchInner(part('notice'), noticeHtml(list, ctx));
    if (view.counted !== `${list.open} ${list.closed}`) {
      view.counted = `${list.open} ${list.closed}`;
      host.querySelector('tf-segmented').setOptions([
        { value: 'open', label: T('list.open', { n: list.open }) },
        { value: 'closed', label: T('list.closed', { n: list.closed }) },
      ], view.closed ? 'closed' : 'open');
    }
    patchInner(part('body'), bodyHtml(view));
  }

  async function load() {
    const asked = ++view.asked;
    try {
      const list = await ctx.api.one('projectStudioServiceReportsListRequest', {
        projectId: ctx.projectId, closed: view.closed, search: view.search, limit: view.limit,
      });
      if (asked !== view.asked || !host.isConnected) return;
      view.list = list;
      ctx.met(list);
      draw();
    } catch (error) {
      if (asked !== view.asked || !host.isConnected) return;
      if (view.list) { toast(errorText(error), 'error'); return; }
      host.innerHTML = `<tf-alert tone="danger" message="${escapeAttr(errorText(error))}"></tf-alert>`;
    }
  }

  async function act(name, button) {
    const info = find(button.closest('[data-report]')?.dataset.report);
    switch (name) {
      case 'new': ctx.show('new'); break;
      case 'settings': ctx.show('settings'); break;
      case 'members': ctx.goMembers(); break;
      case 'more': view.limit = Math.min(MOST, view.limit + PAGE); await load(); break;
      case 'save': await saveReports(ctx, button); break;
      case 'watch':
        openConfirmWindow({
          kind: 'archive', title: T('copy.take'), subject: '', consequence: T('copy.consequence'), submitLabel: T('copy.submit'), anchor: button, errorMessage: errorText,
          onSubmit: async () => { await ctx.api.one('projectStudioServiceWatchTakeRequest', { projectId: ctx.projectId }); await load(); return { message: T('saved') }; },
        });
        break;
      case 'check':
      case 'answer': ctx.show('report', { reportId: info.reportId }); break;
      default: openStepWindow(ctx, info, name, button);
    }
  }

  host.addEventListener('click', (event) => {
    const button = event.target.closest('[data-act]');
    if (button && host.contains(button)) { act(button.dataset.act, button); return; }
    const row = event.target.closest('[data-report]');
    if (row) ctx.show('report', { reportId: row.dataset.report });
  });
  host.addEventListener('change', (event) => {
    if (!event.target.closest('tf-segmented')) return;
    view.closed = event.detail?.value === 'closed';
    view.limit = PAGE;
    load();
  });
  host.addEventListener('search', (event) => {
    view.search = String(event.detail?.value ?? '');
    view.limit = PAGE;
    load();
  });
  load();
  return { refresh: load };
}
