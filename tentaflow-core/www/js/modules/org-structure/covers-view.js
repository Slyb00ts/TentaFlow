// =============================================================================
// File: modules/org-structure/covers-view.js
// Description: Covers and absences: five weeks of days with a row per person,
//   who is away today and who stands in, and who is leaving. The days somebody
//   is away come only to those who may see them - the server leaves out the rest.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { addDays, daysBetween, formatDay, monthTitle } from '/js/lib/date-format.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { absenceHeading, coverHeading, rangeLabel, scopeLabel } from '/js/modules/org-structure/cover-actions.js';
import { lastDayOf } from '/js/modules/org-structure/cover-model.js';
import { peopleMenu } from '/js/modules/org-structure/departure-window.js';
import { emptyHtml, section } from '/js/modules/org-structure/draft-windows.js';
import { openMenu } from '/js/modules/org-structure/menus.js';
import { button } from '/js/lib/workspace.js';
import { et, personHtml } from '/js/modules/org-structure/texts.js';

const DAYS = 35;
const STEP = 28;

const weekday = (day) => new Date(`${day}T00:00:00Z`).getUTCDay();
/** The Monday the calendar begins with, so that `day` is in its first week. */
const mondayOf = (day) => addDays(day, -((weekday(day) + 6) % 7));

export function coversView(app, host, screen) {
  let from = mondayOf(app.today);
  let shown = null;
  let asked = 0;

  const mine = (id) => app.isAdmin || id === app.me;

  async function read() {
    const mark = ++asked;
    const range = await app.send('orgCoverRangeRequest', { from, to: addDays(from, DAYS) });
    if (mark !== asked || !host.isConnected) return;
    shown = range;
    paint();
  }

  const move = (day) => {
    from = day;
    app.screen.redraw();
  };

  /** Where an entry lies among the shown days, as grid columns. */
  const place = (x) => {
    const start = Math.max(0, daysBetween(from, x.validFrom));
    const end = x.validTo ? Math.min(DAYS, daysBetween(from, x.validTo)) : DAYS;
    return `grid-column:${start + 1}/${end + 1}`;
  };

  function headHtml(days) {
    const months = [];
    for (const day of days) {
      const key = day.slice(0, 7);
      if (months.at(-1)?.key === key) months.at(-1).count += 1;
      else months.push({ key, count: 1, title: monthTitle(Number(key.slice(0, 4)), Number(key.slice(5)) - 1) });
    }
    return `<div class="os-cal-head"><b></b><div class="os-cal-months">${months.map((m) => `<span style="grid-column:span ${m.count}">${m.count > 5 ? escapeHtml(m.title) : ''}</span>`).join('')}</div></div>`
      + `<div class="os-cal-head"><b>${escapeHtml(et('person'))}</b><div class="os-cal-days">${days.map((d) => (
        `<span class="${weekday(d) % 6 ? '' : 'is-off'}${d === app.today ? ' is-today' : ''}">${Number(d.slice(8))}</span>`)).join('')}</div></div>`;
  }

  function rowHtml(id, days) {
    const s = app.structure;
    const key = `user:${id}`;
    const main = s.position(s.mainPosition(key));
    const shades = days.map((d, i) => (d === app.today ? `<i class="is-today" style="grid-column:${i + 1}"></i>` : weekday(d) % 6 ? '' : `<i style="grid-column:${i + 1}"></i>`)).join('');
    const bar = (cls, act, x, title, inner) => `<tf-button variant="ghost" size="sm" class="os-cal-bar ${cls}" style="${place(x)}" data-act="${act}" data-id="${escapeAttr(x.id)}" title="${escapeAttr(title)}">${inner}</tf-button>`;
    const away = shown.absences.filter((x) => x.userId === id)
      .map((x) => bar('is-away', 'absence-menu', x, `${et('absence')}: ${rangeLabel(x)}`, `<span>${escapeHtml(et('absence_word'))}</span>`));
    const covers = shown.deputies.filter((x) => x.userId === id).map((x) => bar(
      'is-cover', 'cover-menu', x, `${coverHeading(x)}, ${scopeLabel(x.scope)}`,
      `${avatarHtml({ key: `user:${x.deputyUserId}`, name: x.deputyName }, app.photo(`user:${x.deputyUserId}`), 'sm')}<span>${escapeHtml(x.scope === 'all' ? x.deputyName : `${x.deputyName}, ${scopeLabel(x.scope)}`)}</span>`,
    ));
    return `<div class="os-cal-row"><tf-button variant="ghost" class="os-prow" data-act="show-person" data-id="${escapeAttr(key)}">${personHtml(app, { key, name: app.personName(key) }, main?.name ?? '')}</tf-button>`
      + `<div class="os-cal-grid">${shades}${away.join('')}${covers.join('')}</div></div>`;
  }

  /** Who answers for somebody away: one person for everything, or approvals and escalations apart. */
  function standsFor(id) {
    const s = app.structure;
    const main = s.position(s.mainPosition(`user:${id}`));
    const unit = main && s.unit(main.unitId);
    const present = (key) => key && !s.isAway(key);
    // The deputies of a head come before an entered cover, in the same order as in every escalation.
    const deputy = unit?.headId === main?.id ? (unit?.deputyIds ?? []).map((x) => s.holder(x)).find((h) => h && present(h.key)) : null;
    const [approvals, escalations] = ['approvals', 'escalations'].map((scope) => deputy?.name
      ?? app.deputies.find((d) => d.userId === id && (d.scope === 'all' || d.scope === scope) && present(`user:${d.deputyUserId}`))?.deputyName);
    if (!approvals && !escalations) return null;
    return approvals === escalations ? et('stands_in', { person: approvals })
      : et('stands_split', { approvals: approvals ?? et('stands_nobody'), escalations: escalations ?? et('stands_nobody') });
  }

  function awayHtml() {
    const away = app.absent.map((id) => ({ id, name: app.personName(`user:${id}`) })).sort((a, b) => a.name.localeCompare(b.name));
    const rows = away.map(({ id, name }) => {
      const stands = standsFor(id);
      return `<div class="os-prow is-flat">${personHtml(app, { key: `user:${id}`, name }, stands ?? et('goes_higher'))}${!stands && mine(id) ? button('add-cover', et('cover_choose'), { id: `user:${id}` }) : ''}</div>`;
    });
    return `<section class="os-card">${section('user', et('away_today_title'), away.length)}${rows.join('') || `<div class="os-hint">${escapeHtml(et('nobody_away'))}</div>`}</section>`;
  }

  function leavingHtml() {
    if (!app.isAdmin) return '';
    const leaving = [
      ...app.departures.map((x) => ({ key: `user:${x.userId}`, note: et('last_day_is', { date: formatDay(lastDayOf(x.date)) }) })),
      ...app.gone.map((x) => ({ key: `user:${x.userId}`, note: et('left_to_hand_over', { count: x.count }) })),
    ];
    const rows = leaving.map(({ key, note }) => `<div class="os-prow is-flat">${personHtml(app, { key, name: app.personName(key) }, note)}${button('departure', et('what_to_whom'), { id: key })}</div>`);
    return `<section class="os-card">${section('move', et('departures'), leaving.length)}${rows.join('') || `<div class="os-hint">${escapeHtml(et('nobody_leaves'))}</div>`}</section>`;
  }

  function paint() {
    const days = Array.from({ length: DAYS }, (_, i) => addDays(from, i));
    const own = app.isAdmin ? [] : [app.me];
    const people = [...new Set([...own, ...shown.absences.map((x) => x.userId), ...shown.deputies.map((x) => x.userId)])]
      .sort((a, b) => Number(b === app.me) - Number(a === app.me) || app.personName(`user:${a}`).localeCompare(app.personName(`user:${b}`)));
    host.innerHTML = `<div class="os-cal" style="--days:${DAYS}">${headHtml(days)}${people.map((id) => rowHtml(id, days)).join('') || emptyHtml('calendar', et('covers_empty'))}</div>`
      + `<div class="os-two">${awayHtml()}${leavingHtml()}</div>`;
  }

  const entry = (list, id) => shown[list].find((x) => x.id === id);

  return {
    tools: () => `${button('covers-back', et('earlier_days'), { variant: 'ghost', icon: 'arrow-left', only: 'icon' })}<b class="os-range">${escapeHtml(`${formatDay(from, { short: true })} - ${formatDay(addDays(from, DAYS - 1))}`)}</b>`
      + `${button('covers-next', et('later_days'), { variant: 'ghost', icon: 'arrow-right', only: 'icon' })}${button('covers-today', et('today'), { variant: 'ghost' })}<span class="tf-toolbar-spacer"></span>`
      + `${app.isAdmin ? button('leave-menu', et('departure_menu'), { variant: 'ghost', icon: 'move' }) : ''}${button('add-cover', et('cover'), { icon: 'users' })}${button('add-absence', et('absence'), { variant: 'primary', icon: 'plus' })}`,
    draw() {
      if (shown) paint();
      read().catch((err) => {
        if (!shown) host.innerHTML = emptyHtml('alert', et('load_failed', { message: err.message || '' }));
      });
    },
    acts: {
      'covers-back': () => move(addDays(from, -STEP)),
      'covers-next': () => move(addDays(from, STEP)),
      'covers-today': () => move(mondayOf(app.today)),
      'leave-menu': (_, anchor) => openMenu(anchor, peopleMenu(app, app.accounts.filter((p) => !app.departureOf(p.key)), (key) => app.act('departure', key, anchor)), et('who_leaves')),
      'absence-menu': (id, anchor) => {
        const x = entry('absences', id);
        if (mine(x.userId)) openMenu(anchor, screen.covers.absenceMenu(x, anchor), absenceHeading(app.personName(`user:${x.userId}`), x));
        else app.toast(et('absence_not_yours'));
      },
      'cover-menu': (id, anchor) => {
        const x = entry('deputies', id);
        if (mine(x.userId)) openMenu(anchor, screen.covers.coverMenu(x, anchor), coverHeading(x));
        else app.toast(et('cover_not_yours'));
      },
    },
  };
}
