// =============================================================================
// File: modules/settings-tls.test.js
// Description: Settings -> TLS against the real Polish texts and components:
// what an administrator reads about the certificate in use, that a refused one
// leaves the old one on the screen with the reason in words, and that a taken
// one shows up at once. Every reason the server can give has a text in every
// language.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.Document ??= window.Document;
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const Tls = await import('./settings-tls.js');

const norm = (s) => String(s).replace(/\s+/g, ' ').trim();
const settle = () => new Promise((r) => setTimeout(r, 15));
const day = (text) => Date.parse(`${text}T12:00:00`);

const automatic = {
  automatic: true, subject: 'rejestracja', issuer: 'rejestracja', names: ['rejestracja', '10.20.0.5'],
  notBeforeMs: day('2026-12-01'), notAfterMs: day('2037-12-01'), sha256: 'ab12cd', uncoveredNames: [], problem: null,
  ports: [{ kind: 'console', name: '', address: '0.0.0.0:8090', ownCertificate: false }],
};
const hospital = {
  ...automatic, automatic: false, subject: 'konsola.szpital.example', issuer: 'Szpital CA', names: ['konsola.szpital.example'],
  notAfterMs: day('2027-06-30'),
  ports: [
    { kind: 'console', name: '', address: '0.0.0.0:8090', ownCertificate: false },
    { kind: 's3', name: 'Obrazy', address: '0.0.0.0:9000', ownCertificate: false },
    { kind: 's3', name: 'Archiwum', address: '0.0.0.0:9010', ownCertificate: true },
  ],
};

const real = { one: ApiBinary.one, action: ApiBinary.action };
const sent = [];

async function open(answers) {
  const answer = async (kind, payload) => {
    sent.push([kind, payload]);
    const given = answers[kind];
    if (given instanceof Error) throw given;
    return given;
  };
  ApiBinary.one = answer;
  ApiBinary.action = answer;
  document.body.innerHTML = '<main id="main"></main>';
  const host = document.getElementById('main');
  await Tls.loadTlsTab();
  host.innerHTML = Tls.renderTlsTab();
  Tls.bindTlsTab(host);
  return host;
}

function pick(host, id, file) {
  host.querySelector(id).dispatchEvent(new window.CustomEvent('change', { detail: { files: [file] } }));
}
const pem = (text) => ({ size: text.length, text: async () => text });

async function upload(host) {
  pick(host, '#tls-cert-file', pem('CERT'));
  pick(host, '#tls-key-file', pem('KEY'));
  host.querySelector('#tls-save').click();
  await settle();
}

afterEach(() => {
  Object.assign(ApiBinary, real);
  document.body.innerHTML = '';
  sent.length = 0;
});

test('the certificate in use, from whom and until when', async () => {
  const host = await open({ tlsStatusRequest: hospital });
  const summary = norm(host.querySelector('#tls-summary').textContent);
  assert.match(summary, /Wgrany przez administratora/);
  assert.match(summary, /Wystawca\s*Szpital CA/);
  assert.match(summary, /Ważny do\s*2027-06-30/);
  assert.match(summary, /Używają go\s*konsola i API \(0\.0\.0\.0:8090\), magazyn Obrazy \(0\.0\.0\.0:9000\)/);
  assert.match(summary, /Własny certyfikat mają\s*magazyn Archiwum/);
  assert.equal(host.querySelector('#tls-problem'), null);
  assert.ok(host.querySelector('#tls-reset'));
});

test('a server with its own certificate has nothing to go back to', async () => {
  const host = await open({ tlsStatusRequest: automatic });
  assert.match(norm(host.textContent), /ostrzegają przy pierwszym wejściu/);
  assert.equal(host.querySelector('#tls-reset'), null);
});

test('names the certificate does not cover are a warning, a broken stored one an error', async () => {
  let host = await open({ tlsStatusRequest: { ...hospital, uncoveredNames: ['rejestracja'] } });
  assert.match(host.querySelector('#tls-uncovered').getAttribute('message'), /rejestracja/);
  assert.equal(host.querySelector('#tls-uncovered').getAttribute('tone'), 'warning');

  host = await open({ tlsStatusRequest: { ...automatic, problem: { code: 'key_mismatch', name: '', atMs: 0 } } });
  assert.match(host.querySelector('#tls-problem').getAttribute('message'), /nie pasuje do tego certyfikatu/);
  assert.ok(host.querySelector('#tls-reset'), 'the way out of a broken file');
});

test('a refused certificate says why and leaves the old one', async () => {
  const refused = { code: 'expired', name: 'konsola.szpital.example', atMs: day('2026-01-31') };
  const host = await open({ tlsStatusRequest: automatic, tlsCertificateSetRequest: { refused, status: automatic } });
  assert.ok(host.querySelector('#tls-save').hasAttribute('disabled'), 'nothing to send yet');
  await upload(host);
  assert.deepEqual(sent.at(-1), ['tlsCertificateSetRequest', { certPem: 'CERT', keyPem: 'KEY' }]);
  const alert = host.querySelector('#tls-refused tf-alert');
  assert.match(alert.getAttribute('message'), /„konsola\.szpital\.example” stracił ważność 2026-01-31/);
  assert.match(norm(host.querySelector('#tls-summary').textContent), /Automatyczny/);
  assert.equal(host.querySelector('#tls-save').hasAttribute('disabled'), false, 'another try is possible');
});

test('a taken certificate is on the screen at once', async () => {
  const host = await open({ tlsStatusRequest: automatic, tlsCertificateSetRequest: { refused: null, status: hospital } });
  await upload(host);
  assert.match(norm(host.querySelector('#tls-summary').textContent), /Szpital CA/);
  assert.equal(host.querySelector('#tls-refused tf-alert'), null);
});

const card = (kind, ...ipv4Addrs) => ({ kind, ipv4Addrs, isUp: true });

test('going back to automatic says until when the name of the server does not work and what to use instead', async () => {
  const cards = [card('loopback', '127.0.0.1'), card('docker', '172.17.0.1'), card('ethernet', '10.20.0.5'), { ...card('ethernet', '10.20.0.6'), isUp: false }];
  const ask = async (certificate, networkInterfacesListRequest) => {
    const host = await open({ tlsStatusRequest: certificate, networkInterfacesListRequest, tlsCertificateResetRequest: { status: automatic } });
    host.querySelector('#tls-reset').click();
    await settle();
    return norm(document.querySelector('tf-window [slot="body"]').textContent);
  };
  const inDays = (days) => Date.now() + days * 86_400_000;
  const iso = (ms) => { const d = new Date(ms); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((n) => String(n).padStart(2, '0')).join('-'); };

  let said = await ask({ ...hospital, notAfterMs: inDays(90) }, { interfaces: cards });
  assert.ok(said.includes(`po nazwie serwera, nie wejdzie po niej do ${iso(inDays(90))}`), said);
  assert.match(said, /po adresie IP serwera: https:\/\/10\.20\.0\.5(:\d+)?$/);
  document.querySelector('tf-window').dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  await settle();
  assert.equal(sent.at(-1)[0], 'tlsCertificateResetRequest');

  // Browsers are told a year at most.
  said = await ask({ ...hospital, notAfterMs: inDays(1500) }, new Error('no list'));
  assert.ok(said.includes(`do ${iso(inDays(365))}`), said);
  assert.match(said, /po adresie IP serwera, nie po nazwie\.$/);
  // The one address the console listens on is the one to use.
  const ports = [{ kind: 'console', name: '', address: '10.20.0.7:8090', ownCertificate: false }];
  assert.match(await ask({ ...hospital, notAfterMs: inDays(9), ports }, { interfaces: cards }), /serwera: https:\/\/10\.20\.0\.7(:\d+)?$/);

  // No browser remembers an expired certificate, or an address.
  for (const certificate of [{ ...hospital, notAfterMs: inDays(-1) }, { ...hospital, notAfterMs: inDays(9), names: ['10.20.0.5', '::1'] }]) {
    assert.doesNotMatch(await ask(certificate, { interfaces: cards }), /po nazwie|adresie IP/);
  }
});

test('a file far too big for a certificate never leaves the browser', async () => {
  const host = await open({ tlsStatusRequest: automatic });
  pick(host, '#tls-cert-file', { size: 3e9, text: async () => assert.fail('read a file of gigabytes') });
  pick(host, '#tls-key-file', pem('KEY'));
  host.querySelector('#tls-save').click();
  await settle();
  assert.match(host.querySelector('#tls-refused tf-alert').getAttribute('message'), /nie jest certyfikatem w formacie PEM/);
  assert.equal(sent.length, 1);
});

test('a server that does not answer is no server without a certificate', async () => {
  const quiet = console.error;
  console.error = () => {};
  const host = await open({ tlsStatusRequest: new Error('offline') });
  console.error = quiet;
  assert.ok(host.querySelector('#tls-retry'));
  assert.equal(host.querySelector('#tls-save'), null);
});

test('every reason of the server has a text in every language', () => {
  const source = readFileSync(new URL('../../../src/api/tls_check.rs', import.meta.url), 'utf8')
    + readFileSync(new URL('../../../src/api/tls_store.rs', import.meta.url), 'utf8');
  const codes = new Set([
    ...[...source.matchAll(/Problem::(?:new|of)\(\s*"([a-z_]+)"/g)].map((m) => m[1]),
    ...[...source.matchAll(/=> \("([a-z_]+)", (?:from|until)\)/g)].map((m) => m[1]),
  ]);
  assert.ok(codes.size >= 14, `found only ${[...codes]}`);
  for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
    const { problem } = JSON.parse(readFileSync(new URL(`../../i18n/${lang}.json`, import.meta.url), 'utf8')).settings.tls;
    assert.deepEqual(Object.keys(problem).sort(), [...codes].sort(), lang);
  }
});
