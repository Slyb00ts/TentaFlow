// ===== File: modules/project-service/settings.js - the times of the contract, the working hours and the days off of service reports =====
//
// Only the owner of the project changes them, because they move the deadlines of both sides; every
// change stays in the history below, with what was there before.

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import { openEditWindow } from '/js/lib/actions/index.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import { CATEGORIES } from './parts.js';
import { T, dayText, errorText, hoursText, isoDayMs, whenText } from './words.js';

const AMOUNTS = ['reaction', 'repair', 'workaround', 'workaroundLasts'];
const UNITS = ['working_hours', 'working_days', 'calendar_days'];
const WEEKDAYS = [1, 2, 3, 4, 5, 6, 7];

const amountText = (terms, name) => T(`unit.${terms.unit}`, { n: terms[name] });
const weekdayText = (weekday) => dateTimeFormat(uiLocale(), { weekday: 'short' }).format(isoDayMs(`2031-11-${23 + weekday}`));
const hourOf = (minute) => `${String(Math.floor(minute / 60)).padStart(2, '0')}:${String(minute % 60).padStart(2, '0')}`;
const minuteOf = (text) => {
  const [hour, minute] = text.split(':').map(Number);
  return hour * 60 + minute;
};
const dayOffText = ({ date, reason }, nowMs) => T('settings.day_off', { day: dayText(isoDayMs(date), nowMs), reason });

/** What one change of the settings did, a sentence for each thing that is different. */
export function changeLines({ before, after }, nowMs) {
  const lines = [];
  for (const category of CATEGORIES) {
    for (const name of AMOUNTS) {
      const [from, to] = [before, after].map((settings) => amountText(settings[category], name));
      if (from !== to) lines.push(T('settings.changed', { what: `${T(`category.${category}_name`)}, ${T(`settings.${name}`).toLocaleLowerCase()}`, from, to }));
    }
  }
  const [hoursBefore, hoursAfter] = [before, after].map((settings) => hoursText(settings.calendar));
  if (JSON.stringify(before.calendar.weeklyWindows) !== JSON.stringify(after.calendar.weeklyWindows)) {
    lines.push(T('settings.changed', { what: T('settings.hours'), from: hoursBefore, to: hoursAfter }));
  }
  const inBoth = (days, day) => days.some((other) => other.date === day.date && other.reason === day.reason);
  const [offBefore, offAfter] = [before, after].map((settings) => settings.calendar.manualDaysOff);
  for (const day of offAfter) if (!inBoth(offBefore, day)) lines.push(T('settings.day_added', { day: dayOffText(day, nowMs) }));
  for (const day of offBefore) if (!inBoth(offAfter, day)) lines.push(T('settings.day_removed', { day: dayOffText(day, nowMs) }));
  return lines;
}

/** The name over a value shows only on a phone, where the row of headings has no room. */
const cellHtml = (name, value) => `<div><small aria-hidden="true">${escapeHtml(T(`settings.${name}`))}</small>${value}</div>`;

function termHtml(category, terms, canChange) {
  const label = (name) => escapeAttr(`${T(`category.${category}_name`)}, ${T(`settings.${name}`)}`);
  const cell = (name) => cellHtml(name, canChange
    ? `<tf-input type="number" min="1" max="365" value="${terms[name]}" data-category="${category}" data-amount="${name}" aria-label="${label(name)}"></tf-input>`
    : `<span>${terms[name]}</span>`);
  const unit = cellHtml('unit', canChange
    ? `<tf-select value="${terms.unit}" data-category="${category}" data-unit aria-label="${label('unit')}">${UNITS.map((id) => `<option value="${id}">${escapeHtml(T(`settings.unit_${id}`))}</option>`).join('')}</tf-select>`
    : `<span>${escapeHtml(T(`settings.unit_${terms.unit}`))}</span>`);
  return `<div class="sr-term is-${category}"><div><strong>${escapeHtml(T(`category.${category}_name`))}</strong><p>${escapeHtml(T(`category.${category}_means`))}</p></div>${AMOUNTS.map(cell).join('')}${unit}</div>`;
}

function hoursHtml(calendar, canChange) {
  if (!canChange) return `<p>${escapeHtml(hoursText(calendar))}</p>`;
  const [first] = calendar.weeklyWindows;
  const on = new Set(calendar.weeklyWindows.map((window) => window.weekday));
  return `<div class="sr-days" role="group" aria-label="${escapeAttr(T('settings.days'))}">${WEEKDAYS.map((weekday) => `<tf-checkbox data-weekday="${weekday}" label="${escapeAttr(weekdayText(weekday))}" ${on.has(weekday) ? 'checked' : ''}></tf-checkbox>`).join('')}</div>
    <div class="sr-two"><tf-input type="time" data-hour="from" label="${escapeAttr(T('settings.from'))}" value="${hourOf(first.startMinute)}"></tf-input><tf-input type="time" data-hour="to" label="${escapeAttr(T('settings.to'))}" value="${hourOf(first.endMinute)}"></tf-input></div>`;
}

function daysOffHtml(days, canChange, nowMs) {
  if (!days.length) return `<p class="sr-hint">${escapeHtml(T('settings.no_days_off'))}</p>`;
  return `<ul class="sr-off">${days.map((day) => `<li><strong>${escapeHtml(dayText(isoDayMs(day.date), nowMs))}</strong><span>${escapeHtml(day.reason)}</span>${canChange ? `<tf-button variant="ghost" size="sm" icon="trash" data-act="remove" data-date="${escapeAttr(day.date)}" aria-label="${escapeAttr(T('settings.remove_day'))}"></tf-button>` : ''}</li>`).join('')}</ul>`;
}

function historyHtml(changes, nowMs) {
  if (!changes.length) return `<p class="sr-hint">${escapeHtml(T('settings.no_changes'))}</p>`;
  return `<ul class="sr-changes">${changes.map((change) => `<li><header><strong>${escapeHtml(change.author)}</strong><time>${escapeHtml(whenText(change.atMs, nowMs))}</time></header>
    ${changeLines(change, nowMs).map((line) => `<p>${escapeHtml(line)}</p>`).join('')}</li>`).join('')}</ul>`;
}

const pageHtml = ({ settings, changes, open, canChange }, nowMs) => `
  <tf-button class="sr-back" variant="ghost" size="sm" icon="chevron-left" data-act="back" label="${escapeAttr(T('title'))}"></tf-button>
  <div class="sr-title"><h2>${escapeHtml(T('settings.title'))}</h2></div>
  <section class="sr-card"><h3>${escapeHtml(T('settings.times'))}</h3><p class="sr-hint">${escapeHtml(T(canChange ? 'settings.times_hint' : 'settings.owner_changes'))}</p>
    <div class="sr-term is-head"><span></span>${AMOUNTS.map((name) => `<span>${escapeHtml(T(`settings.${name}`))}</span>`).join('')}<span>${escapeHtml(T('settings.unit'))}</span></div>
    ${CATEGORIES.map((category) => termHtml(category, settings[category], canChange)).join('')}</section>
  <div class="sr-cols is-even">
    <section class="sr-card"><h3>${escapeHtml(T('settings.hours'))}</h3>${hoursHtml(settings.calendar, canChange)}<p class="sr-hint">${escapeHtml(T('settings.holidays'))}</p></section>
    <section class="sr-card"><div class="sr-cardhead"><h3>${escapeHtml(T('settings.days_off'))}</h3>${canChange ? `<tf-button variant="secondary" size="sm" icon="plus" data-act="add" label="${escapeAttr(T('settings.add_day'))}"></tf-button>` : ''}</div>
      <div data-part="days"></div><p class="sr-hint">${escapeHtml(T('settings.days_off_hint'))}</p></section></div>
  ${canChange ? `<tf-alert tone="danger" role="alert" data-part="error" hidden></tf-alert>
  <div class="sr-foot"><p>${escapeHtml(open ? T('settings.recount', { n: open }) : '')}</p><tf-button variant="ghost" data-act="back" label="${escapeAttr(I18n.t('actions.cancel'))}"></tf-button><tf-button variant="primary" size="lg" data-act="save" disabled label="${escapeAttr(T('settings.save'))}"></tf-button></div>` : ''}
  <section class="sr-card"><h3>${escapeHtml(T('settings.history'))}</h3>${historyHtml(changes, nowMs)}</section>`;

export function openSettings(ctx, host) {
  let settings = null;
  let canChange = false;
  const nowMs = Date.now();
  const part = (name) => host.querySelector(`[data-part="${name}"]`);
  host.innerHTML = `<div class="sr-loading">${escapeHtml(I18n.t('project_studio.loading'))}</div>`;

  const drawDays = () => { part('days').innerHTML = daysOffHtml(settings.calendar.manualDaysOff, canChange, nowMs); };
  const touched = () => {
    part('error').hidden = true;
    host.querySelector('[data-act="save"]').removeAttribute('disabled');
  };

  async function load() {
    try {
      const answer = await ctx.api.one('projectStudioServiceSettingsGetRequest', { projectId: ctx.projectId });
      if (!host.isConnected) return;
      ({ settings, canChange } = answer);
      host.innerHTML = pageHtml(answer, nowMs);
      drawDays();
    } catch (error) {
      if (host.isConnected) host.innerHTML = `<tf-alert tone="danger" message="${escapeAttr(errorText(error))}"></tf-alert>`;
    }
  }

  function addDay(button) {
    openEditWindow({
      title: T('settings.add_day'), submitLabel: T('settings.add_day'), anchor: button,
      fields: [
        { key: 'date', kind: 'date', label: T('settings.day'), required: true },
        { key: 'reason', kind: 'text', label: T('settings.reason'), required: true, maxLength: 60 },
      ],
      onSubmit: async (day) => {
        const { calendar } = settings;
        calendar.manualDaysOff = [...calendar.manualDaysOff.filter((other) => other.date !== day.date), day]
          .sort((a, b) => a.date.localeCompare(b.date));
        drawDays();
        touched();
      },
    });
  }

  async function save(button) {
    button.setAttribute('disabled', '');
    try {
      const { recounted } = await ctx.api.one('projectStudioServiceSettingsSaveRequest', { projectId: ctx.projectId, settings });
      toast(recounted ? T('settings.saved', { n: recounted }) : T('saved'), 'success');
      await load();
    } catch (error) {
      part('error').setAttribute('message', errorText(error));
      part('error').hidden = false;
      button.removeAttribute('disabled');
    }
  }

  host.addEventListener('input', (event) => {
    const field = event.target.closest('[data-amount]');
    if (!field) return;
    // An empty field is no time at all; what is out of range goes as it is, and the server says what may stand there.
    settings[field.dataset.category][field.dataset.amount] = Math.min(9999, Math.max(0, Math.trunc(Number(field.value) || 0)));
    touched();
  });
  host.addEventListener('change', (event) => {
    const unit = event.target.closest('[data-unit]');
    if (unit) settings[unit.dataset.category].unit = unit.value;
    const hours = event.target.closest('[data-weekday], [data-hour]');
    if (hours) {
      const [startMinute, endMinute] = ['from', 'to'].map((name) => minuteOf(host.querySelector(`[data-hour="${name}"]`).value || '0:00'));
      settings.calendar.weeklyWindows = [...host.querySelectorAll('[data-weekday][checked]')]
        .map((box) => ({ weekday: Number(box.dataset.weekday), startMinute, endMinute }));
    }
    if (unit || hours) touched();
  });
  host.addEventListener('click', (event) => {
    const button = event.target.closest('[data-act]');
    if (!button) return;
    const { act, date } = button.dataset;
    if (act === 'back') ctx.show('list');
    else if (act === 'add') addDay(button);
    else if (act === 'save') save(button);
    else if (act === 'remove') {
      settings.calendar.manualDaysOff = settings.calendar.manualDaysOff.filter((day) => day.date !== date);
      drawDays();
      touched();
    }
  });
  load();
}
