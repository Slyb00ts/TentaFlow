// ===== File: modules/project-service/report.js - the page of one service report: the next step, the way so far, talk and history =====

import { I18n } from '/js/i18n.js';
import { patchInner } from '/js/lib/patch.js';
import { openActionMenu } from '/js/lib/actions/index.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-textarea.js';
import { lacksWorkaround, lastEntry, mainSteps, menuSteps, trackOf } from './model.js';
import { categoryChip, icon } from './parts.js';
import { openStepWindow, stepIcon, stepLabel } from './steps.js';
import {
  T, capital, clockText, dayText, errorText, exactText, hourText, isLate, isSameDay, startedUnits, untilText, whenText,
} from './words.js';

const quoted = (entry) => (entry ? T('hero.writes', { who: entry.author, text: entry.text }) : '');

/** What happens now: whose move it is, how much time there is and what to do. */
export function heroOf(report, side, nowMs) {
  const { info } = report;
  const theirs = side.customer && !side.contractor;
  if (info.state === 'closed') {
    const text = !info.finishedMs ? quoted(lastEntry(report, ['withdraw']))
      : info.outside ? T('hero.closed_outside', { element: report.element })
        : T(report.overruns.length ? 'hero.closed_late' : 'hero.closed_in_time');
    return { tone: 'done', small: T('hero.closed'), big: T('hero.closed_on', { day: dayText(info.closedMs, nowMs) }), text };
  }
  if (info.state === 'check') {
    const entry = lastEntry(report, ['repair', 'outside']);
    if (!side.customer) {
      return { tone: 'done', small: T('hero.customer_checks'), big: T(info.outside ? 'hero.outside_told' : 'hero.repaired'), text: T('hero.since', { when: whenText(info.finishedMs, nowMs) }) };
    }
    const since = T('hero.ready_since', { when: isSameDay(info.finishedMs, nowMs) ? hourText(info.finishedMs) : whenText(info.finishedMs, nowMs) });
    return info.outside
      ? { tone: 'ask', small: T('hero.your_turn'), big: T('hero.outside', { element: report.element }), text: T('hero.outside_text') }
      : { tone: 'ask', small: T('hero.your_turn'), big: T('hero.check'), text: `${since} ${quoted(entry)}` };
  }
  if (info.state === 'waiting' && side.customer) {
    return { tone: 'ask', small: T('hero.your_turn'), big: T('hero.answer'), text: quoted(lastEntry(report, ['wait'])) };
  }
  if (theirs && !info.category && info.steps.includes('category')) {
    return { tone: 'ask', small: T('hero.your_turn'), big: T('hero.category'), text: T('hero.category_text') };
  }
  const { target, dueMs } = info.clock;
  const late = isLate(info.clock, nowMs);
  const big = late ? capital(clockText(info.clock, nowMs)) : capital(T(`hero.left_${target}`, { left: clockText(info.clock, nowMs) }));
  const until = late
    ? T(`hero.was_due_${target}`, { when: whenText(dueMs, nowMs) })
    : `${capital(untilText(dueMs, nowMs))}.`;
  if (theirs) {
    const who = info.repairer ? T('hero.repairs', { who: info.repairer }) : T('hero.nobody');
    return { tone: late ? 'late' : 'ok', small: T('hero.with_contractor'), big, text: `${until} ${who}` };
  }
  const waits = info.state === 'waiting';
  const next = !side.contractor ? '' : T(waits ? 'hero.waiting_text' : target === 'reaction' ? 'hero.start_text' : 'hero.repair_text');
  const small = waits ? 'hero.waiting' : side.contractor ? 'hero.your_turn' : 'hero.with_contractor';
  return { tone: late ? 'late' : 'ok', small: T(small), big, text: `${until} ${next}`.trim() };
}

function heroHtml(report, side, nowMs) {
  const hero = heroOf(report, side, nowMs);
  const main = mainSteps(report.info);
  const buttons = main.map((step, at) => `<tf-button size="lg" variant="${at || report.info.state === 'waiting' && !side.customer ? 'secondary' : 'primary'}" icon="${at ? '' : stepIcon(step)}" data-step="${step}" label="${escapeAttr(stepLabel(step, report.info, side))}"></tf-button>`);
  if (menuSteps(report.info).length) {
    buttons.push(`<tf-button variant="ghost" icon="chevron-down" data-act="more" aria-haspopup="menu" label="${escapeAttr(T(main.length ? 'hero.other_step' : 'hero.steps'))}"></tf-button>`);
  }
  return `<section class="sr-hero is-${hero.tone}"><div class="sr-next"><div><small>${escapeHtml(hero.small)}</small><strong>${escapeHtml(hero.big)}</strong><p>${escapeHtml(hero.text)}</p></div>
    <div class="sr-buttons">${buttons.join('')}</div></div>${trackHtml(report, side, nowMs)}</section>`;
}

function stopNote(stop, side, nowMs) {
  if (stop.key === 'closed' && stop.note) return T('track.withdrawn');
  if (stop.note) return T(`track.${stop.note}`);
  if (stop.state === 'ask') {
    if (!stop.inTime) return T('track.late');
    return T(side.customer ? 'track.in_time_if_you' : 'track.in_time_if_customer');
  }
  if (stop.inTime !== undefined) return T(stop.inTime ? 'track.in_time' : 'track.after_time', { until: untilText(stop.dueMs, nowMs) });
  if (stop.movedFromMs) return T('track.moved', { until: untilText(stop.movedFromMs, nowMs, { hour: false }) });
  return stop.dueMs && stop.dueMs < nowMs ? T('track.passed') : '';
}

function trackHtml(report, side, nowMs) {
  return `<ol class="sr-track">${trackOf(report, nowMs).map((stop) => `<li class="is-${stop.state}${stop.inTime === false ? ' is-late' : ''}">
    <i>${stop.state === 'done' ? icon('check') : ''}</i><strong>${escapeHtml(T(`track.${stop.key}`))}</strong>
    <span>${escapeHtml(stop.atMs ? whenText(stop.atMs, nowMs) : untilText(stop.dueMs, nowMs))}</span><em>${escapeHtml(stopNote(stop, side, nowMs))}</em></li>`).join('')}</ol>`;
}

const filesHtml = (entry) => (entry.attachments.length ? `<div class="sr-files">${entry.attachments.map((file, at) => `<tf-button variant="ghost" size="sm" icon="${file.mime.startsWith('image/') ? 'image' : 'file-text'}" data-file="${entry.entryId}:${at}" label="${escapeAttr(file.name)}"></tf-button>`).join('')}</div>` : '');

const initials = (name) => name.split(/\s+/).map((word) => word[0]).slice(0, 2).join('').toLocaleUpperCase();

/** What an entry of the history says, besides the words of its author. */
function eventText(entry, nowMs) {
  const parts = [];
  if (entry.kind === 'category') {
    parts.push(entry.categoryBefore
      ? T('history.category_changed', { from: T(`category.${entry.categoryBefore}`), to: T(`category.${entry.categoryAfter}`) })
      : T('history.category_given', { to: T(`category.${entry.categoryAfter}`) }));
  } else if (entry.kind === 'warning' || entry.kind === 'overrun') {
    parts.push(T(`history.${entry.kind}_${entry.target}`));
  } else {
    parts.push(T(`history.${entry.kind}`));
  }
  if (entry.repairDueAfterMs && entry.repairDueAfterMs !== entry.repairDueBeforeMs) {
    parts.push(T('history.repair_until', { until: untilText(entry.repairDueAfterMs, nowMs) }));
  }
  return parts.join(' ');
}

function entryHtml(entry, nowMs) {
  const said = entry.kind === 'comment';
  const who = entry.author || T('history.program');
  const text = entry.kind === 'created' ? '' : entry.text;
  return `<li class="sr-entry${said ? '' : ' is-event'}" id="sr-entry-${entry.entryId}"><span class="sr-face" aria-hidden="true">${entry.author ? escapeHtml(initials(entry.author)) : icon('clock')}</span>
    <div><header><strong>${escapeHtml(who)}</strong><time>${escapeHtml(whenText(entry.atMs, nowMs))}</time></header>
    ${said ? '' : `<p class="sr-event">${escapeHtml(eventText(entry, nowMs))}</p>`}${text ? `<p>${escapeHtml(text)}</p>` : ''}${entry.kind === 'created' ? '' : filesHtml(entry)}</div></li>`;
}

const overrunText = (overrun, nowMs) => T(overrun.untilMs ? 'facts.overrun' : 'facts.overrun_open', {
  what: T(`facts.overrun_${overrun.target}`),
  due: whenText(overrun.dueMs, nowMs),
  end: overrun.untilMs ? whenText(overrun.untilMs, nowMs) : '',
  late: exactText(overrun.lateMinutes, overrun.dayMinutes, overrun.unit),
  started: T(`started.${overrun.unit}`, { n: startedUnits(overrun) }),
});

function sideHtml(report, side, nowMs) {
  const { info } = report;
  const decided = lastEntry(report, ['category']) ?? (info.category ? report.entries[0] : null);
  const category = `<section class="sr-card"><h3>${escapeHtml(T('category.label'))}</h3>
    <div class="sr-category is-${info.category ?? 'none'}"><strong>${escapeHtml(T(`category.${info.category ?? 'none'}_name`))}</strong><p>${escapeHtml(T(`category.${info.category ?? 'none'}_means`))}</p></div>
    ${info.steps.includes('category') && !mainSteps(info).includes('category')
    ? `<tf-button variant="ghost" size="sm" icon="edit" data-step="category" label="${escapeAttr(stepLabel('category', info, side))}"></tf-button>`
    : `<p class="sr-hint">${escapeHtml(decided ? T('category.given_by', { who: decided.author }) : T('category.by_customer'))}</p>`}</section>`;
  const facts = [
    ['reporter', info.reporter],
    ['source', T(`source.${info.source}`)],
    ['repairer', info.repairer || T('facts.nobody')],
    ['received', report.receivedMs ? whenText(report.receivedMs, nowMs) : T('facts.not_yet')],
    [side.customer && !side.contractor ? 'contractor_time' : 'our_time', exactText(report.contractorMinutes, report.dayMinutes, 'working_days')],
    info.outside ? ['element', report.element] : null,
    lacksWorkaround(report, nowMs) ? ['workaround', T('facts.no_workaround')] : null,
    ...report.overruns.map((overrun) => ['overrun_label', overrunText(overrun, nowMs)]),
  ].filter(Boolean);
  return `${category}<section class="sr-card"><h3>${escapeHtml(T('facts.title'))}</h3><dl class="sr-facts">${facts.map(([key, value]) => `<div${key === 'overrun_label' ? ' class="is-late"' : ''}><dt>${escapeHtml(T(`facts.${key}`))}</dt><dd>${escapeHtml(value)}</dd></div>`).join('')}</dl></section>`;
}

const FRAME = () => `
  <tf-button class="sr-back" variant="ghost" size="sm" icon="chevron-left" data-act="back" label="${escapeAttr(T('title'))}"></tf-button>
  <div class="sr-title" data-part="title"></div>
  <div data-part="hero"></div>
  <div class="sr-cols"><div>
    <section class="sr-card"><h3>${escapeHtml(T('report.what'))}</h3><p class="sr-text" data-part="text"></p><div data-part="files"></div></section>
    <section class="sr-card"><h3>${escapeHtml(T('report.talk'))}</h3>
      <div class="sr-write" data-part="write" hidden><tf-textarea rows="1" placeholder="${escapeAttr(T('report.write'))}" aria-label="${escapeAttr(T('report.write'))}"></tf-textarea><tf-button variant="secondary" icon="send" data-act="say" label="${escapeAttr(T('report.send'))}"></tf-button></div>
      <ol class="sr-talk" data-part="talk"></ol></section>
  </div><aside data-part="side"></aside></div>`;

export function openReport(ctx, host, { reportId }) {
  const view = { report: null, nowMs: 0, asked: 0 };
  const part = (name) => host.querySelector(`[data-part="${name}"]`);
  host.innerHTML = `<div class="sr-loading">${escapeHtml(I18n.t('project_studio.loading'))}</div>`;

  function draw({ report, nowMs }) {
    Object.assign(view, { report, nowMs });
    const { info } = report;
    if (!part('hero')) host.innerHTML = FRAME();
    patchInner(part('title'), `<h2>${escapeHtml(info.title)}</h2>${categoryChip(info.category)}<span>${escapeHtml(T('row.no', { no: info.reportNo }))}</span>`);
    patchInner(part('hero'), heroHtml(report, ctx.side, nowMs));
    part('text').textContent = report.description;
    patchInner(part('files'), filesHtml(report.entries[0]));
    part('write').hidden = !info.steps.includes('comment');
    patchInner(part('talk'), report.entries.toReversed().map((entry) => entryHtml(entry, nowMs)).join(''));
    patchInner(part('side'), sideHtml(report, ctx.side, nowMs));
  }

  async function load() {
    const asked = ++view.asked;
    try {
      const answer = await ctx.api.one('projectStudioServiceReportGetRequest', { projectId: ctx.projectId, reportId });
      if (asked === view.asked && host.isConnected) draw(answer);
    } catch (error) {
      if (asked !== view.asked || !host.isConnected) return;
      if (view.report) { toast(errorText(error), 'error'); return; }
      host.innerHTML = `<tf-button class="sr-back" variant="ghost" size="sm" icon="chevron-left" data-act="back" label="${escapeAttr(T('title'))}"></tf-button>
        <tf-alert tone="danger" message="${escapeAttr(errorText(error))}"></tf-alert>`;
    }
  }

  async function say(button) {
    const area = host.querySelector('.sr-write tf-textarea');
    const text = area.value.trim();
    if (!text) { area.setAttribute('error', T('refused.service_comment_text')); area.focus(); return; }
    button.setAttribute('disabled', '');
    try {
      const answer = await ctx.api.one('projectStudioServiceReportStepRequest', { projectId: ctx.projectId, reportId, step: 'comment', text });
      area.value = '';
      ctx.changed(answer);
    } catch (error) {
      area.setAttribute('error', errorText(error));
    } finally {
      button.removeAttribute('disabled');
    }
  }

  host.addEventListener('input', (event) => event.target.closest('.sr-write tf-textarea')?.removeAttribute('error'));
  host.addEventListener('click', (event) => {
    const button = event.target.closest('tf-button');
    if (!button || !host.contains(button)) return;
    const { step, act, file } = button.dataset;
    if (step) openStepWindow(ctx, view.report.info, step, button);
    else if (act === 'back') ctx.show('list');
    else if (act === 'say') say(button);
    else if (act === 'more') {
      const { info } = view.report;
      openActionMenu(button, menuSteps(info).map((name) => ({
        icon: stepIcon(name), label: stepLabel(name, info, ctx.side), danger: name === 'withdraw', run: () => openStepWindow(ctx, info, name, button),
      })));
    } else if (file) {
      const [entryId, at] = file.split(':');
      ctx.openFile(view.report.entries.find((entry) => String(entry.entryId) === entryId).attachments[Number(at)], reportId);
    }
  });
  load();
  return { refresh: load, changed: draw };
}
