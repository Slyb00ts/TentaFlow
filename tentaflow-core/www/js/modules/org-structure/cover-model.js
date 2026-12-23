// =============================================================================
// File: modules/org-structure/cover-model.js
// Description: Pure model of absences, covers and visibility (docs
//   ORG_STRUCTURE_PLAN.md §1, §6.3): the rows of the profile sections and of
//   the view "who sees whom", and the day arithmetic of the forms.
//
//   An end date on the wire is EXCLUSIVE (`[from, to)`, like every end date of
//   the structure). People think in "last day of the leave", so the windows
//   talk in inclusive last days and this module converts at the edge - the
//   only place the two meet.
// =============================================================================

import { addDays, daysBetween, formatDay } from '/js/lib/date-format.js';

/** The last day a `[from, to)` interval covers; `null` for an open end. */
export function lastDayOf(validTo) {
  return validTo ? addDays(validTo, -1) : null;
}

/** The exclusive end the wire wants for a last covered day; `null` for none. */
export function exclusiveEnd(lastDay) {
  return lastDay ? addDays(lastDay, 1) : null;
}

/** "20.10.2026 - 24.10.2026", "14.12.2026", "od 20.10.2026" (open end), in the UI language's date format. */
export function rangeText(validFrom, validTo, { from = 'from', open = 'open' } = {}) {
  const last = lastDayOf(validTo);
  if (!last) return `${from} ${formatDay(validFrom)}`.trim() || open;
  if (last === validFrom) return formatDay(validFrom);
  return `${formatDay(validFrom, { short: validFrom.slice(0, 4) === last.slice(0, 4) })} - ${formatDay(last)}`;
}

/** Whole calendar days an absence covers, counting weekends; `null` when it has no end. */
export function dayCount(absence) {
  if (!absence.validTo) return null;
  return daysBetween(absence.validFrom, absence.validTo);
}

/** Where an absence stands on `today`. */
function phaseOf(item, today) {
  if (item.validTo && item.validTo <= today) return 'past';
  if (item.validFrom > today) return 'upcoming';
  return 'current';
}

/** Absences in reading order: running first, then coming ones by date, then the past newest first. */
export function absenceRows(absences, today) {
  const order = { current: 0, upcoming: 1, past: 2 };
  return [...(absences ?? [])]
    .map((absence) => ({ absence, phase: phaseOf(absence, today), manual: absence.source === 'manual' }))
    .sort((a, b) => order[a.phase] - order[b.phase]
      || (a.phase === 'past' ? b.absence.validFrom.localeCompare(a.absence.validFrom) : a.absence.validFrom.localeCompare(b.absence.validFrom))
      || a.absence.id.localeCompare(b.absence.id));
}

/** 'all', 'approvals', 'escalations' or 'project' for a deputy scope of the wire. */
export function scopeKind(scope) {
  const text = String(scope ?? '');
  return text.startsWith('project:') ? 'project' : text;
}

/** Deputies in reading order: in force first, then coming ones, by start. */
export function deputyRows(list, today) {
  const order = { current: 0, upcoming: 1, past: 2 };
  return [...(list ?? [])]
    .map((deputy) => ({ deputy, phase: phaseOf(deputy, today) }))
    .sort((a, b) => order[a.phase] - order[b.phase]
      || a.deputy.validFrom.localeCompare(b.deputy.validFrom)
      || a.deputy.id.localeCompare(b.deputy.id));
}

const VERDICT_TONE = { all: 'yes', subtree: 'yes', direct: 'yes', own: 'part', none: 'no' };

/** `yes` / `part` / `no`, the colour a verdict is drawn in. */
function verdictTone(verdict) {
  return VERDICT_TONE[verdict] ?? 'no';
}

/** The order the areas are shown in. */
const AREA_ORDER = ['structure', 'utilization', 'absence_dates', 'position_history', 'everyone_else'];

/**
 * The rows of "X widzi": each area with the message keys of its verdict and rule and how many people
 * the verdict reaches (`utilization` and `absence_dates` the subtree).
 */
export function visibilityRows(response) {
  const subtree = response?.subtree ?? [];
  const rows = [...(response?.rows ?? [])].sort((a, b) => AREA_ORDER.indexOf(a.area) - AREA_ORDER.indexOf(b.area));
  return rows.map((row) => {
    const people = row.area === 'utilization' || row.area === 'absence_dates' ? subtree : [];
    const reach = row.verdict === 'subtree' || row.verdict === 'direct' ? people : [];
    return {
      area: row.area,
      verdict: row.verdict,
      rule: row.rule,
      tone: verdictTone(row.verdict),
      people: reach,
      // Own data plus people below: the mockup's "daty, powód u 7 osób" - the amount, not the list.
      count: reach.length,
    };
  });
}

/** Viewers of one person's data in reading order: the person, then by rule strength and name. */
export function viewerRows(response, subjectId) {
  const rank = { owner: 0, primary_manager: 1, supervisor: 2, administrator: 3 };
  return [...(response?.viewers ?? [])]
    .map((v) => ({ ...v, self: v.userId === subjectId }))
    .sort((a, b) => (rank[a.rule] ?? 9) - (rank[b.rule] ?? 9)
      || (a.displayName || '').localeCompare(b.displayName || ''));
}

