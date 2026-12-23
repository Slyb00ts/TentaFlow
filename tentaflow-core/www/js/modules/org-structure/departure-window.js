// =============================================================================
// File: modules/org-structure/departure-window.js
// Description: A person leaves the company: the last day, everything they hold
//   on it and who takes each thing. Nothing changes before that day; until then
//   the same person opens the list of what goes to whom and can be kept.
//   The server lists what is held, who may take it and who is proposed, and
//   checks all of it again when the plan is sent.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { addDays, formatDay } from '/js/lib/date-format.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { scopeLabel } from '/js/modules/org-structure/cover-actions.js';
import { exclusiveEnd, lastDayOf } from '/js/modules/org-structure/cover-model.js';
import { shareText } from '/js/modules/org-structure/diff.js';
import { openPlain, rowHtml, section } from '/js/modules/org-structure/draft-windows.js';
import { dateInput, formGrid, parseShare, selectInput, textInput } from '/js/modules/org-structure/form.js';
import { reasonText } from '/js/modules/org-structure/handover-tab.js';
import { openMenu } from '/js/modules/org-structure/menus.js';
import { button, icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { block, hint, need, openForm } from '/js/modules/org-structure/windows.js';

const ICON = { position: 'briefcase', task: 'check-square', test_item: 'flask', membership: 'folder', deputy: 'users' };
const ORDER = Object.keys(ICON);
const NAMED = 3;

const element = (html) => {
  const box = document.createElement('div');
  box.innerHTML = html;
  return box.firstElementChild;
};

/** Entries of a menu with a picture and a name; `run(key)` gets the chosen person. */
export const peopleMenu = (app, people, run) => people.map((p) => ({ label: p.name, lead: element(avatarHtml(p, app.photo(p.key), 'sm')), run: () => run(p.key) }));

const monthEnd = (day) => {
  const [year, month] = day.split('-').map(Number);
  return new Date(Date.UTC(year, month, 0)).toISOString().slice(0, 10);
};

/** "T1, T2, T3 i dalsze" */
const few = (names) => `${names.slice(0, NAMED).join(', ')}${names.length > NAMED ? ` ${et('and_others')}` : ''}`;

/**
 * What the person holds as rows with one decision each: the tasks (and test items) of a project that the same people
 * may take are one row. `ending` are the things that only end and ask for nothing.
 */
function rowsOf(groups) {
  const rows = new Map();
  const ending = [];
  const all = (groups ?? []).flatMap((g) => (g.items ?? []).map((item) => ({ ...item, category: g.category }))).filter((item) => !item.blocked);
  for (const item of all.sort((a, b) => ORDER.indexOf(a.category) - ORDER.indexOf(b.category))) {
    if (item.action === 'end') {
      ending.push(item);
      continue;
    }
    const work = item.category === 'task' || item.category === 'test_item';
    const key = work ? [item.category, item.projectId, ...[...item.eligibleUserIds ?? []].sort()].join(':') : item.key;
    const row = rows.get(key) ?? { key, category: item.category, items: [], eligible: item.eligibleUserIds ? new Set(item.eligibleUserIds) : null, optional: item.action === 'transfer_or_end' };
    row.items.push(item);
    rows.set(key, row);
  }
  return { rows: [...rows.values()].map((row) => ({ ...row, ...textOf(row) })), ending };
}

function textOf({ category, items }) {
  const [x] = items;
  if (category === 'position') return { name: x.unitName ? `${x.title}, ${x.unitName}` : x.title, sub: et('leave_position', { share: shareText(x.share ?? 1, et) }), empty: et('leave_vacancy') };
  if (category === 'membership') return { name: et('leave_project', { project: x.title }), sub: et('leave_owner'), empty: et('leave_pick') };
  if (category === 'deputy') {
    const until = x.validTo ? `, ${et('leave_until', { date: formatDay(lastDayOf(x.validTo)) })}` : '';
    return { name: et('cover_title', { person: x.title }), sub: `${scopeLabel(x.state)}${until}`, empty: et('leave_end_cover') };
  }
  return { name: et(`leave_${category}s`, { count: items.length }), sub: `${x.projectName}: ${few(items.map((y) => y.title))}`, empty: et('leave_pick') };
}

/** What ends by itself, in one sentence; empty when there is nothing. */
function endingText(ending) {
  const count = (category) => ending.filter((x) => x.category === category).length;
  const what = [count('membership') && et('leave_access', { count: count('membership') }), count('deputy') && et('leave_covered', { count: count('deputy') })].filter(Boolean);
  return what.length ? et('leave_also_ends', { what: what.join(', ') }) : '';
}

/** The planned departure: what goes to whom, and the way back. */
function plannedWindow(app, key, record, changed) {
  const rows = new Map();
  for (const item of record.items) {
    const work = item.category === 'task' || item.category === 'test_item';
    const id = work || (item.category === 'membership' && !item.takerUserId) ? [item.category, item.takerUserId, work ? item.projectName : ''].join(':') : item.key;
    if (!rows.has(id)) rows.set(id, { ...item, count: 0 });
    rows.get(id).count += 1;
  }
  const nameOf = (x) => ({
    position: x.title, deputy: et('leave_cover', { person: x.title }), membership: x.takerUserId ? et('leave_project', { project: x.title }) : et('leave_access', { count: x.count }),
  }[x.category] ?? `${et(`leave_${x.category}s`, { count: x.count })}, ${x.projectName}`);
  const noteOf = (x) => (x.takerUserId
    ? `${et('leave_taken_by', { person: app.personName(`user:${x.takerUserId}`) })}${x.share ? `, ${shareText(x.share, et)}` : ''}`
    : et(x.category === 'position' ? 'leave_vacant' : 'leave_ends'));
  const list = [...rows.values()].sort((a, b) => ORDER.indexOf(a.category) - ORDER.indexOf(b.category));
  return openPlain({
    title: et('departure_of', { person: app.personName(key) }), sprite: 'move',
    html: `<div class="os-hint">${escapeHtml(et('leave_planned_note', { date: formatDay(lastDayOf(record.date)) }))}</div>`
      + `<div class="os-changes">${list.map((x) => rowHtml('', 'forward', nameOf(x), escapeHtml(noteOf(x)))).join('')}</div>`,
    left: button('cancel-departure', et('leave_cancel'), { variant: 'ghost', size: 'md' }),
    act: async () => {
      try {
        const { error } = await app.send('orgHandoverCancelRequest', { handoverId: record.id });
        if (error) throw new Error(reasonText(error.code));
        app.toast(et('leave_cancelled', { person: app.personName(key) }), 'success');
        await changed();
      } catch (err) {
        app.fail(err);
      }
    },
  });
}

/** Opens the departure of `key`: a new one, or the one already planned. `changed()` reads the structure again. */
export async function departureWindow(app, key, { anchor = null, changed }) {
  const record = app.departureOf(key);
  if (record) return plannedWindow(app, key, record, changed);

  const userId = key.slice(5);
  const read = (last) => app.send('orgHandoverListRequest', { userId, reason: 'departure', date: exclusiveEnd(last) });
  let listing = await read(monthEnd(app.today));
  // Somebody whose assignment is over has their day already; only the work they still hold is left.
  const ended = listing.assignmentEndedOn;
  let { rows, ending } = rowsOf(listing.groups);
  // What was chosen stays when another day brings the list anew.
  const takers = new Map();
  const shares = new Map();
  let asked = 0;

  const people = (row) => listing.takers.filter((p) => (!row.eligible || row.eligible.has(p.userId)) && !app.departureOf(`user:${p.userId}`))
    .map((p) => [p.userId, p.displayName || '-']).sort((a, b) => a[1].localeCompare(b[1]));
  const takerOf = (row) => {
    if (takers.has(row.key)) return takers.get(row.key);
    const proposed = row.optional ? '' : row.items[0].suggestion?.userId;
    return people(row).some(([id]) => id === proposed) ? proposed : '';
  };
  const shareOf = (row) => shares.get(row.key) ?? row.items[0].share ?? 1;

  const day = dateInput(ended ? lastDayOf(ended) : monthEnd(app.today), { min: ended ? null : app.today });
  day.toggleAttribute('disabled', Boolean(ended));
  const heading = block('', 'os-heading');
  const list = block('', 'os-changes');
  const notes = block('');

  /** A person who would work more than a full time is told about before the plan is sent. */
  function sums() {
    const taken = new Map();
    for (const row of rows) if (row.category === 'position' && takerOf(row)) taken.set(takerOf(row), (taken.get(takerOf(row)) ?? 0) + (parseShare(shareOf(row)) ?? 0));
    const over = [...taken].map(([id, share]) => [`user:${id}`, share + app.liveStructure.load(`user:${id}`)]).filter(([, share]) => share > 1.001)
      .map(([id, share]) => et('leave_overbooked', { person: app.personName(id), share: shareText(share, et) }));
    const skipped = listing.skippedProjects ?? [];
    notes.innerHTML = [
      over.length && `<div class="os-note is-warn">${icon('alert')}<span>${escapeHtml(`${over.join(', ')}. ${et('leave_overbooked_help')}`)}</span></div>`,
      skipped.length && `<div class="os-note is-warn">${icon('alert')}<span>${escapeHtml(et('leave_skipped', { projects: skipped.join(', ') }))}</span></div>`,
      endingText(ending) && `<div class="os-hint">${escapeHtml(endingText(ending))}</div>`,
    ].filter(Boolean).join('');
    notes.hidden = !notes.childElementCount;
  }

  function draw() {
    heading.innerHTML = section('forward', et('leave_who_takes'), rows.length)
      + (rows.length ? button('leave-all', et('leave_all'), { variant: 'link' }) : '');
    list.replaceChildren(...rows.map((row) => {
      const line = element(rowHtml('', ICON[row.category], row.name, escapeHtml(row.sub)));
      if (row.category === 'position') {
        const share = textInput(shareOf(row), { type: 'number', min: 0.05, max: 1, step: 0.05, 'aria-label': `${et('job_share')}: ${row.name}` });
        share.addEventListener('input', () => { shares.set(row.key, share.value); sums(); });
        const label = Object.assign(document.createElement('span'), { className: 'os-share', title: et('leave_share_hint') });
        label.append(et('share_word'), share);
        line.append(label);
      }
      const taker = selectInput([['', row.empty], ...people(row)], takerOf(row), (id) => { takers.set(row.key, id ?? ''); sums(); });
      taker.setAttribute('aria-label', et('leave_taker', { what: row.name }));
      line.append(taker);
      return line;
    }));
    if (!rows.length) list.replaceChildren(hint(et('leave_nothing')));
    sums();
  }

  async function collect() {
    const mark = ++asked;
    const answer = await read(day.value);
    if (mark !== asked) return;
    listing = answer;
    ({ rows, ending } = rowsOf(listing.groups));
    draw();
  }

  day.addEventListener('change', () => { if (!ended && day.value && day.value >= app.today) collect().catch((err) => app.fail(err)); });
  heading.addEventListener('click', (e) => {
    if (!e.target.closest('[data-act="leave-all"]')) return;
    e.stopPropagation();
    const some = new Map(rows.flatMap((row) => people(row)).map(([id, name]) => [id, { key: `user:${id}`, name }]));
    const everybody = [...some.values()].sort((a, b) => a.name.localeCompare(b.name));
    openMenu(e.target.closest('tf-button'), peopleMenu(app, everybody, (chosen) => {
      const id = chosen.slice(5);
      const cannot = rows.filter((row) => !people(row).some(([x]) => x === id));
      for (const row of rows) if (!cannot.includes(row)) takers.set(row.key, id);
      draw();
      if (cannot.length) app.toast(et('leave_all_but', { person: app.personName(chosen), what: few(cannot.map((row) => row.name)) }), 'warning');
    }), et('leave_takes_all'));
  });
  draw();

  return openForm({
    title: et('departure_title', { person: app.personName(key) }), icon: 'move', size: 'lg', anchor,
    submitLabel: et(ended ? 'leave_submit_now' : 'leave_submit'), submitVariant: 'danger',
    sections: [formGrid([[et('last_work_day'), day, ended ? null : et('last_work_day_hint')]]), heading, list, notes],
    canSubmit: () => !ended || rows.length + ending.length > 0,
    submit: async () => {
      need(ended || (day.value && day.value >= app.today), 'leave_past');
      const missing = rows.find((row) => !row.optional && !takerOf(row));
      need(!missing, 'leave_taker_needed', { what: missing?.name });
      need(rows.every((row) => row.category !== 'position' || !takerOf(row) || parseShare(shareOf(row))), 'share_range');
      const answer = await app.send('orgHandoverApplyRequest', {
        userId, reason: 'departure', date: ended ? null : exclusiveEnd(day.value), note: et('leave_note', { date: formatDay(day.value) }),
        items: [
          ...rows.flatMap((row) => row.items.map((item) => ({
            key: item.key, takerUserId: takerOf(row) || null, share: row.category === 'position' && takerOf(row) ? parseShare(shareOf(row)) : null,
          }))),
          ...ending.map((item) => ({ key: item.key, takerUserId: null })),
        ],
      });
      const failed = answer.items.find((x) => x.status === 'failed');
      if (failed || (answer.error && !answer.handoverId)) {
        // Part of the work may have moved: the window goes on with what is left.
        if (answer.handoverId) {
          await collect();
          await changed();
        }
        throw new Error(failed ? `${failed.title}: ${reasonText(failed.reason)}` : reasonText(answer.error.code));
      }
      await changed();
      app.toast(ended ? et('leave_done') : et('leave_planned', { date: formatDay(addDays(day.value, 1)) }), 'success');
    },
  });
}
