// ===== File: modules/project-service/model.js - what the screens of service reports show, decided from the answers of the server =====

import { isLate, isSameDay } from './words.js';

/** What the button of a row does; null when the next move is not this person's. */
export function rowAction({ state, steps, category }) {
  const may = (step) => steps.includes(step);
  if (state === 'check') return may('accept') ? 'check' : null;
  if (state === 'waiting') return steps[0] === 'answer' ? 'answer' : null;
  if (state === 'new' && may('start')) return 'start';
  if (state === 'repairing' && may('repair')) return 'repair';
  return !category && may('category') ? 'category' : null;
}

/** Actions the customer takes: the row asks for a move instead of showing the clock. */
const ASKS = ['check', 'answer', 'category'];

export function rowTone(info, nowMs) {
  if (ASKS.includes(rowAction(info))) return 'ask';
  if (!info.clock) return 'wait';
  if (isLate(info.clock, nowMs)) return 'late';
  return isSameDay(info.clock.dueMs, nowMs) ? 'soon' : 'ok';
}

/** Open reports under headings: the customer sees what waits for them, everybody else what ends first. */
export function groupsOf(reports, side, nowMs) {
  const keyOf = side.customer && !side.contractor
    ? (info) => (info.myTurn ? 'mine' : 'theirs')
    : (info) => {
      if (!info.clock) return 'repaired';
      if (isLate(info.clock, nowMs)) return 'late';
      return isSameDay(info.clock.dueMs, nowMs) ? 'today' : 'later';
    };
  return ['mine', 'theirs', 'late', 'today', 'later', 'repaired']
    .map((key) => ({ key, reports: reports.filter((info) => keyOf(info) === key) }))
    .filter((group) => group.reports.length);
}

/** How much of the time has passed, in percent. */
export function usedPercent({ leftMinutes, totalMinutes }) {
  if (totalMinutes <= 0) return 100;
  return Math.min(100, Math.max(0, Math.round(100 - (leftMinutes / totalMinutes) * 100)));
}

/**
 * The way of a report: `{ key, state, atMs | dueMs, inTime, note }`. `state` is done, now, next or
 * ask (the customer decides). A workaround is offered, not owed, so it is a stop on the way only
 * when it was given or its time still runs.
 */
export function trackOf(report, nowMs) {
  const { info } = report;
  const over = info.state === 'closed';
  const stops = [{ key: 'arrived', state: 'done', atMs: info.arrivedMs }];
  if (info.countedFromMs !== info.arrivedMs) {
    const note = isSameDay(info.countedFromMs, info.arrivedMs) ? 'opening' : 'next_day';
    stops[0].note = 'closed_hours';
    stops.push({ key: 'counted', state: 'done', atMs: info.countedFromMs, note });
  }
  const done = (key, atMs, dueMs) => ({ key, state: 'done', atMs, dueMs, inTime: atMs <= dueMs });
  if (report.reactedMs) stops.push(done('reaction', report.reactedMs, report.reactionDueMs));
  else if (!over) stops.push({ key: 'reaction', state: 'now', dueMs: report.reactionDueMs });
  if (report.workaroundMs) stops.push(done('workaround', report.workaroundMs, report.workaroundDueMs));
  else if (!info.finishedMs && !over && nowMs <= report.workaroundDueMs) {
    stops.push({ key: 'workaround', state: 'next', dueMs: report.workaroundDueMs, note: 'if_possible' });
  }
  if (info.finishedMs) {
    const repair = done(info.outside ? 'outside' : 'repair', info.finishedMs, report.repairDueMs);
    stops.push(over ? repair : { ...repair, state: 'ask' });
  } else if (!over) {
    const state = report.reactedMs ? 'now' : 'next';
    stops.push({ key: 'repair', state, dueMs: report.repairDueMs, movedFromMs: report.repairDueBeforeWorkaroundMs });
  }
  if (over) stops.push({ key: 'closed', state: 'done', atMs: info.closedMs, note: info.finishedMs ? null : 'withdrawn' });
  return stops;
}

/** The main buttons of a report page: at most two, the rest waits in the menu. */
export function mainSteps({ state, steps, category }) {
  const wanted = {
    new: ['start'],
    repairing: ['repair'],
    waiting: steps[0] === 'answer' ? ['answer'] : ['repair'],
    check: ['accept', 'reject'],
    closed: [],
  }[state].filter((step) => steps.includes(step));
  if (!wanted.length && !category && steps.includes('category')) return ['category'];
  return wanted;
}

/** The remaining steps, in the order of the menu; a comment has its own field on the page. */
export function menuSteps(info) {
  const main = mainSteps(info);
  return info.steps.filter((step) => step !== 'comment' && !main.includes(step));
}

/** The workaround was not given and its time is over: worth knowing, not an overrun. */
export function lacksWorkaround(report, nowMs) {
  const over = report.info.state === 'closed' || report.info.finishedMs;
  return !report.workaroundMs && (over || nowMs > report.workaroundDueMs);
}

/** The last thing the other side wrote with one of these steps. */
export const lastEntry = (report, kinds) => report.entries.findLast((entry) => kinds.includes(entry.kind));
