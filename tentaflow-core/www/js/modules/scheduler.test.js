// =============================================================================
// File: modules/scheduler.test.js
// Description: The Scheduler screen against the real Polish texts and
// components: a rule is chosen in fields and sent as the server stores it, a
// schedule reads in plain words, a refusal shows at its field, the last day of
// a short month is said on the page, and a schedule of another server says so.
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { ruleOf, timesInWords, timesOf } = await import('./scheduler/times.js');
const { default: Scheduler, readData } = await import('./scheduler.js');

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
const norm = (text) => String(text).replace(/\s+/g, ' ').trim();
const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;

const choices = [
  { target_type: 'flow', addon_id: '', action_id: 'f-1', display_name: 'Raport dzienny', description: '' },
  { target_type: 'addon_action', addon_id: 'rag', action_id: 'sync', display_name: 'sync', description: 'Pobiera zmiany.' },
];
const job = {
  id: 'j-1', name: 'Raport o siódmej', enabled: true, target_type: 'flow', target_addon_id: '', target_action_id: 'f-1',
  payload_json: '{"dni":7}', schedule_kind: 'cron', schedule_expr: '0 7 31 * *', timezone: zone, next_run_at: '2027-01-31T06:00:00+00:00',
  max_runtime_seconds: 1800, created_by_user_id: 'u-1', author_name: 'Anna Nowak', runs_here: true, node_name: 'serwer-a', last_run: null,
};
const run = (patch) => ({
  id: 'r-1', job_id: 'j-1', status: 'success', scheduled_for: '2027-01-04T06:00:00+00:00', started_at: '2027-01-04T06:00:05+00:00',
  finished_at: '2027-01-04T06:00:47+00:00', result_json: null, error: null, ...patch,
});

const real = ApiBinary.one;
let sent = [];

async function show(params, { jobs = [job], runs = [], refuse = null } = {}) {
  ApiBinary.one = async (kind, payload) => {
    sent.push([kind, payload]);
    if (refuse && kind === 'schedulerJobUpsertRequest') throw new Error(refuse);
    return {
      schedulerJobsListRequest: () => ({ jobsJson: JSON.stringify(jobs) }),
      schedulerActionsListRequest: () => ({ actionsJson: JSON.stringify(choices) }),
      schedulerRunsListRequest: () => ({ runsJson: JSON.stringify(runs) }),
      schedulerPreviewRequest: () => ({ starts: ['2027-01-31T06:00:00+00:00'] }),
      schedulerJobRunNowRequest: () => ({}),
      schedulerJobUpsertRequest: () => ({ jobJson: JSON.stringify({ id: 'j-1' }) }),
    }[kind]();
  };
  document.body.innerHTML = `<main>${Scheduler.render()}</main>`;
  await Scheduler.mount(params);
  await settle();
  const at = (selector) => document.querySelector(selector);
  return { at, field: (name) => at(`[data-f="${name}"]`), text: () => norm(document.querySelector('main').textContent) };
}

function choose(el, value) {
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
}

afterEach(() => {
  Scheduler.unmount();
  ApiBinary.one = real;
  document.body.innerHTML = '';
  sent = [];
});

test('every rule survives the way to the fields and back, and reads in plain words', () => {
  const words = (schedule_kind, schedule_expr, timezone = zone) => {
    const rule = { schedule_kind, schedule_expr };
    assert.deepEqual(ruleOf(timesOf(rule)), rule);
    return norm(timesInWords({ ...rule, timezone }));
  };
  assert.equal(words('cron', '5 7 * * *'), 'Codziennie o 07:05');
  assert.equal(words('cron', '0 7 * * 0,1,3'), 'pon., śr., niedz. o 07:00');
  assert.equal(words('cron', '30 18 15 * *'), '15. dnia miesiąca o 18:30');
  assert.equal(words('cron', '30 18 31 * *'), '31. dnia miesiąca (w krótszym ostatniego) o 18:30');
  assert.equal(words('interval', '15m'), 'Co 15 minut');
  assert.equal(words('interval', '1d'), 'Co 1 dzień');
  assert.match(words('once', '2027-01-04T06:00:00.000Z'), /^Raz, 4 sty 2027/);
  assert.match(words('cron', '0 7 * * *', zone === 'Asia/Tokyo' ? 'UTC' : 'Asia/Tokyo'), /^Codziennie o 07:00 \((Asia\/Tokyo|UTC)\)$/);
});

test('a flow on chosen days is sent as the server stores it, after what is missing was filled in', async () => {
  const page = await show({ flow: 'f-1' });
  assert.equal(page.field('name').value, 'Raport dzienny');
  choose(page.field('when'), 'weekly');
  for (const box of document.querySelectorAll('[data-weekday]')) box.checked = false;
  page.at('[data-act="save"]').click();
  await settle();
  assert.match(page.at('[data-role="problem"]').innerHTML, /Zaznacz przynajmniej jeden dzień tygodnia/);
  for (const weekday of [1, 4]) page.at(`[data-weekday="${weekday}"]`).checked = true;
  page.field('time').value = '06:30';
  page.field('data').value = 'Podsumuj wczorajszy dzień';
  page.at('[data-act="save"]').click();
  await settle();
  const saved = JSON.parse(sent.find(([kind]) => kind === 'schedulerJobUpsertRequest')[1].jobJson);
  assert.deepEqual(saved, {
    id: null, name: 'Raport dzienny', enabled: true, target_type: 'flow', target_addon_id: '', target_action_id: 'f-1',
    payload_json: '"Podsumuj wczorajszy dzień"', schedule_kind: 'cron', schedule_expr: '30 6 * * 1,4', timezone: zone,
    max_runtime_seconds: 1800, take_over: false,
  });
});

test('the page says what happens in a month without that day and when the next starts are', async () => {
  const page = await show({ job: 'j-1' });
  assert.match(page.at('[data-role="last-day"]').innerHTML, /nie ma 31\. dnia, uruchomi się ostatniego dnia miesiąca/);
  assert.equal(page.field('data').value, '{\n  "dni": 7\n}');
  choose(page.field('day'), '28');
  assert.equal(page.at('[data-role="last-day"]').innerHTML, '');
  await settle();
  const asked = sent.filter(([kind]) => kind === 'schedulerPreviewRequest').at(-1)[1];
  assert.deepEqual(asked, { scheduleKind: 'cron', scheduleExpr: '0 7 28 * *', timezone: zone });
  assert.match(page.at('[data-role="preview"]').textContent, /^Najbliższe starty: 31 sty 2027/);
});

test('a refusal of the server shows at its field, in words', async () => {
  const page = await show({ job: 'j-1' }, { refuse: 'scheduler.name' });
  page.at('[data-act="save"]').click();
  await settle();
  assert.match(page.field('name').getAttribute('error'), /najwyżej 128 znaków/);
});

test('the history says why a run was late, cut off or refused', async () => {
  const page = await show({ job: 'j-1' }, { runs: [
    run({ started_at: '2027-01-04T07:12:00+00:00', finished_at: '2027-01-04T07:12:30+00:00' }),
    run({ id: 'r-2', status: 'interrupted' }),
    run({ id: 'r-3', status: 'failed', error: 'scheduler.no_right' }),
    run({ id: 'r-4', status: 'skipped', started_at: null }),
  ] });
  const rows = [...document.querySelectorAll('.scheduler-runs li')].map((row) => norm(row.textContent));
  assert.match(rows[0], /serwer był wyłączony albo zajęty · trwało 30 s/);
  assert.match(rows[1], /serwer został wyłączony w trakcie/);
  assert.match(rows[2], /nie może uruchomić tego przepływu/);
  assert.match(rows[3], /poprzednie uruchomienie jeszcze trwało/);
  assert.deepEqual([...document.querySelectorAll('.scheduler-runs a')].map((a) => a.getAttribute('href')),
    ['#/events?correlation=r-1', '#/events?correlation=r-2']);
  assert.ok(page.at('[data-act="run"]'));
});

test('a run that starts while the page is open shows without a reload', async (t) => {
  const runs = [];
  const page = await show({ job: 'j-1' }, { runs });
  assert.match(page.text(), /Jeszcze się nie uruchomił/);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  page.at('[data-act="run"]').click();
  await t.waitFor(() => assert.equal(sent.filter(([kind]) => kind === 'schedulerRunsListRequest').length, 2));
  runs.push(run({}));
  t.mock.timers.tick(10_000);
  await t.waitFor(() => assert.match(norm(page.at('[data-role="runs"]').textContent), /Udane/));
});

test('a failed run names the block by its own name and says why in plain words', async () => {
  const failed = (error, step) => run({ status: 'failed', error, result_json: step ? JSON.stringify({ failed_step: step }) : null });
  const denied = 'external_service.denied: no permission to use the external service; an administrator grants it in the service settings';
  const notes = async (runs, jobs) => {
    await show({ job: 'j-1' }, { runs, ...(jobs ? { jobs } : {}) });
    return [...document.querySelectorAll('.scheduler-run-notes')].map((note) => norm(note.textContent).replace(/^trwało \d+ s · /, ''));
  };
  assert.deepEqual(await notes([
    failed(denied, { label: 'Pobierz listę', kind: 'external_service' }),
    failed(denied, { label: null, kind: 'external_service' }),
    failed('model unavailable', { label: 'Podsumuj', kind: 'llm' }),
    failed('flow id nie istnieje w DB', null),
  ]), [
    'Blok „Pobierz listę”: Brak prawa do usługi zewnętrznej. Administrator nadaje je w ustawieniach tej usługi.',
    'Blok „Wywołaj usługę”: Brak prawa do usługi zewnętrznej. Administrator nadaje je w ustawieniach tej usługi.',
    'Blok „Podsumuj” zakończył się błędem.',
    'Przepływ zakończył się błędem.',
  ]);
  Scheduler.unmount();
  const tool = { ...job, target_type: 'addon_action', target_addon_id: 'rag', target_action_id: 'sync' };
  assert.deepEqual(await notes([failed('brak miejsca', null)], [tool]), ['Dodatek zgłosił błąd: brak miejsca']);
  Scheduler.unmount();
  // An auditor gets the code without the sentence after it, and no text of an addon.
  assert.deepEqual(await notes([failed('external_service.denied:', { label: 'Pobierz listę', kind: 'external_service' })]),
    ['Blok „Pobierz listę”: Brak prawa do usługi zewnętrznej. Administrator nadaje je w ustawieniach tej usługi.']);
  Scheduler.unmount();
  assert.deepEqual(await notes([failed(null, null)], [tool]), ['Akcja dodatku zakończyła się błędem.']);
});

test('a schedule of another server is started there, and one the server keeps cannot be changed', async () => {
  const other = await show({ job: 'j-1' }, { jobs: [{ ...job, runs_here: false, node_name: 'serwer-b' }] });
  assert.match(other.at('tf-alert').getAttribute('title'), /uruchamia serwer serwer-b/);
  assert.equal(other.at('[data-act="run"]'), null);
  assert.ok(other.at('[data-act="take-over"]'));
  Scheduler.unmount();
  const fixed = await show({ job: 'j-1' }, { jobs: [{ ...job, created_by_user_id: 'system' }] });
  assert.equal(fixed.at('[data-act="save"]'), null);
  assert.ok(fixed.at('[data-act="run"]'));
});

test('data of a flow may be a text, of an addon action only a JSON object', () => {
  assert.equal(readData('flow', ' '), null);
  assert.equal(readData('flow', 'Zrób raport'), 'Zrób raport');
  assert.deepEqual(readData('flow', ' [1] '), [1]);
  assert.equal(readData('flow', '{"dni": '), undefined);
  assert.deepEqual(readData('addon_action', ''), {});
  assert.equal(readData('addon_action', '[1]'), undefined);
});

test('every code of the server has a text in every language', () => {
  const root = new URL('../../../src/scheduler/', import.meta.url);
  const source = ['mod.rs', 'action.rs'].map((name) => readFileSync(new URL(name, root), 'utf8')).join('\n');
  const codes = new Set([...source.matchAll(/Refused\("([a-z_]+)"\)/g)].map(([, code]) => code));
  assert.ok(codes.size >= 10);
  for (const language of ['de', 'en', 'es', 'fr', 'pl']) {
    const { scheduler } = JSON.parse(readFileSync(new URL(`../../i18n/${language}.json`, import.meta.url), 'utf8'));
    for (const code of [...codes, 'internal']) assert.ok(scheduler.error[code], `${language}: ${code}`);
    for (const status of ['running', 'success', 'failed', 'timeout', 'skipped', 'interrupted']) assert.ok(scheduler[`run_status_${status}`], `${language}: ${status}`);
  }
});

test('the settings of a flow name its schedules to an administrator only', async () => {
  const { buildSchedulesSection } = await import('./flows-builder/schedules.js');
  const seen = async (role) => {
    ApiBinary.one = async (kind) => (kind === 'authMeRequest' ? { role }
      : { jobsJson: JSON.stringify([job, { ...job, id: 'j-2', name: 'Inny przepływ', target_action_id: 'f-2' }]) });
    const part = buildSchedulesSection('f-1');
    document.body.append(part);
    await settle();
    return part;
  };
  assert.equal((await seen('user')).hidden, true);
  const part = await seen('admin');
  assert.equal(part.hidden, false);
  assert.deepEqual([...part.querySelectorAll('tf-button')].map((button) => norm(button.textContent)),
    ['Raport o siódmej: 31. dnia miesiąca (w krótszym ostatniego) o 07:00', 'Ustaw harmonogram']);
});

test('who only reads sees the schedule and nothing that would change it', async () => {
  document.body.setAttribute('data-read-only', '');
  try {
    const page = await show({ job: 'j-1' }, { jobs: [{ ...job, payload_json: '' }] });
    assert.ok(page.field('name').hasAttribute('disabled') && page.field('kind').hasAttribute('disabled'));
    assert.equal(page.field('data'), null);
    const buttons = [...document.querySelectorAll('tf-button')].filter((button) => !button.hasAttribute('data-write'));
    assert.deepEqual(buttons.map((button) => button.dataset.act), ['back']);
  } finally {
    document.body.removeAttribute('data-read-only');
  }
});
