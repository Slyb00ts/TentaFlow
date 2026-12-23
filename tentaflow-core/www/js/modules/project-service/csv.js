// ===== File: modules/project-service/csv.js - all service reports of a project as a table for a spreadsheet =====
//
// Moments, deadlines and overruns, never amounts of money: the contract counts a penalty for every
// begun hour or day, so an overrun is given exactly and as the number of units it has begun.

import { csvLine, saveText } from '/js/modules/s3/report.js';
import { toast } from '/js/utils.js';
import { T, errorText, exactText, startedUnits } from './words.js';

const TARGETS = ['reaction', 'workaround', 'repair'];
const pad = (n) => String(n).padStart(2, '0');

/** A moment the way a spreadsheet reads and sorts it. */
function stamp(ms) {
  if (!ms) return '';
  const at = new Date(ms);
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

const COLUMNS = [
  ['no', ({ info }) => info.reportNo],
  ['title', ({ info }) => info.title],
  ['description', (report) => report.description],
  ['category', ({ info }) => T(`category.${info.category ?? 'none'}`)],
  ['state', ({ info }) => T(`state.${info.state}`)],
  ['reporter', ({ info }) => info.reporter],
  ['source', ({ info }) => T(`source.${info.source}`)],
  ['repairer', ({ info }) => info.repairer],
  ['arrived', ({ info }) => stamp(info.arrivedMs)],
  ['counted', ({ info }) => stamp(info.countedFromMs)],
  ['received', (report) => stamp(report.receivedMs)],
  ['reaction_due', (report) => stamp(report.reactionDueMs)],
  ['reaction', (report) => stamp(report.reactedMs)],
  ['workaround_due', (report) => stamp(report.workaroundDueMs)],
  ['workaround', (report) => stamp(report.workaroundMs)],
  ['repair_due_before', (report) => stamp(report.repairDueBeforeWorkaroundMs)],
  ['repair_due', (report) => stamp(report.repairDueMs)],
  ['repair', ({ info }) => stamp(info.finishedMs)],
  ['element', (report) => report.element],
  ['closed', ({ info }) => stamp(info.closedMs)],
  ['contractor_time', (report) => exactText(report.contractorMinutes, report.dayMinutes, 'working_days')],
];

/**
 * What is said about an overrun. Its own deadline and end stand beside the numbers, because the deadline of
 * the report may have moved since, and an overrun that ended before the next opening lasted no working time.
 */
const OVERRUN = [
  ['due_of', (overrun) => stamp(overrun.dueMs)],
  ['end_of', (overrun) => (overrun.untilMs ? stamp(overrun.untilMs) : T('csv.still'))],
  ['late', (overrun) => exactText(overrun.lateMinutes, overrun.dayMinutes, overrun.unit)],
  ['started', startedUnits],
  ['unit_of', (overrun) => T(`csv.unit.${overrun.unit}`)],
];

/** The overruns of one deadline; after a change of category there may be more than one. */
function overrunCells(report, target) {
  const found = report.overruns.filter((overrun) => overrun.target === target);
  return OVERRUN.map(([, read]) => found.map(read).join(' + '));
}

/** The lines of the file, the headings first. */
export function reportLines(reports) {
  const headings = COLUMNS.map(([key]) => T(`csv.${key}`))
    .concat(TARGETS.flatMap((target) => OVERRUN.map(([what]) => T(`csv.${what}`, { what: T(`csv.what.${target}`) }))));
  return [headings, ...reports.map((report) => COLUMNS.map(([, read]) => read(report))
    .concat(TARGETS.flatMap((target) => overrunCells(report, target))))].map(csvLine);
}

export async function saveReports(ctx, button) {
  button.setAttribute('disabled', '');
  try {
    const reports = [];
    let total = 1;
    while (reports.length < total) {
      const page = await ctx.api.one('projectStudioServiceReportsExportRequest', { projectId: ctx.projectId, offset: reports.length });
      total = page.total;
      if (!page.reports.length) break;
      reports.push(...page.reports);
    }
    saveText(`${T('csv.file')}-${stamp(Date.now()).slice(0, 10)}.csv`, reportLines(reports));
  } catch (error) {
    toast(errorText(error), 'error');
  } finally {
    button.removeAttribute('disabled');
  }
}
