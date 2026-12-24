// =============================================================================
// File: modules/takeout.test.js
// Description: The takeout of all data against the real Polish texts: whether
// it fits is said before the start, the start sends the shown place, the
// progress names what is whole and what is being written, and a new takeout does
// not give up an unfinished one without asking.
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.Document ??= window.Document;
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { default: Screen } = await import('./takeout.js');
const { WWW_ROOT } = await import('./tentabus/_test-setup.js');

const GB = 1024 ** 3;
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
const norm = (text) => String(text).replace(/\s+/g, ' ').trim();
const at = (selector) => document.querySelector(selector);
const text = (selector = 'main') => norm(at(selector).textContent);
const click = async (selector) => {
  at(selector).dispatchEvent(new MouseEvent('click', { bubbles: true }));
  await settle();
};

const part = (name, expected, patch = {}) => ({ part: name, expected: expected * GB, written: 0, files: 0, whole: false, ...patch });
const survey = { parts: [part('people', 0.01), part('files', 412), part('models', 0)], people: 38, unknown: 0 };
const place = { folder: '/mnt/dysk/tentaflow-2026-12-24', room: 900 * GB, keepsRights: true };
const working = {
  phase: 'writing', problem: null, folder: place.folder, startedBy: 'Marek Sikora', startedAt: '2026-12-24T08:00:00Z', endedAt: null,
  parts: [part('people', 0.01, { written: 5 * 1024 ** 2, files: 4, whole: true }), part('files', 412, { written: 100 * GB, files: 80 })],
  file: 'pracownia/preparat.tiff', filePart: 'files', fileBytes: 3 * GB, checkedBytes: 0, secondsLeft: 4800, missed: 0,
};

const real = { one: ApiBinary.one, action: ApiBinary.action };
let sent = [];

async function show({ takeout = null, ...answers } = {}) {
  const given = { takeoutPlaceRequest: { place }, takeoutSurveyRequest: { survey }, ...answers };
  ApiBinary.one = async (kind) => {
    if (kind === 'takeoutStatusRequest') return { takeout };
    if (given[kind] instanceof Error) throw given[kind];
    return given[kind];
  };
  ApiBinary.action = async (...request) => {
    sent.push(request);
    return { takeout: working };
  };
  document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
  await Screen.mount();
  await settle();
}

afterEach(() => {
  if (at('main')) Screen.unmount();
  Object.assign(ApiBinary, real);
  document.body.innerHTML = '';
  sent = [];
});

test('before the start: what goes, what stays, whether it fits', async () => {
  await show();
  assert.match(text('.takeout-where'), /tentaflow-2026-12-24 ?Zmieści się\. Potrzeba około 412 GB, wolne jest 900 GB\./);
  assert.match(text('.takeout-open'), /nie będą zaszyfrowane/);
  assert.doesNotMatch(text('.takeout-open'), /innymi kontami/);
  assert.deepEqual([...document.querySelectorAll('.takeout-list strong')].map((name) => norm(name.textContent)), ['Pliki z Magazynu danych', 'Ludzie i role']);
  assert.match(text('.takeout-stays'), /Prywatne rozmowy i notatki 38 osób/);

  await click('[data-act="start"]');
  assert.deepEqual(sent, [['takeoutStartRequest', { folder: place.folder, language: 'pl' }]]);
  assert.equal(text('h1'), 'Zabieramy dane');
});

test('a disk that is too small, or cannot hide files, is said before the start', async () => {
  await show({ takeoutPlaceRequest: { place: { ...place, room: 100 * GB, keepsRights: false } } });
  assert.match(text('.takeout-where'), /Nie zmieści się\..*Wybierz inny dysk\./);
  assert.match(text('.takeout-open'), /nie potrafi ukryć plików przed innymi kontami/);
  assert.ok(at('[data-act="start"]').hasAttribute('disabled'));
});

test('a place that is refused is said in words, with a way to another one', async () => {
  await show({ takeoutPlaceRequest: new Error('takeout_no_writing') });
  assert.match(text('.takeout-hero'), /Serwer nie może tu zapisywać/);
  assert.ok(at('[data-act="choose"]') && !at('[data-act="start"]'));
});

test('during the work: how far, what is whole and what is being written', async () => {
  await show({ takeout: working });
  assert.equal(text('.takeout-big'), '103 GB z 412 GB');
  assert.equal(text('.takeout-left'), 'Zostało około 1 godz. 20 min');
  assert.equal(text('.takeout-list .is-done'), 'Ludzie i role5 MB');
  assert.match(text('.takeout-list .is-now'), /teraz: pracownia\/preparat\.tiff 103 GB z 412 GB/);
  await click('[data-act="pause"]');
  assert.deepEqual(sent, [['takeoutPauseRequest', {}]]);
  assert.ok(at('[data-act="pause"]').hasAttribute('disabled'), 'asked once is enough');
});

test('a new takeout asks before it gives up an unfinished one', async () => {
  await show({ takeout: { ...working, phase: 'stopped', problem: 'no_space', secondsLeft: null, filePart: null, fileBytes: 0 } });
  assert.equal(text('.takeout-left'), 'Na dysku skończyło się miejsce. Zwolnij trochę i wznów.');
  await click('[data-act="anew"]');
  assert.match(text('.takeout-unfinished'), /nie jest skończone/);
  await click('[data-act="start"]');
  assert.match(text('tf-window'), /jest już 100 GB.*nie da się już dokończyć/);
  await click('tf-window [data-action="cancel"]');
  assert.deepEqual(sent, []);
  await click('[data-act="back"]');
  assert.equal(text('h1'), 'Zabieranie danych stanęło');
  await click('[data-act="resume"]');
  assert.deepEqual(sent, [['takeoutResumeRequest', {}]]);
});

test('every name and reason the server can send has words in each language', () => {
  const server = (file) => readFileSync(`${WWW_ROOT}/../src/${file}`, 'utf8');
  const codes = (file, pattern) => [...server(file).matchAll(pattern)].map(([, code]) => code);
  const [folders] = /fn folder[\s\S]*?\n    }/.exec(server('services/takeout/tables/mod.rs'));
  const wanted = {
    part: [...folders.matchAll(/=> "([a-z]+)"/g)].map(([, code]) => code),
    missed: codes('services/takeout/state.rs', /Self::\w+ => \(\s*"([a-z_]+)",/g),
    problem: [...codes('services/takeout/run.rs', /Self::\w+ => "([a-z_]+)",/g).filter((code) => code !== 'paused'), 'internal'],
    refused: [...codes('services/takeout/place.rs', /Self::\w+ => "([a-z_]+)",/g), ...codes('dispatch/takeout.rs', /ProtocolErrorCode::\w+, "([a-z]+)"/g), 'internal'],
  };
  assert.deepEqual(Object.values(wanted).map((list) => list.length > 3), [true, true, true, true], 'the lists are read');
  for (const language of ['pl', 'en', 'de', 'es', 'fr']) {
    const { takeout } = JSON.parse(readFileSync(`${WWW_ROOT}/i18n/${language}.json`, 'utf8'));
    for (const [group, list] of Object.entries({ ...wanted, part_hint: wanted.part })) {
      assert.deepEqual(list.filter((code) => !takeout[group][code]), [], `${language}: ${group}`);
    }
  }
});
