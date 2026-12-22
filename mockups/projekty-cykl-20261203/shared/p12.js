// ===== File: p12.js - P12 Sprawa PSIRT SEC-2026-014 (confidential) and the closed severe incident INC-2026-003 =====
// A CRA clock band (axis with the 24 h / 72 h / final report goals and the recorded moment of awareness) stays on top; under it
// four views: Przegląd, Zgłoszenie SRP (fields in English, copy per field, "Oznacz jako wysłane" with the confirmation number),
// Procedura (shared diagram viewer PJ.diagramView with the deadline legend) and Powiadomienia (clients from installations, CSAF advisory).
// Scenes: domyslna (SEC-2026-014, signed in: Joanna Mazur, Security / PSO), incydent (INC-2026-003, closed 20.11),
// lista (every case of the organisation, confidential ones too; "Organizacja → PSIRT" leads here), nowa (registration), zamknij (review after the fact).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), isInc = sc.scene === 'incydent', isList = ['lista', 'nowa', 'zamknij'].indexOf(sc.scene) >= 0;
  PJ.setMe('jm');
  var body = doc.querySelector('[data-p12="body"]'), tool = doc.querySelector('[data-p12="tool"]');
  var toMin = D.time.toMin, NOW = D.NOW;
  var p14 = D.psirt.filter(function (x) { return x.key === 'SEC-2026-014'; })[0];
  function contactOf(cid) { return D.client(cid).contacts.filter(function (c) { return c.role === 'bezpieczeństwa'; })[0]; }

  // =============================================================================
  // The two cases from PJ_DATA: SEC-2026-014 (psirt) and INC-2026-003 (incidents: closed, so 0 instances in progress)
  // =============================================================================
  var SEC = {
    key: p14.key, title: p14.title, proc: p14.proc, step: p14.step, allDone: false, kicker: 'Sprawa PSIRT',
    chips: PJ.confBadge() + PJ.st('bad', 'High · CVSS 8,1') + PJ.st('bad', 'aktywnie wykorzystywana') + '<span class="pj-key">' + p14.cve + '</span><span class="pj-muted">zarezerwowany</span>',
    axis: { from: '2026-12-02T08:00', brk: '2026-12-05T13:00', to: '2026-12-17T06:00' },
    marks: [
      { at: p14.awareness, label: 'Powzięcie wiedzy 09:40', tone: 'start', row: 0, tip: 'Powzięcie wiedzy 02.12 09:40, zapisała Joanna Mazur' },
      { at: p14.clocks.early.met.at, label: 'Wczesne ostrzeżenie wysłane', tone: 'ok', row: 1, tip: '02.12 16:05 · ' + p14.clocks.early.receipt },
      { at: '2026-12-02T18:30', label: 'Środek zaradczy: reguła WAF', tone: 'fix', row: 2, tip: p14.clocks.final.from }
    ],
    goals: [
      { id: 'early', h: '24 h', name: 'Wczesne ostrzeżenie', def: p14.clocks.early, sentAt: p14.clocks.early.met.at, ref: p14.clocks.early.receipt, basis: 'art. 14 ust. 2 lit. a · od powzięcia wiedzy' },
      { id: 'report', h: '72 h', name: 'Zgłoszenie podatności', def: p14.clocks.report, bind: 'psirt.reportLeft', basis: 'art. 14 ust. 2 lit. b · od powzięcia wiedzy' },
      { id: 'final', h: '14 dni', name: 'Raport końcowy', def: p14.clocks.final, bind: 'psirt.finalLeft', basis: '14 dni od środka zaradczego (02.12 18:30)' }
    ],
    awareness: { at: p14.awareness, by: 'jm', recorded: '2026-12-02T10:05',
      text: 'SOC Energetyka przesłał 02.12 08:55 logi WAF z trzema udanymi eksportami zbiorczymi raportów przez konto bez zakresu reports.export. O 09:40 odtworzyłam obejście autoryzacji na środowisku test-2.4.3: to rozsądna pewność, że podatność jest aktywnie wykorzystywana.',
      basis: 'Wytyczne Komisji C/2026/6013 pkt 211-215: wiedza = rozsądna pewność po niezwłocznej wstępnej ocenie.', source: 'zgłoszenie SOC Energetyka (e-mail na security@solutio.pl, 02.12 08:55)' },
    srp: [
      { id: 'early', name: 'Early warning', pl: 'Wczesne ostrzeżenie', goal: 'early', fields: [
        ['Product name and version', 'produkt i wersje', 'Solutio NextApp (DCIM, building management and BMS software): 2.3.0-2.3.9, 2.4.0-2.4.3, 2.5.0-rc.1-rc.2'],
        ['CVE ID', 'identyfikator CVE', 'CVE-2026-50114 (reserved)'],
        ['Actively exploited vulnerability', 'aktywne wykorzystanie', 'Yes. Exploitation observed by a customer SOC on 2026-12-01.'],
        ['Member States concerned', 'państwa członkowskie', 'Poland (PL)']] },
      { id: 'report', name: '72-hour notification', pl: 'Zgłoszenie podatności 72 h', goal: 'report', fields: [
        ['CVE ID', 'identyfikator CVE', 'CVE-2026-50114 (reserved by Solutio, published together with the advisory after the fixes)'],
        ['EUVD ID', 'identyfikator EUVD', 'Not yet assigned'],
        ['Product and affected versions', 'produkt i wersje', 'Solutio NextApp (DCIM, building management and BMS software), versions 2.3.0-2.3.9 and 2.4.0-2.4.3, release candidates 2.5.0-rc.1 and 2.5.0-rc.2. Not affected: TentaFlow (component not present).'],
        ['Severity and impact', 'ważność i wpływ', 'High, CVSS v3.1 8.1 (AV:N/AC:L/PR:L/UI:N/S:U/C:H/I:H/A:N). An authenticated user without the reports.export permission can call the bulk export endpoint /api/v3/reports/export and obtain reports of other organisational units, including building, rack and energy data, and can schedule export jobs on their behalf.'],
        ['Nature of the exploit and vulnerability', 'charakter podatności', 'Missing authorization check on the bulk export endpoint: the export scope is verified only for single-report export. Exploitation requires a valid low-privilege account.'],
        ['Information on the malicious actor', 'informacje o atakującym', 'Detected by the customer SOC on 2026-12-01 in WAF logs: three bulk export requests from one internal account with phished credentials, from two external IP addresses. The actor is not identified; no indication of further spread.'],
        ['Corrective or mitigating measures taken', 'środki naprawcze i zaradcze', 'WAF rule blocking bulk export requests without the reports.export scope, made available to all customers on 2026-12-02 18:30 CET. Fix merged for line 2.5 (release 2.5.0 planned 2026-12-15); 2.4.4 planned 2026-12-10; 2.3.10 planned 2026-12-11.'],
        ['Measures users can take', 'środki dla użytkowników', 'Apply the WAF rule from the security notice; rotate passwords and API tokens of accounts with report access; review exports in the audit log since 2026-11-01; update to 2.4.4, 2.3.10 or 2.5.0 when available.'],
        ['Member States concerned', 'państwa członkowskie', 'Poland (PL). The product is made available in Poland only.'],
        ['Sensitivity of the information', 'wrażliwość informacji', 'Not for further dissemination until the fixes are published (planned 2026-12-15).']] },
      { id: 'final', name: 'Final report', pl: 'Raport końcowy', goal: 'final', fields: [
        ['Description of the vulnerability, severity and impact', 'opis, ważność i wpływ', 'High, CVSS v3.1 8.1. Missing authorization check on bulk report export in Solutio NextApp 2.3.0-2.3.9 and 2.4.0-2.4.3 allowed authenticated users to export reports of other organisational units.'],
        ['Information on the malicious actor', 'informacje o atakującym', 'One internal account with phished credentials used from two external IP addresses on 2026-12-01; no further activity after the WAF rule.', 'po zamknięciu analizy SOC'],
        ['Details of the security update and corrective measures', 'aktualizacja i środki naprawcze', 'Fixed in 2.4.4 (2026-12-10), 2.3.10 (2026-12-11) and 2.5.0 (2026-12-15). Advisory SOLUTIO-SA-2026-014 in CSAF 2.0 with VEX status for TentaFlow (not_affected, component_not_present).', 'po wydaniu 2.5.0']] }
    ],
    lines: [['2.5', 'ok', 'scalone', '2.5.0', '15.12', 'Energetyka (test 2.5.0-rc.2)'], ['2.4', 'info', 'w testach', '2.4.4', '10.12', 'Energetyka, Szpital (2.4.3)'], ['2.3', 'warn', 'w toku', '2.3.10', '11.12', 'Wodociągi (2.3.9)']],
    notify: p14.notify,
    advisory: { id: 'SOLUTIO-SA-2026-014', state: 'szkic', embargo: '15.12', tlp: 'embargo do publikacji 15.12, potem TLP:CLEAR' }
  };
  // INC-2026-003: dates, CRA clocks and the timeline come from PJ_DATA.incidents; the texts of the SRP fields are this screen's
  var I = D.incident('INC-2026-003');
  var INC = {
    key: I.key, title: I.title, proc: I.proc, step: I.step, allDone: I.allDone, kicker: 'Poważny incydent (CRA)', closed: F.date(I.closed),
    chips: PJ.confBadge() + PJ.st('ok', 'zamknięty ' + F.date(I.closed)) + PJ.st('muted', 'wszystkie terminy dotrzymane') + '<span class="pj-muted">art. 14 ust. 3-5</span>',
    axis: I.axis,
    marks: I.marks,
    goals: [
      { id: 'early', h: '24 h', name: 'Wczesne ostrzeżenie', def: I.clocks.early, sentAt: I.clocks.early.met.at, ref: I.clocks.early.receipt, basis: 'art. 14 ust. 4 lit. a · od powzięcia wiedzy' },
      { id: 'report', h: '72 h', name: 'Zgłoszenie incydentu', def: I.clocks.report, sentAt: I.clocks.report.met.at, ref: I.clocks.report.receipt, basis: 'art. 14 ust. 4 lit. b · od powzięcia wiedzy' },
      { id: 'final', h: '1 miesiąc', name: 'Raport końcowy', def: I.clocks.final, sentAt: I.clocks.final.met.at, ref: I.clocks.final.receipt, basis: '1 miesiąc od zgłoszenia 72 h (' + F.dt(I.clocks.report.met.at) + ')' }
    ],
    awareness: { at: I.awareness.at, by: I.awareness.by, recorded: I.awareness.recorded,
      text: 'Analiza logów runnera potwierdziła użycie skradzionego tokenu rejestracji i próbę zmiany definicji pipeline gałęzi release/2.4. Mogło to doprowadzić do wprowadzenia złośliwego kodu do produktu, więc incydent jest poważny (art. 14 ust. 5 lit. b).',
      basis: 'Wytyczne Komisji C/2026/6013 pkt 211-215: wiedza = rozsądna pewność po niezwłocznej wstępnej ocenie.', source: 'alert monitoringu infrastruktury CI (14.10 07:55) i ocena PSO' },
    srp: [
      { id: 'early', name: 'Early warning', pl: 'Wczesne ostrzeżenie', goal: 'early', fields: [
        ['Product concerned', 'produkt', 'Solutio NextApp: build and release infrastructure (self-hosted CI runner ci-runner-02)'],
        ['Suspected unlawful or malicious act', 'podejrzenie działania złośliwego', 'Yes. Unauthorised use of a stolen runner registration token.'],
        ['Member States concerned', 'państwa członkowskie', 'Poland (PL)']] },
      { id: 'report', name: 'Incident notification', pl: 'Zgłoszenie incydentu 72 h', goal: 'report', fields: [
        ['Nature of the incident', 'charakter incydentu', 'Unauthorised access to a CI runner building Solutio NextApp, with an attempted change of the release/2.4 pipeline definition.'],
        ['Initial assessment', 'wstępna ocena', 'Severe incident under Art. 14(5)(b): it could have led to malicious code in the product. Signatures and provenance of releases 2.4.2 and 2.3.8 verified; no tampered artefact found.'],
        ['Corrective and mitigating measures taken', 'środki podjęte', 'Runner isolated on 2026-10-14 18:40, all registration and deploy tokens revoked, pipeline definitions restored from protected history, rebuild of the last releases compared bit by bit.'],
        ['Measures users can take', 'środki dla użytkowników', 'No action required; verify release signatures with the published cosign key when installing updates.'],
        ['Sensitivity of the information', 'wrażliwość informacji', 'Not for further dissemination.']] },
      { id: 'final', name: 'Final report', pl: 'Raport końcowy', goal: 'final', fields: [
        ['Detailed description, severity and impact', 'opis, ważność i wpływ', 'An attacker used a runner registration token exposed in a CI job log to register a rogue runner and attempted to modify the release/2.4 pipeline. The change was blocked by branch protection; no release was affected.'],
        ['Type of threat or root cause', 'zagrożenie lub przyczyna', 'Root cause: registration token stored in an unprotected, unmasked CI variable and printed in a job log.'],
        ['Applied and ongoing mitigating measures', 'środki zastosowane i trwające', 'Protected and masked CI variables, secret scanning on every push, signed builds with SLSA provenance (in progress, task NA-227).']] }
    ],
    notify: D.clients.map(function (c) { return { client: c.id, version: D.installs.filter(function (i) { return i.client === c.id && i.env === 'produkcja'; }).map(function (i) { return i.version; }).join(', '), state: 'wysłane 15.10 12:10' }; }),
    advisory: { id: I.advisory, state: 'opublikowany 16.10', embargo: null, tlp: 'TLP:CLEAR' }
  };
  var C = isInc ? INC : SEC;
  var state = { view: PJ.ui.get('view:' + (isInc ? 'inc' : 'sec'), 'przeglad'), stage: isInc ? 2 : 1, sent: {}, notified: {} };
  if (['przeglad', 'srp', 'procedura', 'powiadomienia'].indexOf(state.view) < 0) state.view = 'przeglad';
  var SEV_TONE = { Critical: 'bad', High: 'bad', Medium: 'warn', Low: 'muted' };
  var PRODUCTS = [['nextapp', 'NextApp'], ['tentaflow', 'TentaFlow']];
  var SOURCES = [['cvd', 'Badacz (CVD)', 'user', 'zgłoszenie na security@solutio.pl albo z security.txt'], ['klient', 'Klient', 'building', 'e-mail lub telefon osoby z firmy klienta'],
    ['skaner', 'Skaner', 'shield', 'znalezisko z naszych skanerów, potwierdzone ręcznie'], ['upstream', 'Upstream', 'package', 'advisory opiekuna komponentu, który jest w produkcie']];
  var CLOSED = {}, LIST = null;
  if (isList) { LIST = listMode(); return; }

  // =============================================================================
  // CRA clock band
  // =============================================================================
  function goalState(g) {
    var s = state.sent[g.id];
    if (g.sentAt || s) return { done: true, at: g.sentAt || s.at, ref: g.ref || s.ref };
    return { done: false, c: D.time.clock(g.def) };
  }
  function axisX(iso) {
    var A = toMin(C.axis.from), K = toMin(C.axis.brk), B = toMin(C.axis.to), m = toMin(iso);
    return m <= K ? (m - A) / (K - A) * 68 : 72 + (m - K) / (B - K) * 28;
  }
  function bandHtml() {
    var aw = C.awareness, nowIn = toMin(NOW) <= toMin(C.axis.to);
    var goals = C.goals.map(function (g, i) {
      var gs = goalState(g), x = axisX(g.def.due);
      return '<span class="p12-goal' + (gs.done ? ' is-done' : ' is-' + gs.c.status) + (i === C.goals.length - 1 ? ' is-end' : '') + '" style="left:' + x.toFixed(2) + '%"><b>' + esc(g.h) + '</b><span>' + (gs.done ? 'wysłane ' + F.dt(gs.at) : F.dt(g.def.due)) + '</span></span>';
    }).join('');
    var marks = C.marks.map(function (m) { return '<span class="p12-mark is-' + m.tone + ' row-' + m.row + (m.end ? ' is-end' : '') + '" style="left:' + axisX(m.at).toFixed(2) + '%" data-tip="' + esc(m.tip) + '"><i></i><span>' + esc(m.label) + '</span></span>'; }).join('');
    var start = axisX(aw.at), cur = nowIn ? axisX(NOW) : 100;
    var cards = C.goals.map(function (g) {
      var gs = goalState(g), big, sub;
      if (gs.done) { big = '<span class="p12-gc-big is-ok">' + icon('check-circle') + 'dotrzymane</span>'; sub = 'wysłane ' + F.dt(gs.at) + ' · <button class="pj-key p12-copy-ref" type="button" data-copy="' + esc(gs.ref) + '" data-copy-label="Numer potwierdzenia skopiowany" data-tip="Numer potwierdzenia SRP">' + esc(gs.ref) + '</button>'; }
      else { big = '<span class="p12-gc-big is-' + gs.c.status + '"><span' + (g.bind ? ' data-bind="' + g.bind + '"' : '') + '>' + esc(F.dur(gs.c.left, '24/7')) + '</span></span>'; sub = 'termin <b>' + F.dt(g.def.due) + '</b>' + (g.id === 'report' && g.basis.indexOf('art. 14 ust. 2') === 0 ? '<span class="p12-srpwarn" data-tip-wide data-tip="SRP liczy dziś 72 h od złożenia wczesnego ostrzeżenia (do 05.12 16:05). Wiąże przepis: 72 h od powzięcia wiedzy, czyli ' + esc(F.dt(g.def.due)) + '.">' + icon('info', 'icon-sm') + 'z przepisu, nie z zegara SRP</span>' : ''); }
      return '<div class="p12-gc' + (gs.done ? ' is-done' : ' is-' + gs.c.status) + (g.id === 'report' && !gs.done ? ' is-next' : '') + '" role="button" tabindex="0" data-p12-goal="' + g.id + '"><span class="p12-gc-top"><b>' + esc(g.h) + '</b><span>' + esc(g.name) + '</span></span>' + big + '<span class="p12-gc-sub">' + sub + '</span><span class="p12-gc-basis">' + esc(g.basis) + '</span></div>';
    }).join('');
    return '<div class="p12-band-head"><span class="p12-band-title">' + icon('timer') + 'Zegar CRA · art. 14</span><span class="p12-aw" data-tip="' + esc(aw.text) + '" data-tip-wide>' + icon('flag') + 'Powzięcie wiedzy <b>' + F.dt(aw.at) + '</b> · zapisała ' + esc(D.person(aw.by).name) + ' ' + F.dt(aw.recorded) + '</span>' +
      '<button class="pj-link p12-aw-link" type="button" data-p12="aw">uzasadnienie</button><span class="pj-spacer"></span><span class="pj-muted p12-band-note">czas ciągły · koordynator ' + esc(p14.coordinator) + '</span></div>' +
      '<div class="p12-axis"><div class="p12-goals">' + goals + '</div><div class="p12-track"><i class="p12-tr-elapsed" style="left:' + start.toFixed(2) + '%;width:' + Math.max(0, cur - start).toFixed(2) + '%"></i>' +
      C.goals.map(function (g) { return '<i class="p12-tick' + (goalState(g).done ? ' is-done' : '') + '" style="left:' + axisX(g.def.due).toFixed(2) + '%"></i>'; }).join('') +
      '<i class="p12-break" style="left:68%"></i>' + (nowIn ? '<i class="p12-now" style="left:' + cur.toFixed(2) + '%"></i>' : '') + '</div>' +
      '<div class="p12-marks">' + marks + (nowIn ? '<span class="p12-mark is-now row-0" style="left:' + cur.toFixed(2) + '%"><i></i><span>Dziś 10:30</span></span>' : '') + '</div></div>' +
      '<div class="p12-cards">' + cards + '</div>';
  }

  // =============================================================================
  // Views
  // =============================================================================
  function overviewHtml() {
    var aw = C.awareness;
    var left = '<section class="p12-card p12-aw-box" data-p12="awbox"><div class="pj-sec-title">' + icon('flag') + 'Moment powzięcia wiedzy<span class="pj-spacer"></span><button class="pj-link" type="button" data-p12="aw-edit">' + icon('edit', 'icon-sm') + ' Zmień z uzasadnieniem</button></div>' +
      '<div class="p12-aw-time"><b>' + F.dt(aw.at) + '</b><span class="pj-muted">zapisała ' + esc(D.person(aw.by).name) + ' · ' + F.dt(aw.recorded) + '</span></div><p class="p12-aw-text">' + esc(aw.text) + '</p>' +
      '<dl class="pj-props"><dt>Źródło</dt><dd>' + esc(aw.source) + '</dd><dt>Podstawa</dt><dd>' + esc(aw.basis) + '</dd></dl></section>';
    if (isInc) {
      left += '<section class="p12-card"><div class="pj-sec-title">' + icon('alert') + 'Ocena, przyczyna i lekcje</div><dl class="pj-props">' +
        '<dt>Wpływ</dt><dd>Podpisy i provenance wydań 2.4.2 i 2.3.8 zweryfikowane; ponowny build porównany bit po bicie. Żadne wydanie nie zostało zmienione.</dd>' +
        '<dt>Przyczyna</dt><dd>Token rejestracji runnera w niechronionej, niemaskowanej zmiennej CI, wypisany w logu zadania.</dd>' +
        '<dt>Ograniczenie</dt><dd>Runner odłączony 14.10 18:40, tokeny unieważnione, definicje pipeline przywrócone z chronionej historii.</dd>' +
        '<dt>Lekcje</dt><dd>Zmienne chronione i maskowane · skan sekretów przy każdym push · podpis i provenance wydań: <button class="pj-link" type="button" data-open-tab="task:NA-227">NA-227</button></dd>' +
        '<dt>PSIRT</dt><dd>Przyczyna nie była podatnością produktu: sprawa PSIRT nie powstała.</dd></dl></section>';
    } else {
      left += '<section class="p12-card"><div class="pj-sec-title">' + icon('git-branch') + 'Linie i poprawki<span class="pj-spacer"></span><button class="pj-link" type="button" data-open-tab="task:' + p14.task + '">' + p14.task + '</button></div>' +
        '<table class="pj-matrix"><thead><tr><th>Linia</th><th>Poprawka</th><th>Wydanie</th><th>Instalacje</th></tr></thead><tbody>' + C.lines.map(function (r) {
          return '<tr><td class="pj-key">' + r[0] + '</td><td>' + PJ.st(r[1], r[2]) + '</td><td><button class="pj-link" type="button" data-entity="release:' + r[3] + '">' + r[3] + '</button> <span class="pj-muted">' + r[4] + '</span></td><td class="pj-muted">' + esc(r[5]) + '</td></tr>';
        }).join('') + '</tbody></table><div class="p12-small">Inne produkty: <b>TentaFlow</b> VEX <span class="pj-key">not_affected</span> - <span class="pj-key">component_not_present</span>. Termin naprawy (polityka High i umowy): ' + F.date(D.finding('SEC-2026-014').due) + '.</div></section>';
    }
    var steps = isInc
      ? [['check-circle', 'Wszystkie zgłoszenia do ENISA wysłane i potwierdzone', 'ok'], ['check-circle', 'Użytkownicy powiadomieni 15.10 (art. 14 ust. 8)', 'ok'], ['check-circle', 'Raport końcowy 12.11, 4 dni przed terminem', 'ok'], ['clock', 'Wdrożenie podpisu i provenance: NA-227 w code review', 'info']]
      : [['send', 'Zgłoszenie 72 h przez SRP · Joanna Mazur · do 05.12 09:40', 'warn', 'srp'], ['mail', 'Powiadomienie Wodociągów (2.3.9): do wysłania', 'warn', 'powiadomienia'], ['rocket', 'Wydania: 2.4.4 10.12 · 2.3.10 11.12 · 2.5.0 15.12', 'info'], ['file-text', 'Advisory CSAF: embargo do 15.12, publikacja po 2.5.0', 'muted', 'powiadomienia'], ['flag', 'Raport końcowy do 16.12 18:30', 'muted', 'srp']];
    var right = '<section class="p12-card">' + PJ.procHtml({ proc: C.proc, step: C.step, who: 'jm', due: isInc ? null : '2026-12-05', note: isInc ? 'zamknięta 20.11' : 'termin 72 h' }) + '</section>' +
      '<section class="p12-card"><div class="pj-sec-title">' + icon('list-ordered') + (isInc ? 'Stan sprawy' : 'Następne kroki') + '</div><ol class="p12-next">' + steps.map(function (s) {
        return '<li class="is-' + s[2] + '">' + icon(s[0]) + (s[3] ? '<button class="pj-link" type="button" data-p12-view="' + s[3] + '">' + esc(s[1]) + '</button>' : '<span>' + esc(s[1]) + '</span>') + '</li>';
      }).join('') + '</ol></section>' +
      '<section class="p12-card"><div class="pj-sec-title">' + icon('info') + 'Sprawa</div><dl class="pj-props"><dt>Prowadzi</dt><dd>' + PJ.who('jm', { size: 'sm' }) + '</dd><dt>Koordynator</dt><dd>' + esc(p14.coordinator) + '</dd>' +
      (isInc ? '<dt>Wykrycie</dt><dd>14.10 07:55 · monitoring CI</dd><dt>Produkt</dt><dd>NextApp (infrastruktura budowania)</dd>' : '<dt>Źródło</dt><dd>zgłoszenie SOC Energetyka</dd><dt>Znalezisko</dt><dd><button class="pj-link" type="button" data-entity="finding:SEC-2026-014">SEC-2026-014</button> · CVSS 8,1 · <a class="pj-link" href="p10-podatnosci.html">w Bezpieczeństwie</a></dd><dt>Dowód</dt><dd>zegar CRA i zgłoszenia trafiają do <a class="pj-link" href="p16-zgodnosc.html">Zgodności CRA</a>; poprawka w <a class="pj-link" href="p08-wydania.html">Wydaniach</a></dd>') +
      '<dt>Poufność</dt><dd>' + PJ.confBadge() + '<span class="pj-muted">agenci tylko na modelu lokalnym</span></dd></dl></section>';
    return '<div class="p12-ov"><div class="p12-col">' + left + '</div><div class="p12-col">' + right + '</div></div>';
  }
  function srpHtml() {
    var st = C.srp[state.stage], g = C.goals.filter(function (x) { return x.id === st.goal; })[0], gs = goalState(g);
    var stages = C.srp.map(function (s, i) {
      var gg = goalState(C.goals.filter(function (x) { return x.id === s.goal; })[0]);
      return '<button class="p12-stage' + (i === state.stage ? ' is-on' : '') + '" type="button" data-stage="' + i + '"><span class="p12-stage-name">' + esc(s.name) + '</span><span class="p12-stage-pl">' + esc(s.pl) + '</span>' +
        (gg.done ? PJ.st('ok', 'wysłane ' + F.dt(gg.at)) : PJ.st(gg.c.status === 'ok' ? 'info' : gg.c.status, 'szkic · termin ' + F.dt(C.goals.filter(function (x) { return x.id === s.goal; })[0].def.due))) + '</button>';
    }).join('');
    var fields = st.fields.map(function (f, i) {
      return '<div class="p12-field"><div class="p12-field-l"><b lang="en">' + esc(f[0]) + '</b><span>' + esc(f[1]) + (f[3] ? ' · ' + PJ.st('warn', 'uzupełnić ' + f[3]) : '') + '</span></div>' +
        '<div class="p12-field-v" lang="en">' + esc(f[2]) + '</div><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(f[2]) + '" data-copy-label="Skopiowano pole: ' + esc(f[0]) + '" aria-label="Kopiuj pole ' + esc(f[0]) + '" data-tip="Kopiuj pole">' + icon('copy') + '</button></div>';
    }).join('');
    var head = gs.done ? '<div class="pj-box p12-sent"><div class="pj-box-title">' + icon('check-circle') + 'Wysłane ' + F.dt(gs.at) + ' przez ' + esc(D.person('jm').name) + '</div><div class="pj-box-text">Numer potwierdzenia SRP <button class="pj-key" type="button" data-copy="' + esc(gs.ref) + '" data-copy-label="Numer potwierdzenia skopiowany">' + esc(gs.ref) + '</button>. Treść poniżej to wersja wysłana.</div></div>'
      : '<div class="p12-due">' + PJ.clock(g.def, { label: true }) + '<span class="pj-muted">· ' + esc(g.basis) + '</span></div>' + (st.id === 'report' && !isInc ? '<div class="p12-small p12-srpnote">' + icon('info', 'icon-sm') + ' SRP liczy dziś 72 h od złożenia wczesnego ostrzeżenia (do 05.12 16:05); wiąże przepis: 72 h od powzięcia wiedzy, czyli 05.12 09:40.</div>' : '');
    return '<div class="p12-srp"><div class="p12-srp-info">' + icon('globe') + '<span><b>ENISA Single Reporting Platform</b> nie ma API, wymaga EU Login z MFA i działa tylko po angielsku. TentaFlow przygotowuje treść pól i pilnuje terminu; wysyła przedstawiciel producenta w SRP (' + esc(D.person('jm').name) + ') i wpisuje numer potwierdzenia.</span>' +
      '<button class="btn btn-sm" type="button" data-p12="srp-open">' + icon('external') + 'Otwórz SRP</button></div>' +
      '<div class="p12-srp-grid"><nav class="p12-stages" aria-label="Etapy zgłoszenia">' + stages + '</nav><section class="p12-fields"><div class="p12-fields-head"><h3 lang="en">' + esc(st.name) + '</h3><span class="pj-muted">' + st.fields.length + ' pól</span><span class="pj-spacer"></span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-p12="copy-all">' + icon('copy') + 'Kopiuj wszystkie pola</button></div>' + head + '<div class="p12-field-list">' + fields + '</div></section></div></div>';
  }
  function notifyHtml() {
    var rows = C.notify.map(function (n) {
      var cl = D.client(n.client), ct = contactOf(n.client), sent = state.notified[n.client] || /wysłane/.test(n.state) ? (state.notified[n.client] || n.state) : null;
      var inst = D.installs.filter(function (i) { return i.client === n.client; }).map(function (i) { return '<span class="pj-key">' + i.version + '</span> <span class="pj-muted">' + i.env + '</span>'; }).join('<br>');
      return '<tr><td><b>' + esc(cl.short) + '</b><br><span class="pj-muted">' + esc(cl.contract) + '</span></td><td>' + inst + '</td><td>' + esc(ct.name) + '<br><span class="pj-muted">' + esc(ct.email) + '</span></td><td>' + icon('mail', 'icon-sm') + ' e-mail</td>' +
        '<td>' + (sent ? PJ.st('ok', sent) : PJ.st('warn', 'do wysłania')) + '</td><td class="p12-td-act"><button class="btn btn-sm' + (sent ? '' : ' btn-primary') + '" type="button" data-notify="' + n.client + '">' + icon(sent ? 'eye' : 'send') + (sent ? 'Wiadomość' : 'Wyślij') + '</button></td></tr>';
    }).join('');
    var a = C.advisory;
    var adv = isInc
      ? '<p class="p12-small">Komunikat dla użytkowników <span class="pj-key">' + a.id + '</span> opublikowany 16.10 na stronie producenta (CSAF 2.0, ' + a.tlp + '): incydent infrastruktury budowania, żadne wydanie nie zostało zmienione, zalecana weryfikacja podpisów.</p><div class="pj-actions"><button class="btn btn-sm" type="button" data-p12="csaf">' + icon('file-code') + 'Podgląd CSAF</button></div>'
      : '<dl class="pj-props"><dt>Identyfikator</dt><dd><span class="pj-key">' + a.id + '</span> ' + PJ.st('muted', a.state) + '</dd><dt>Embargo</dt><dd><b>do ' + a.embargo + '</b> · publikacja po ostatniej poprawce (2.5.0)</dd><dt>Format</dt><dd>CSAF 2.0 (csaf_security_advisory) + CSAF VEX</dd><dt>Status produktów</dt><dd>' +
        PJ.st('ok', 'fixed: 2.3.10, 2.4.4, 2.5.0') + PJ.st('bad', 'known_affected: 2.3.0-2.3.9, 2.4.0-2.4.3') + PJ.st('muted', 'known_not_affected: TentaFlow 0.4') + '</dd><dt>Udostępnienie</dt><dd>' + esc(a.tlp) + '</dd></dl>' +
        '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p12="csaf">' + icon('file-code') + 'Podgląd CSAF</button><button class="btn btn-sm" type="button" data-p12="csaf-copy">' + icon('copy') + 'Kopiuj JSON</button><button class="btn btn-sm" type="button" data-p12="csaf-plan">' + icon('calendar') + 'Zaplanuj publikację 15.12</button></div>';
    return '<div class="p12-notify"><section class="p12-card"><div class="pj-sec-title">' + icon('users') + 'Klienci do powiadomienia (z instalacji)<span class="pj-spacer"></span><span class="pj-muted">art. 14 ust. 8</span></div>' +
      '<div class="p12-tablewrap"><table class="pj-matrix p12-ntable"><thead><tr><th>Klient</th><th>Instalacje</th><th>Kontakt bezpieczeństwa</th><th>Kanał</th><th>Stan</th><th></th></tr></thead><tbody>' + rows + '</tbody></table></div>' +
      '<div class="p12-small">' + icon('lock', 'icon-sm') + ' Klienci nie mają kont w TentaFlow. Powiadomienie idzie e-mailem do kontaktu bezpieczeństwa z umowy; szczegóły techniczne dopiero w advisory po publikacji poprawek.</div></section>' +
      '<section class="p12-card"><div class="pj-sec-title">' + icon('file-code') + (isInc ? 'Komunikat dla użytkowników' : 'Advisory CSAF') + '</div>' + adv + '</section></div>';
  }
  var viewer = null;
  function procHtml() {
    return '<div class="p12-proc"><div class="p12-proc-dv" data-p12="dv"></div><div data-p12="legend"></div></div>';
  }

  // =============================================================================
  // Render
  // =============================================================================
  var VIEWS = [['przeglad', 'Przegląd'], ['srp', 'Zgłoszenie SRP'], ['procedura', 'Procedura'], ['powiadomienia', 'Powiadomienia']];
  function primaryHtml() {
    if (isInc) return '<button class="btn btn-primary" type="button" data-p12="evidence">' + icon('download') + '<span class="pj-btn-text">Pakiet dowodów</span></button>';
    if (state.view === 'srp') {
      var g = C.goals.filter(function (x) { return x.id === C.srp[state.stage].goal; })[0], done = goalState(g).done;
      return '<button class="btn btn-primary" type="button" data-p12="mark"' + (done ? ' aria-disabled="true" data-tip="Ten etap jest już wysłany i potwierdzony"' : '') + '>' + icon('check') + '<span class="pj-btn-text">Oznacz jako wysłane</span></button>';
    }
    if (state.view === 'powiadomienia') {
      var left = C.notify.filter(function (n) { return !/wysłane/.test(n.state) && !state.notified[n.client]; })[0];
      return '<button class="btn btn-primary" type="button" data-p12="notify-next"' + (left ? '' : ' aria-disabled="true" data-tip="Wszyscy klienci są powiadomieni"') + '>' + icon('send') + '<span class="pj-btn-text">Wyślij powiadomienie' + (left ? ' · ' + esc(D.client(left.client).short) : '') + '</span></button>';
    }
    return '<button class="btn btn-primary" type="button" data-p12-view="srp">' + icon('send') + '<span class="pj-btn-text">Zgłoszenie 72 h do SRP</span></button>';
  }
  function renderTool() {
    tool.innerHTML = '<div class="segmented" role="tablist" aria-label="Widok">' + VIEWS.map(function (v) { return '<button type="button" role="tab" data-p12-view="' + v[0] + '" class="' + (state.view === v[0] ? 'active' : '') + '" aria-selected="' + (state.view === v[0]) + '">' + v[1] + '</button>'; }).join('') + '</div>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-menu="p12-cases" aria-haspopup="menu">' + icon(isInc ? 'alert' : 'shield-alert') + '<span class="pj-btn-text">' + C.key + '</span>' + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-spacer"></span><span class="pj-toolbar-meta p12-meta">' + icon('lock', 'icon-sm') + ' poufne · prowadzi ' + esc(D.person('jm').name) + '</span>' + primaryHtml();
  }
  function renderBand() { var b = body.querySelector('[data-p12="band"]'); b.innerHTML = bandHtml(); PJ.hydrate(b); }
  function renderView() {
    var host = body.querySelector('[data-p12="view"]');
    host.setAttribute('data-view', state.view);
    viewer = null;
    if (state.view === 'srp') host.innerHTML = srpHtml();
    else if (state.view === 'procedura') {
      host.innerHTML = procHtml();
      var g = C.goals.filter(function (x) { return x.id === 'report'; })[0];
      viewer = PJ.diagramView(host.querySelector('[data-p12="dv"]'), C.proc, { step: C.step, allDone: C.allDone, deadline: isInc ? 'Raport końcowy · wysłany 12.11' : 'Zgłoszenie 72 h · termin ' + F.dt(g.def.due) });
      var lg = host.querySelector('[data-p12="legend"]');
      lg.innerHTML = PJ.procLegendHtml(C.proc);
      PJ.bindProcLegend(lg, C.proc, viewer);
    } else if (state.view === 'powiadomienia') host.innerHTML = notifyHtml();
    else host.innerHTML = overviewHtml();
    PJ.hydrate(host);
    host.scrollTop = 0;
  }
  function setView(v) { state.view = v; PJ.ui.set('view:' + (isInc ? 'inc' : 'sec'), v); renderTool(); renderView(); }

  body.innerHTML = '<div class="p12"><header class="p12-head"><div class="p12-kicker">' + icon(isInc ? 'alert' : 'shield-alert') + '<span>' + esc(C.kicker) + '</span><span class="pj-key">' + C.key + '</span>' + C.chips + '</div><h1>' + esc(C.title) + '</h1></header>' +
    '<section class="p12-band" data-p12="band" aria-label="Zegar CRA"></section><div class="p12-view" data-p12="view"></div></div>';
  renderTool(); renderBand(); renderView();

  // =============================================================================
  // Actions
  // =============================================================================
  function markWindow() {
    var st = C.srp[state.stage], g = C.goals.filter(function (x) { return x.id === st.goal; })[0];
    var w = PJ.window({ title: 'Oznacz jako wysłane: ' + st.name, icon: 'check', size: 'sm',
      body: '<div class="pj-form"><label>Numer potwierdzenia</label><input class="input p12-mono" name="ref" placeholder="SRP-26-PL-00000" autofocus autocomplete="off" spellcheck="false"><span class="pj-form-hint">Numer z ekranu potwierdzenia w SRP, np. SRP-26-PL-00912.</span>' +
        '<label>Wysłano</label><input class="input" type="datetime-local" name="at" value="' + NOW + '" min="2026-12-02T09:40" max="' + NOW + '"><label>Wysłała</label><div>' + PJ.who('jm', { size: 'sm' }) + '</div>' +
        '<label class="span p12-check"><input type="checkbox" name="same" checked> Treść w SRP jest zgodna ze szkicem pól (wersja z ' + F.dt(NOW) + ')</label></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p12="mark-ok">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p12="mark-ok"]').addEventListener('click', function () {
          var ref = bd.querySelector('[name="ref"]'), at = bd.querySelector('[name="at"]').value || NOW, v = ref.value.trim().toUpperCase();
          if (!/^SRP-\d{2}-[A-Z]{2}-\d{5}$/.test(v)) { ref.classList.add('is-invalid'); ref.focus(); PJ.toast('Numer potwierdzenia ma postać SRP-26-PL-00000', { tone: 'warn' }); return; }
          if (at > g.def.due) PJ.toast('Wysłane po terminie ' + F.dt(g.def.due) + ': zapis trafi do przeglądu po fakcie', { tone: 'warn' });
          w.close();
          state.sent[g.id] = { at: at, ref: v };
          renderBand(); renderTool(); renderView();
          PJ.toast(st.name + ' oznaczone jako wysłane · ' + v + '; zegar 72 h zatrzymany', { undo: function () { delete state.sent[g.id]; renderBand(); renderTool(); renderView(); } });
        });
      } });
  }
  function notifyWindow(cid) {
    var cl = D.client(cid), ct = contactOf(cid), inst = D.installs.filter(function (i) { return i.client === cid; }).map(function (i) { return i.version; }).join(', ');
    var sent = state.notified[cid] || (C.notify.filter(function (n) { return n.client === cid && /wysłane/.test(n.state); })[0] || {}).state;
    var text = isInc
      ? 'Dzień dobry,\n\n14.10 wykryliśmy nieautoryzowany dostęp do serwera budowania NextApp. Zweryfikowaliśmy podpisy i provenance wydań: żadne wydanie nie zostało zmienione. Nie musicie Państwo podejmować działań; przy aktualizacjach prosimy weryfikować podpis paczki.\n\nZespół bezpieczeństwa Solutio, security@solutio.pl'
      : 'Dzień dobry,\n\nw NextApp ' + inst + ' wykryliśmy podatność w eksporcie raportów (High), która jest aktywnie wykorzystywana. Do czasu wydania poprawki prosimy wdrożyć regułę WAF z załącznika, zmienić hasła i tokeny API kont z dostępem do raportów oraz przejrzeć eksporty w dzienniku audytu od 01.11.\n\nPoprawka: ' + (/^2\.3/.test(inst) ? '2.3.10 (planowane 11.12); bezpłatne przejście na 2.4 jest dostępne' : '2.4.4 (planowane 10.12)') + '. Szczegóły techniczne opublikujemy w advisory po wydaniu poprawek.\n\nZespół bezpieczeństwa Solutio, security@solutio.pl';
    var w = PJ.window({ title: (sent ? 'Powiadomienie: ' : 'Powiadom: ') + cl.short, icon: 'mail', size: 'lg',
      body: '<div class="pj-form"><label>Do</label><div><span class="pj-label">' + esc(ct.name + ' <' + ct.email + '>') + '</span></div><label>Temat</label><input class="input" name="s" value="' + esc('[' + C.key + '] ' + (isInc ? 'Incydent bezpieczeństwa infrastruktury budowania NextApp' : 'Podatność w NextApp: zalecane działania')) + '"' + (sent ? ' readonly' : '') + '>' +
        '<label>Treść</label><textarea class="textarea" name="t" rows="10"' + (sent ? ' readonly' : '') + '>' + esc(text) + '</textarea>' + (isInc ? '' : '<label>Załącznik</label><div><span class="pj-label">' + icon('file-text', 'icon-sm') + ' waf-rule-report-export.conf</span></div>') +
        '<span class="pj-form-hint">' + (sent ? 'Wysłane: ' + esc(sent) + '.' : 'Wiadomość idzie z security@solutio.pl i trafia do historii sprawy (poufnej).') + '</span></div>',
      foot: sent ? '<button class="btn btn-primary" type="button" data-window-close>Zamknij</button>' : '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p12="notify-send">' + icon('send') + 'Wyślij</button>',
      onOpen: function (bd) {
        var b = bd.querySelector('[data-p12="notify-send"]');
        if (b) b.addEventListener('click', function () {
          w.close(); state.notified[cid] = 'wysłane 03.12 10:30'; renderView(); renderTool();
          PJ.toast('Powiadomienie wysłane do ' + ct.name + ' (' + cl.short + ')', { undo: function () { delete state.notified[cid]; renderView(); renderTool(); } });
        });
      } });
  }
  function awEdit() {
    var aw = C.awareness;
    var w = PJ.window({ title: 'Zmiana momentu powzięcia wiedzy', icon: 'flag', size: 'sm',
      body: '<div class="pj-form"><label>Moment</label><input class="input" type="datetime-local" name="at" value="' + aw.at + '"><label>Uzasadnienie zmiany</label><textarea class="textarea" name="why" rows="4" placeholder="Dlaczego moment się zmienia? Wpis zostanie w historii sprawy."></textarea>' +
        '<span class="pj-form-hint">Zmiana przelicza terminy 24 h i 72 h; wysłane zgłoszenia zostają bez zmian.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p12="aw-save">Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p12="aw-save"]').addEventListener('click', function () {
          var why = bd.querySelector('[name="why"]');
          if (why.value.trim().length < 10) { why.classList.add('is-invalid'); why.focus(); PJ.toast('Uzasadnienie jest wymagane (co najmniej jedno zdanie)', { tone: 'warn' }); return; }
          var at = bd.querySelector('[name="at"]').value;
          w.close();
          PJ.toast(at === aw.at ? 'Moment bez zmian; uzasadnienie dopisane do historii sprawy' : 'Zapisano nowy moment ' + F.dt(at) + ' z uzasadnieniem; terminy do przeliczenia przez PSO', { undo: function () {} });
        });
      } });
  }
  function csafJson() {
    return JSON.stringify(isInc ? { document: { category: 'csaf_informational_advisory', csaf_version: '2.0', title: 'Unauthorised access to NextApp build infrastructure', tracking: { id: C.advisory.id, status: 'final', initial_release_date: '2026-10-16T10:00:00+02:00' }, distribution: { tlp: { label: 'WHITE' } } } }
      : { document: { category: 'csaf_security_advisory', csaf_version: '2.0', title: 'Authorization bypass in NextApp report export API', publisher: { category: 'vendor', name: 'Solutio sp. z o.o.', namespace: 'https://solutio.pl' }, tracking: { id: C.advisory.id, status: 'draft', version: '0.3.0' }, distribution: { tlp: { label: 'AMBER' } } },
        vulnerabilities: [{ cve: 'CVE-2026-50114', scores: [{ cvss_v3: { version: '3.1', baseScore: 8.1, baseSeverity: 'HIGH', vectorString: 'CVSS:3.1/AV:N/AC:L/PR:L/UI:N/S:U/C:H/I:H/A:N' } }],
          product_status: { fixed: ['nextapp-2.3.10', 'nextapp-2.4.4', 'nextapp-2.5.0'], known_affected: ['nextapp-2.3.0-2.3.9', 'nextapp-2.4.0-2.4.3'], known_not_affected: ['tentaflow-0.4'] },
          threats: [{ category: 'exploit_status', details: 'Exploited in the wild (customer SOC, 2026-12-01)' }] }] }, null, 2);
  }
  body.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-proc-open]'))) { e.preventDefault(); e.stopPropagation(); setView('procedura'); return; }
    if ((b = e.target.closest('[data-p12-view]'))) { setView(b.getAttribute('data-p12-view')); return; }
    if ((b = e.target.closest('[data-stage]'))) { state.stage = +b.getAttribute('data-stage'); renderView(); renderTool(); return; }
    if (e.target.closest('[data-copy]')) return;
    if ((b = e.target.closest('[data-p12-goal]'))) { var gi = C.srp.map(function (s) { return s.goal; }).indexOf(b.getAttribute('data-p12-goal')); state.stage = gi; setView('srp'); return; }
    if ((b = e.target.closest('[data-notify]'))) { notifyWindow(b.getAttribute('data-notify')); return; }
    if (!(b = e.target.closest('[data-p12]'))) return;
    var a = b.getAttribute('data-p12');
    if (a === 'aw') { setView('przeglad'); var box = body.querySelector('[data-p12="awbox"]'); if (box) { box.classList.remove('is-flash'); void box.offsetWidth; box.classList.add('is-flash'); box.scrollIntoView({ block: 'nearest' }); } }
    else if (a === 'aw-edit') awEdit();
    else if (a === 'srp-open') PJ.toast('Portal SRP otwiera się w przeglądarce: logowanie EU Login z MFA (konto przedstawiciela producenta)', { tone: 'info', icon: 'external' });
    else if (a === 'copy-all') { var st = C.srp[state.stage]; PJ.copy(st.fields.map(function (f) { return f[0] + ':\n' + f[2]; }).join('\n\n'), 'Skopiowano ' + st.fields.length + ' pól (' + st.name + ')'); }
    else if (a === 'csaf') PJ.window({ title: 'CSAF 2.0 · ' + C.advisory.id, icon: 'file-code', size: 'lg', body: '<pre class="p12-pre">' + esc(csafJson()) + '</pre>', foot: '<button class="btn btn-ghost" type="button" data-copy="' + esc(csafJson()) + '" data-copy-label="JSON CSAF skopiowany">' + icon('copy') + 'Kopiuj</button><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>' });
    else if (a === 'csaf-copy') PJ.copy(csafJson(), 'JSON CSAF skopiowany');
    else if (a === 'csaf-plan') PJ.toast('Publikacja ' + C.advisory.id + ' zaplanowana na 15.12 po wydaniu 2.5.0; TLP zmieni się na CLEAR', { undo: function () {} });
  });
  tool.addEventListener('click', function (e) {
    var b = e.target.closest('[data-p12]');
    if (!b || b.getAttribute('aria-disabled') === 'true') return;
    var a = b.getAttribute('data-p12');
    if (a === 'mark') markWindow();
    else if (a === 'notify-next') { var left = C.notify.filter(function (n) { return !/wysłane/.test(n.state) && !state.notified[n.client]; })[0]; if (left) notifyWindow(left.client); }
    else if (a === 'evidence') PJ.toast('Pakiet dowodów INC-2026-003: oś zdarzeń, numery SRP, logi runnera, RCA (ZIP, poufny)', { icon: 'download' });
  });
  tool.addEventListener('click', function (e) { var b = e.target.closest('[data-p12-view]'); if (b) setView(b.getAttribute('data-p12-view')); });
  body.addEventListener('keydown', function (e) { var g = e.target.closest && e.target.closest('[data-p12-goal]'); if (g && e.target === g && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); g.click(); } });
  PJ.registerMenu('p12-cases', function () {
    return [{ header: 'Sprawy PSIRT organizacji' }].concat(D.psirt.map(function (x) {
      return { label: x.key + ' · ' + x.title, icon: 'shield-alert', checked: !isInc && x.key === C.key, run: function () { if (!isInc && x.key === C.key) PJ.toast('To jest bieżąca sprawa', { tone: 'info' }); else if (x.key === 'SEC-2026-014') location.href = 'p12-psirt.html'; else PJ.showEntity('psirt:' + x.key); } };
    })).concat([{ header: 'Poważne incydenty' }, { label: 'INC-2026-003 · zamknięty 20.11', icon: 'alert', checked: isInc, href: 'p12-psirt.html?scene=incydent' }, { sep: true },
      { label: 'Wszystkie sprawy PSIRT', icon: 'list', href: 'p12-psirt.html?scene=lista' },
      { label: 'Nowa sprawa PSIRT…', icon: 'plus', href: 'p12-psirt.html?scene=nowa' },
      isInc ? { label: 'Zamknij sprawę…', icon: 'check-circle', disabled: 'Incydent jest zamknięty od 20.11' } : { label: 'Zamknij sprawę ' + C.key + '…', icon: 'check-circle', run: function () { var rows = caseRows(); closeCaseWindow(rows.filter(function (x) { return x.key === C.key; })[0], { rows: function () { return rows; }, closed: function () {} }); } }]);
  });
  // =============================================================================
  // Scenes lista / nowa / zamknij: every PSIRT case of the organisation (confidential ones too), registration of a new case and the
  // closing of a case with the review after the fact. Cases are never deleted: a closed case stays as evidence.
  // =============================================================================
  function stepLabel(r) { var pr = D.proc(r.proc), stp = pr && pr.steps.filter(function (x) { return x.id === r.step; })[0]; return stp ? stp.label : r.step; }
  function caseRows() {
    return D.psirt.map(function (p) { return { id: p.key, kind: 'psirt', e: p, src: D.finding(p.key) ? D.finding(p.key).source : /badacz/.test(p.title) ? 'badacz (CVD), security@solutio.pl' : '', key: p.key, title: p.title, products: p.products, other: p.otherProducts, sev: p.sev, cvss: p.cvss, exploited: p.exploited, lead: p.lead, proc: p.proc, step: p.step, clocks: p.clocks, awareness: p.awareness, received: p.received || p.awareness, closed: null }; })
      .concat(D.incidents.map(function (x) { return { id: x.key, kind: 'incident', e: x, key: x.key, title: x.title, products: x.products, sev: 'poważny incydent', lead: x.lead, proc: x.proc, step: x.step, clocks: x.clocks, awareness: x.awareness.at, received: x.detected, closed: { at: x.closed, decision: 'obsłużony, raport końcowy wysłany', review: true, story: true } }; }));
  }
  function isClosed(r) { return CLOSED[r.key] ? CLOSED[r.key] !== 'reopened' : !!r.closed; }
  function closedInfo(r) { return CLOSED[r.key] && CLOSED[r.key] !== 'reopened' ? CLOSED[r.key] : r.closed; }
  function craClock(r) {
    if (!r.clocks) return null;
    var order = ['early', 'report', 'final'];
    for (var i = 0; i < order.length; i++) { var c = r.clocks[order[i]]; if (c && !c.met) return c; }
    return null;
  }
  function clockCell(r) {
    if (isClosed(r)) return PJ.st('ok', r.kind === 'incident' ? 'CRA dotrzymane' : 'zamknięta', 'check');
    if (r.exploited || r.kind === 'incident') {
      var c = craClock(r);
      if (c) return '<span class="cell-2 p12-lc">' + PJ.clock(c, { size: 'sm' }) + '<span class="cell-sub">' + esc(c.label) + ' · do ' + F.dt(c.due) + '</span></span>';
      return PJ.st('ok', 'zgłoszenia CRA wysłane', 'check');
    }
    var ack = r.clocks && r.clocks.ack;
    return '<span class="p12-lc-quiet" data-tip="Zegar CRA (24 h, 72 h) biegnie tylko dla podatności aktywnie wykorzystywanej, od chwili powzięcia wiedzy.">' + icon('clock', 'icon-sm') + 'CRA nie biegnie' +
      (ack ? '<span>potwierdzenie ' + (ack.met ? 'wysłane ' + F.dt(ack.met.at) : 'do ' + F.dt(ack.due)) + '</span>' : '') + '</span>';
  }
  function productCell(r) {
    return '<span class="p12-prods-cell">' + r.products.map(function (pid) { return '<span class="p12-prod">' + esc(pid === 'tentaflow' ? 'TentaFlow' : 'NextApp') + '</span>'; }).join('') +
      (r.other ? '<span class="p12-prod is-na" data-tip="' + esc('Sprawdzony i niedotknięty: ' + r.other) + '">' + esc(r.other.split(':')[0]) + ' (VEX)</span>' : '') + '</span>';
  }
  function sevCell(r) {
    if (r.kind === 'incident') return '<span class="p12-sev is-info">poważny incydent</span>';
    return '<span class="p12-sev is-' + (SEV_TONE[r.sev] || 'muted') + '">' + esc(r.sev) + (r.cvss ? ' ' + String(r.cvss).replace('.', ',') : '') + '</span>' + (r.exploited ? '<span class="p12-expl" data-tip="Aktywnie wykorzystywana: obowiązek zgłoszeń z art. 14">' + icon('zap', 'icon-sm') + 'wykorzystywana</span>' : '');
  }
  function stateCell(r) {
    var ci = closedInfo(r);
    if (isClosed(r)) return '<span class="cell-2"><span class="cell-title">zamknięta ' + F.date(ci.at.slice(0, 10)) + '</span><span class="cell-sub">' + esc(ci.decision) + '</span></span>';
    return '<span class="cell-2"><span class="cell-title">' + esc(stepLabel(r)) + '</span><span class="cell-sub">' + esc(D.proc(r.proc).name) + '</span></span>';
  }

  function listMode() {
    PJ.setHomeTab({ title: 'PSIRT', icon: 'shield-alert' });
    var rows = caseRows(), filter = PJ.ui.get('psirtFilter', 'open'), host = doc.createElement('div');
    host.className = 'p12-list';
    body.innerHTML = '';
    var sum = doc.createElement('div');
    sum.className = 'p12-lsum';
    body.appendChild(sum);
    body.appendChild(host);
    function counts() { var open = rows.filter(function (r) { return !isClosed(r); }).length; return { open: open, closed: rows.length - open, all: rows.length }; }
    function renderSum() {
      var running = rows.filter(function (r) { return !isClosed(r) && (r.exploited || r.kind === 'incident') && craClock(r); }), next = running.map(function (r) { return [r, craClock(r)]; }).sort(function (a, b) { return a[1].due < b[1].due ? -1 : 1; })[0];
      var c = counts();
      sum.innerHTML = '<div class="p12-lsum-n"><b>' + c.open + '</b><span>' + PJ.plural(c.open, 'sprawa w toku', 'sprawy w toku', 'spraw w toku') + '</span></div>' +
        (next ? '<button class="p12-lsum-next" type="button" data-p12l-open="' + next[0].key + '">' + PJ.clock(next[1], { size: 'md' }) + '<span class="cell-2"><span class="cell-title">Najbliższy termin CRA: ' + esc(next[1].label) + ' · ' + esc(next[0].key) + '</span><span class="cell-sub">termin ' + F.dt(next[1].due) + ' · ' + esc(p14.coordinator) + '</span></span></button>' : '<span class="pj-muted">Żaden zegar CRA nie biegnie.</span>') +
        '<span class="pj-spacer"></span><span class="p12-lsum-note">' + icon('lock', 'icon-sm') + 'Masz dostęp poufny, więc widzisz wszystkie sprawy. Bez niego nie widać nawet ich liczby.</span>';
      PJ.hydrate(sum);
    }
    function renderTool() {
      var c = counts();
      tool.innerHTML = '<div class="segmented" role="group" aria-label="Stan spraw">' + [['open', 'W toku', c.open], ['closed', 'Zamknięte', c.closed], ['all', 'Wszystkie', c.all]].map(function (x) {
          return '<button type="button" data-p12l-filter="' + x[0] + '"' + (filter === x[0] ? ' class="active"' : '') + '>' + x[1] + ' <span class="p12-seg-n">' + x[2] + '</span></button>';
        }).join('') + '</div>' +
        '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-pj-search="psirt" placeholder="Szukaj sprawy, CVE, produktu" aria-label="Szukaj sprawy" autocomplete="off" spellcheck="false"></label>' +
        '<span class="pj-toolbar-spacer"></span><span class="pj-toolbar-meta">' + icon('lock', 'icon-sm') + ' poufne · prowadzi ' + esc(D.person('jm').name) + '</span>' +
        '<button class="btn btn-primary" type="button" data-p12l="new">' + icon('plus') + '<span class="pj-btn-text">Nowa sprawa PSIRT</span></button>';
    }
    var t = PJ.table(host, {
      name: 'psirt', label: 'Sprawy PSIRT organizacji', rows: rows, rowHeight: 52,
      columns: [
        { key: 'case', label: 'Sprawa', flex: 220, ideal: 380, priority: 1, sort: function (r) { return r.key; }, render: function (r) { return '<span class="cell-ico p12-lico' + (r.kind === 'incident' ? ' is-inc' : '') + '">' + icon(r.kind === 'incident' ? 'alert' : 'shield-alert') + '</span><span class="cell-2"><span class="cell-title">' + esc(r.title) + '</span><span class="cell-sub"><span class="pj-key">' + esc(r.key) + '</span> · ' + sevCell(r) + (r.e && r.e.cve ? ' · ' + esc(r.e.cve) : '') + ' · ' + icon('lock', 'icon-sm') + ' poufna</span></span>'; } },
        { key: 'products', label: 'Produkty', width: 140, priority: 2, sort: function (r) { return r.products.join(','); }, render: productCell },
        { key: 'clock', label: 'Zegar CRA', width: 180, priority: 1, sort: function (r) { var c = craClock(r); return isClosed(r) ? 'z' : c ? c.due : 'y'; }, render: clockCell },
        { key: 'state', label: 'Stan', width: 150, priority: 2, sort: function (r) { return isClosed(r) ? 1 : 0; }, render: stateCell },
        { key: 'lead', label: 'Prowadzi', width: 120, priority: 4, sort: function (r) { return r.lead; }, render: function (r) { return PJ.who(r.lead, { short: true }); } },
        { key: 'more', label: '', width: 44, priority: 1, sort: false, align: 'end', render: function (r) { return '<button class="pj-icon-btn is-sm" type="button" data-menu="p12-case" data-ref="' + esc(r.key) + '" aria-label="Więcej akcji ' + esc(r.key) + '" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { return r.key + ' ' + r.title + ' ' + (r.e && r.e.cve || '') + ' ' + r.products.join(' ') + ' ' + r.sev; },
      onOpen: function (r) { caseCtx(r); },
      onEnter: function (r) { openFull(r); },
      foot: function (vis, all) { return '<span><b>' + vis.length + '</b> z ' + all.length + ' ' + PJ.plural(all.length, 'sprawy', 'spraw', 'spraw') + '</span><span class="pj-muted p12-foot-note">Sprawy się nie usuwa: zamknięta zostaje jako dowód obsługi podatności (art. 14; przechowywanie według polityki organizacji).</span>'; },
      empty: function () { return '<div class="pj-empty">' + icon('shield-check') + '<b>' + (filter === 'closed' ? 'Brak zamkniętych spraw' : 'Brak spraw w toku') + '</b><span>Zmień filtr albo wyszukiwanie.</span></div>'; }
    });
    function applyFilter() { t.setFilter(filter === 'all' ? null : function (r) { return filter === 'open' ? !isClosed(r) : isClosed(r); }); }
    function refreshAll() { renderTool(); renderSum(); applyFilter(); t.refresh(); }
    function setFilter(f) { filter = f; PJ.ui.set('psirtFilter', f); refreshAll(); }
    tool.addEventListener('click', function (e) {
      var b = e.target.closest('[data-p12l-filter], [data-p12l]');
      if (!b) return;
      if (b.hasAttribute('data-p12l-filter')) setFilter(b.getAttribute('data-p12l-filter'));
      else if (b.getAttribute('data-p12l') === 'new') newCaseWindow(api);
    });
    tool.addEventListener('input', function (e) { if (e.target.hasAttribute('data-pj-search')) t.setSearch(e.target.value); });
    sum.addEventListener('click', function (e) { var b = e.target.closest('[data-p12l-open]'); if (b) { var r = rows.filter(function (x) { return x.key === b.getAttribute('data-p12l-open'); })[0]; t.activate(r.id, { open: true, scroll: true }); } });
    function caseCtx(r) {
      if (!r.local && !CLOSED[r.key]) { PJ.showEntity((r.kind === 'incident' ? 'incident:' : 'psirt:') + r.key); return; }
      var ci = closedInfo(r);
      PJ.ctx({ type: r.kind === 'incident' ? 'Poważny incydent (CRA)' : 'Sprawa PSIRT', icon: r.kind === 'incident' ? 'alert' : 'shield-alert', key: r.key, title: r.title, sub: PJ.confBadge() + (isClosed(r) ? PJ.st('ok', 'zamknięta ' + F.date(ci.at.slice(0, 10))) : PJ.st('info', stepLabel(r))),
        menu: caseMenu(r), tabs: [
          { id: 'sprawa', label: 'Sprawa', render: function () {
            return '<dl class="pj-props"><dt>Źródło</dt><dd>' + esc(r.src || '') + '</dd><dt>Otrzymano</dt><dd>' + (r.received ? F.dt(r.received) : '') + '</dd><dt>Produkty</dt><dd>' + productCell(r) + '</dd><dt>Ważność</dt><dd>' + sevCell(r) + '</dd>' +
              '<dt>Powzięcie wiedzy</dt><dd>' + (r.awareness ? F.dt(r.awareness) + '<br><span class="pj-muted">' + esc(r.awarenessWhy || '') + '</span>' : 'ocena wstępna w toku') + '</dd><dt>Prowadzi</dt><dd>' + PJ.who(r.lead) + '</dd>' +
              '<dt>Dostęp</dt><dd>' + PJ.confBadge() + esc((r.access || ['jm']).map(function (id) { return D.person(id).name; }).join(', ')) + '</dd></dl>' +
              (r.clocks ? '<div class="pj-clocks">' + Object.keys(r.clocks).map(function (k) { var d = r.clocks[k]; return '<div class="pj-clock-card"><span class="pj-clock-l">' + esc(d.label) + '</span>' + PJ.clock(d) + '<span class="due">' + (d.met ? 'wysłane ' + F.dt(d.met.at) : 'termin ' + F.dt(d.due)) + '</span></div>'; }).join('') + '</div>' : '') +
              (r.local && !isClosed(r) ? PJ.procHtml({ proc: 'podatnosc', step: r.step, who: r.lead, note: r.exploited && r.awareness ? 'zegar CRA biegnie' : 'ocena wstępna' }) : '');
          } }
        ].concat(isClosed(r) && ci.review ? [{ id: 'przeglad', label: 'Przegląd po fakcie', render: function () {
            if (ci.story) return '<div class="pj-prose"><p>Przegląd po fakcie zatwierdzony przy zamknięciu ' + F.date(ci.at.slice(0, 10)) + '. Lekcje i przyczyna są w widoku incydentu.</p></div><div class="pj-actions"><a class="btn btn-sm" href="p12-psirt.html?scene=incydent">' + icon('alert') + 'Widok incydentu</a></div>';
            return '<dl class="pj-props"><dt>Decyzja</dt><dd>' + esc(ci.decision) + '</dd><dt>Co zadziałało</dt><dd>' + esc(ci.review.good) + '</dd><dt>Co poprawić</dt><dd>' + esc(ci.review.bad) + '</dd><dt>Działania</dt><dd>' + esc(ci.review.actions) + '</dd><dt>Zamknęła</dt><dd>' + PJ.who(ci.by) + ' · ' + F.dt(ci.at) + '</dd></dl>';
          } }] : []) });
    }
    function openFull(r) {
      if (r.key === 'SEC-2026-014') { window.open('p12-psirt.html', '_blank'); return; }
      if (r.key === 'INC-2026-003') { window.open('p12-psirt.html?scene=incydent', '_blank'); return; }
      if (r.local) { caseCtx(r); PJ.toast('Pełny widok sprawy powstaje z pierwszym etapem procedury; szczegóły są w panelu', { tone: 'info' }); return; }
      PJ.openTab({ ref: 'psirt:' + r.key });
    }
    function caseMenu(r) {
      var closed = isClosed(r);
      return [{ header: r.key }, { label: 'Otwórz pełny widok', icon: 'external', run: function () { openFull(r); } }, { label: 'Pokaż w panelu', icon: 'panel-right', run: function () { t.activate(r.id, { open: true }); } },
        { label: 'Prowadzi', icon: 'user-plus', items: [{ header: 'Funkcja Security / PSO' }].concat(['jm', 'ps'].map(function (id) { var p = D.person(id); return { label: p.name, end: p.fn, checked: r.lead === id, run: function () { var was = r.lead; r.lead = id; t.update(r.id); PJ.toast(r.key + ': prowadzi ' + p.name, { undo: function () { r.lead = was; t.update(r.id); } }); } }; })) },
        { label: 'Kopiuj klucz', icon: 'copy', run: function () { PJ.copy(r.key, 'Klucz ' + r.key + ' skopiowany'); } },
        { sep: true },
        closed ? { label: 'Otwórz ponownie…', icon: 'restore', run: function () { reopen(r); }, disabled: closedInfo(r).story ? 'Incydent zamknięty po raporcie końcowym; nowe zdarzenie to nowa sprawa' : null }
          : { label: 'Zamknij sprawę…', icon: 'check-circle', run: function () { closeCaseWindow(r, api); } },
        { label: 'Usuń', icon: 'trash', disabled: 'Sprawy PSIRT się nie usuwa: jest dowodem obsługi podatności (CRA art. 14) i podlega polityce przechowywania organizacji. Zamknij ją z przeglądem po fakcie.' }];
    }
    // reopening asks for the reason (as P10 and P15): it goes to the history of the case next to the review after the fact
    function reopen(r) {
      var REASONS = ['Nowe dowody wykorzystania', 'Poprawka niepełna (regresja albo obejście)', 'Nowa linia lub produkt dotknięty', 'Inny powód'];
      var w = PJ.window({ title: 'Otwórz ponownie: ' + r.key, icon: 'restore', size: 'sm', body: '<div class="pj-form"><label>Powód</label><select class="select" name="why">' + REASONS.map(function (x) { return '<option>' + esc(x) + '</option>'; }).join('') + '</select>' +
        '<label>Uzasadnienie</label><textarea class="textarea" name="note" rows="3" placeholder="Co się zmieniło od zamknięcia?"></textarea><span class="pj-form-hint">Sprawa wraca do kroku oceny; przegląd po fakcie zostaje w historii. Jeśli podatność jest aktywnie wykorzystywana, zegar art. 14 liczy od nowej chwili powzięcia wiedzy.</span></div>',
        foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p12-reopen>' + icon('restore') + 'Otwórz ponownie</button>',
        onOpen: function (bd) {
          bd.querySelector('[data-p12-reopen]').addEventListener('click', function () {
            var note = bd.querySelector('[name="note"]'), why = bd.querySelector('[name="why"]').value;
            if (!note.value.trim()) { note.classList.add('is-invalid'); PJ.toast('Wpisz uzasadnienie: trafi do historii sprawy', { tone: 'warn' }); return; }
            w.close();
            var was = CLOSED[r.key];
            CLOSED[r.key] = 'reopened';
            refreshAll(); caseCtx(r);
            PJ.toast(r.key + ' otwarta ponownie (' + why + '); przegląd po fakcie zostaje w historii', { icon: 'restore', undo: function () { CLOSED[r.key] = was; refreshAll(); caseCtx(r); } });
          });
        } });
    }
    PJ.registerMenu('p12-case', function (a, key) { var r = rows.filter(function (x) { return x.key === key; })[0]; return r ? caseMenu(r) : []; });
    // the panel's ⋯ and any item menu of a case on this screen use the case menu (close with the review after the fact, reopen)
    PJ.registerMenu('item', function (a, ref) { var r = ref && /^(psirt|incident):/.test(ref) ? rows.filter(function (x) { return x.key === ref.replace(/^\w+:/, ''); })[0] : null; return r ? caseMenu(r) : PJ.itemMenu(ref); });
    var api = {
      rows: function () { return rows; },
      add: function (r) { rows.unshift(r); t.setRows(rows); if (filter === 'closed') setFilter('open'); else refreshAll(); t.activate(r.id, { open: true, scroll: true }); },
      closed: function (r) { refreshAll(); if (t.active() === r.id) caseCtx(r); },
      showAll: function () { PJ.ctx(null); setFilter('open'); },
      open: function (key) { var r = rows.filter(function (x) { return x.key === key; })[0]; if (r) t.activate(r.id, { open: true, scroll: true }); return r; }
    };
    renderTool(); renderSum(); applyFilter(); t.refresh();
    if (sc.scene === 'nowa') newCaseWindow(api);
    else if (sc.scene === 'zamknij') { var r15 = api.open(sc.param('klucz') && D.entity('psirt:' + sc.param('klucz')) ? sc.param('klucz') : 'SEC-2026-015'); closeCaseWindow(r15, api); }
    return api;
  }

  // ----- Nowa sprawa: source, the moment of awareness with its justification, products, confidentiality, acknowledgement -----
  function nextKey(list) { var max = 0; list.forEach(function (r) { var m = /^SEC-2026-(\d+)$/.exec(r.key); if (m) max = Math.max(max, +m[1]); }); return 'SEC-2026-' + String(max + 1).padStart(3, '0'); }
  function addHours(iso, h) { return new Date((toMin(iso) + h * 60) * 60000).toISOString().slice(0, 16); }
  function newCaseWindow(api) {
    var key = nextKey(api.rows());
    var st = { src: 'cvd', title: '', received: NOW, products: { nextapp: true, tentaflow: false }, sev: '', exploited: 'nie-wiadomo', aware: 'nie', awareAt: NOW, why: '', ack: true, access: { ps: true, kd: false, mk: false },
      reporter: '', email: '', embargo: '', company: 'energetyka', person: '', finding: 'F-1042', component: '', advisory: '' };
    function ackDue() { return D.time.addWork(st.received, 1200, 'pl-8-18'); }
    var w = PJ.window({ title: 'Nowa sprawa PSIRT · ' + key, icon: 'shield-alert', size: 'lg', body: '<div class="p12-nc" data-p12w="body"></div>',
      foot: '<span class="p12-foot-hint">' + icon('lock', 'icon-sm') + 'Sprawa jest poufna od pierwszego zapisu</span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p12w="create">' + icon('check') + 'Zarejestruj sprawę</button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p12w="body"]');
        function srcFields() {
          if (st.src === 'cvd') return '<label>Zgłaszający</label><input class="input" name="reporter" value="' + esc(st.reporter) + '" placeholder="Imię i nazwisko albo pseudonim badacza" aria-label="Zgłaszający"><span class="pj-form-hint p12-err" data-err="reporter" hidden></span>' +
            '<label>E-mail</label><input class="input" name="email" type="email" value="' + esc(st.email) + '" placeholder="adres do odpowiedzi" aria-label="E-mail zgłaszającego"><span class="pj-form-hint p12-err" data-err="email" hidden></span>' +
            '<label>Embargo badacza</label><input class="input" type="date" name="embargo" value="' + esc(st.embargo) + '" aria-label="Embargo badacza"><span class="pj-form-hint">Data, do której badacz prosi o nieujawnianie (polityka CVD: domyślnie 90 dni).</span>';
          if (st.src === 'klient') {
            var co = D.company(st.company), people = D.contract(co.contract).service.contacts;
            return '<label>Firma</label><select class="select" name="company" aria-label="Firma">' + D.companies.map(function (c) { return '<option value="' + c.id + '"' + (c.id === st.company ? ' selected' : '') + '>' + esc(c.name) + ' · ' + esc(c.contract) + '</option>'; }).join('') + '</select>' +
              '<label>Osoba</label><select class="select" name="person" aria-label="Osoba zgłaszająca">' + people.map(function (x) { return '<option value="' + esc(x.person) + '"' + (x.person === st.person ? ' selected' : '') + '>' + esc(x.name) + ' · ' + esc(x.role) + ' · ' + esc(x.email) + '</option>'; }).join('') + '</select>' +
              '<span class="pj-form-hint">Osoby z umowy firmy (Kontakty). Klient nie ma dostępu do TentaFlow: odpowiedzi idą e-mailem.</span>';
          }
          if (st.src === 'skaner') return '<label>Znalezisko</label><select class="select" name="finding" aria-label="Znalezisko">' + D.findings.filter(function (f) { return /^F-/.test(f.key); }).map(function (f) { return '<option value="' + f.key + '"' + (f.key === st.finding ? ' selected' : '') + '>' + f.key + ' · ' + esc(f.sev) + ' · ' + esc(f.title) + '</option>'; }).join('') + '</select>' +
            '<span class="pj-form-hint">Sprawa powstaje, gdy znalezisko potwierdzono jako podatność produktu (nie tylko komponentu).</span>';
          return '<label>Komponent</label><input class="input" name="component" value="' + esc(st.component) + '" placeholder="np. libxml2 2.12.6 (z SBOM wydania)" aria-label="Komponent"><span class="pj-form-hint p12-err" data-err="component" hidden></span>' +
            '<label>Advisory opiekuna</label><input class="input" name="advisory" value="' + esc(st.advisory) + '" placeholder="CVE, GHSA albo adres advisory" aria-label="Advisory opiekuna"><span class="pj-form-hint">Jeśli przygotujemy poprawkę, przekazujemy ją opiekunowi komponentu (art. 13 ust. 6).</span>';
        }
        function craBox() {
          if (st.exploited !== 'tak') return '<div class="p12-cra is-off">' + icon('clock') + '<span><b>Zegar CRA nie startuje</b><span>' + (st.exploited === 'nie' ? 'Podatność nie jest aktywnie wykorzystywana: zgłoszenie do ENISA nie jest wymagane (art. 14 ust. 1). Obsługa według polityki organizacji (wzorem Załącznika I część II CRA; jako przepis obejmie wydania wprowadzone od 11.12.2027).' : 'Brak wiarygodnych dowodów wykorzystania. Gdy się pojawią, zaznacz „tak” i zapisz chwilę powzięcia wiedzy.') + '</span></span></div>';
          if (st.aware !== 'tak') return '<div class="p12-cra is-warn">' + icon('alert') + '<span><b>Aktywnie wykorzystywana, wiedza jeszcze nie powzięta</b><span>Wstępną ocenę trzeba zrobić niezwłocznie; zegar 24 h / 72 h startuje od chwili powzięcia wiedzy (wytyczne C/2026/6013 pkt 211-215).</span></span></div>';
          return '<div class="p12-cra is-on">' + icon('timer') + '<span><b>Zegar CRA startuje ' + F.dt(st.awareAt) + '</b><span>wczesne ostrzeżenie do <b>' + F.dt(addHours(st.awareAt, 24)) + '</b> · zgłoszenie do <b>' + F.dt(addHours(st.awareAt, 72)) + '</b> · raport końcowy 14 dni od udostępnienia środka zaradczego · przez ENISA SRP do CSIRT NASK (CERT Polska)</span></span></div>';
        }
        function paint() {
          var ackOn = st.src === 'cvd' || st.src === 'klient';
          host.innerHTML = '<div class="pj-form">' +
            '<label>Tytuł</label><input class="input" name="title" value="' + esc(st.title) + '" placeholder="Krótki opis podatności" aria-label="Tytuł" autofocus><span class="pj-form-hint p12-err" data-err="title" hidden></span>' +
            '<label>Źródło</label><div class="p12-srcs" role="radiogroup" aria-label="Źródło">' + SOURCES.map(function (x) { return '<button class="p12-src' + (x[0] === st.src ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + (x[0] === st.src) + '" data-p12w-src="' + x[0] + '">' + icon(x[2]) + '<span class="cell-2"><b>' + esc(x[1]) + '</b><span>' + esc(x[3]) + '</span></span></button>'; }).join('') + '</div>' +
            srcFields() +
            '<label>Otrzymano</label><input class="input" type="datetime-local" name="received" value="' + st.received + '" max="' + NOW + '" aria-label="Otrzymano">' +
            '<label>Produkty</label><div class="p12-prods">' + PRODUCTS.map(function (x) { return '<label class="p12-check"><input type="checkbox" name="prod-' + x[0] + '"' + (st.products[x[0]] ? ' checked' : '') + '> ' + x[1] + '</label>'; }).join('') + '<span class="pj-muted">sprawa może dotyczyć kilku produktów; zadania naprawcze żyją w ich projektach</span></div><span class="pj-form-hint p12-err" data-err="prod" hidden></span>' +
            '<label>Ważność wstępna</label><select class="select" name="sev" aria-label="Ważność wstępna"><option value="">do oceny</option>' + ['Low', 'Medium', 'High', 'Critical'].map(function (v) { return '<option' + (v === st.sev ? ' selected' : '') + '>' + v + '</option>'; }).join('') + '</select>' +
            '<label>Aktywnie wykorzystywana</label><div class="segmented p12-seg" role="group" aria-label="Aktywnie wykorzystywana">' + [['nie-wiadomo', 'nie wiadomo'], ['nie', 'nie'], ['tak', 'tak']].map(function (x) { return '<button type="button" data-p12w-expl="' + x[0] + '"' + (x[0] === st.exploited ? ' class="active"' : '') + '>' + x[1] + '</button>'; }).join('') + '</div>' +
            '<label>Powzięcie wiedzy</label><div class="segmented p12-seg" role="group" aria-label="Powzięcie wiedzy">' + [['nie', 'jeszcze nie: ocena w toku'], ['tak', 'zapisz chwilę']].map(function (x) { return '<button type="button" data-p12w-aware="' + x[0] + '"' + (x[0] === st.aware ? ' class="active"' : '') + '>' + x[1] + '</button>'; }).join('') + '</div>' +
            (st.aware === 'tak' ? '<label>Chwila</label><input class="input" type="datetime-local" name="awareAt" value="' + st.awareAt + '" max="' + NOW + '" aria-label="Chwila powzięcia wiedzy"><span class="pj-form-hint p12-err" data-err="awareAt" hidden></span>' +
              '<label>Uzasadnienie</label><textarea class="textarea" name="why" rows="3" placeholder="Co dało rozsądną pewność? Np. odtworzenie na środowisku testowym, logi klienta z udanym wykorzystaniem." aria-label="Uzasadnienie chwili powzięcia wiedzy">' + esc(st.why) + '</textarea><span class="pj-form-hint p12-err" data-err="why" hidden></span>' +
              '<span class="pj-form-hint">Wiedza = rozsądna pewność po niezwłocznej wstępnej ocenie (wytyczne Komisji C/2026/6013 pkt 211-215). Chwila i uzasadnienie zostają w historii sprawy.</span>' : '') +
            '<div class="span">' + craBox() + '</div>' +
            '<label>Poufność</label><div class="p12-prods"><span class="st conf">' + icon('lock') + 'poufna</span><span class="pj-muted">dostęp:</span><label class="p12-check"><input type="checkbox" checked disabled> ' + esc(D.person('jm').name) + ' (prowadzi)</label>' +
              [['ps', 'zadanie naprawcze'], ['kd', 'wydania'], ['mk', 'eskalacja']].map(function (x) { return '<label class="p12-check"><input type="checkbox" name="acc-' + x[0] + '"' + (st.access[x[0]] ? ' checked' : '') + '> ' + esc(D.person(x[0]).name) + ' <span class="pj-muted">(' + x[1] + ')</span></label>'; }).join('') + '</div>' +
            '<span class="pj-form-hint">Bez dostępu poufnego sprawy nie widać nawet w liczbach. Agenci pracują w niej tylko na modelu lokalnym.</span>' +
            '<label>Potwierdzenie przyjęcia</label>' + (ackOn ? '<div class="p12-ack"><label class="p12-check"><input type="checkbox" name="ack"' + (st.ack ? ' checked' : '') + '> wyślij teraz e-mailem z security@solutio.pl</label><span class="pj-muted">termin: 2 dni robocze, do <b>' + F.dt(ackDue()) + '</b> (praktyka CVD, nie przepis)</span></div>'
              : '<div class="pj-muted p12-ack">' + (st.src === 'skaner' ? 'nie dotyczy: znalezisko z własnego skanera' : 'nie dotyczy: opiekun komponentu nie czeka na potwierdzenie') + '</div>') +
            '<label>Prowadzi</label><div>' + PJ.who('jm', { size: 'sm' }) + ' <span class="pj-muted">procedura „Podatność (PSIRT, CRA)” v2, krok ' + (st.aware === 'tak' && st.exploited === 'tak' ? 'Wczesne ostrzeżenie 24 h' : 'Ocena') + '</span></div>' +
            '</div>';
          PJ.hydrate(host);
        }
        function sync(n) {
          if (!n.name) return;
          if (n.name.indexOf('prod-') === 0) st.products[n.name.slice(5)] = n.checked;
          else if (n.name.indexOf('acc-') === 0) st.access[n.name.slice(4)] = n.checked;
          else if (n.name === 'ack') st.ack = n.checked;
          else st[n.name] = n.value;
        }
        host.addEventListener('input', function (e) { sync(e.target); if (e.target.name === 'awareAt' || e.target.name === 'received') { var b = host.querySelector('.p12-cra'); if (b) b.parentNode.innerHTML = craBox(); } });
        host.addEventListener('change', function (e) { sync(e.target); if (e.target.name === 'company') { st.person = ''; paint(); } else if (e.target.name === 'received') paint(); });
        host.addEventListener('click', function (e) {
          var b = e.target.closest('[data-p12w-src], [data-p12w-expl], [data-p12w-aware]');
          if (!b) return;
          if (b.hasAttribute('data-p12w-src')) st.src = b.getAttribute('data-p12w-src');
          else if (b.hasAttribute('data-p12w-expl')) st.exploited = b.getAttribute('data-p12w-expl');
          else st.aware = b.getAttribute('data-p12w-aware');
          paint();
        });
        bd.querySelector('[data-p12w="create"]').addEventListener('click', function () {
          if (!err(bd, 'title', st.title.trim().length < 6 ? 'Wpisz tytuł (krótki opis podatności)' : '')) return;
          if (st.src === 'cvd' && !err(bd, 'email', /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(st.email) ? '' : 'Podaj adres e-mail do odpowiedzi')) return;
          if (st.src === 'upstream' && !err(bd, 'component', st.component.trim() ? '' : 'Podaj komponent z SBOM')) return;
          if (!err(bd, 'prod', st.products.nextapp || st.products.tentaflow ? '' : 'Wybierz co najmniej jeden produkt')) return;
          if (st.aware === 'tak') {
            if (!err(bd, 'awareAt', st.awareAt < st.received ? 'Wiedza nie może być powzięta przed otrzymaniem zgłoszenia' : st.awareAt > NOW ? 'Chwila jest w przyszłości' : '')) return;
            if (!err(bd, 'why', st.why.trim().length < 20 ? 'Uzasadnienie chwili powzięcia wiedzy jest wymagane (wytyczne Komisji)' : '')) return;
          }
          w.close();
          var co = D.company(st.company), person = st.src === 'klient' ? (D.contract(co.contract).service.contacts.filter(function (x) { return x.person === st.person; })[0] || D.contract(co.contract).service.contacts[0]) : null;
          var src = st.src === 'cvd' ? 'badacz (CVD): ' + (st.reporter || st.email) : st.src === 'klient' ? 'klient: ' + co.short + ', ' + person.name : st.src === 'skaner' ? 'skaner: ' + st.finding : 'upstream: ' + st.component + (st.advisory ? ' (' + st.advisory + ')' : '');
          var exploited = st.exploited === 'tak', aware = st.aware === 'tak' ? st.awareAt : null;
          var clocks = {};
          if (st.src === 'cvd' || st.src === 'klient') clocks.ack = { label: 'Potwierdzenie przyjęcia', due: ackDue(), cal: 'pl-8-18', met: st.ack ? { at: NOW, by: 'jm' } : null };
          if (exploited && aware) { clocks.early = { label: 'Wczesne ostrzeżenie 24 h', due: addHours(aware, 24), cal: '24/7', start: aware }; clocks.report = { label: 'Zgłoszenie 72 h', due: addHours(aware, 72), cal: '24/7', start: aware }; }
          if (clocks.ack && !clocks.ack.met) delete clocks.ack.met;
          var row = { id: key, kind: 'psirt', local: true, key: key, title: st.title.trim(), products: PRODUCTS.filter(function (x) { return st.products[x[0]]; }).map(function (x) { return x[0]; }), sev: st.sev || 'do oceny', exploited: exploited,
            lead: 'jm', proc: 'podatnosc', step: exploited && aware ? 'wczesne-ostrzezenie' : 'ocena', clocks: Object.keys(clocks).length ? clocks : null, awareness: aware, awarenessWhy: st.why.trim(), received: st.received, src: src,
            access: ['jm'].concat(Object.keys(st.access).filter(function (k) { return st.access[k]; })), closed: null };
          api.add(row);
          var ackTo = st.src === 'cvd' ? st.email : person ? person.email : null;
          PJ.toast('Zarejestrowano ' + key + (st.ack && ackTo ? '; potwierdzenie przyjęcia wysłane do ' + ackTo : '') + (exploited && aware ? '; zegar CRA: wczesne ostrzeżenie do ' + F.dt(addHours(aware, 24)) : ''), { icon: 'shield-alert', duration: 7000 });
        });
        paint();
      } });
    return w;
  }
  function err(bd, name, msg) {
    var e = bd.querySelector('[data-err="' + name + '"]'), f = bd.querySelector('[name="' + name + '"]');
    if (f) f.classList.toggle('is-invalid', !!msg);
    if (e) { e.textContent = msg || ''; e.hidden = !msg; }
    if (msg) { if (f && f.focus) f.focus(); if (!e) PJ.toast(msg, { tone: 'warn' }); }
    return !msg;
  }

  // ----- Zamknięcie sprawy: conditions from the case, the decision and the review after the fact -----
  function closeConditions(r) {
    var out = [], p = r.e || {};
    if (r.clocks && r.clocks.ack) out.push([r.clocks.ack.met ? 'ok' : 'bad', 'Potwierdzenie przyjęcia zgłaszającemu', r.clocks.ack.met ? 'wysłane ' + F.dt(r.clocks.ack.met.at) : 'termin ' + F.dt(r.clocks.ack.due)]);
    if (r.exploited) ['early', 'report', 'final'].forEach(function (k) { var c = r.clocks && r.clocks[k]; if (!c) { out.push(['bad', k === 'final' ? 'Raport końcowy do ENISA' : 'Zgłoszenie do ENISA', 'jeszcze nie wysłane']); return; } out.push([c.met ? 'ok' : 'bad', c.label, c.met ? 'wysłane ' + F.dt(c.met.at) + (c.receipt ? ' · ' + c.receipt : '') : 'termin ' + F.dt(c.due)]); });
    else out.push(['ok', 'Zgłoszenia do ENISA', 'niewymagane: brak aktywnego wykorzystania (art. 14 ust. 1)']);
    if (p.lines) Object.keys(p.lines).forEach(function (l) { var done = /wydane/.test(p.lines[l]); out.push([done ? 'ok' : 'bad', 'Poprawka w linii ' + l, p.lines[l]]); });
    if (p.notify) { var left = p.notify.filter(function (n) { return !/wysłane/.test(n.state); }); out.push([left.length ? 'bad' : 'ok', 'Klienci powiadomieni (art. 14 ust. 8)', left.length ? 'do wysłania: ' + left.map(function (n) { return D.client(n.client).short; }).join(', ') : 'wszyscy']); }
    if (p.key === 'SEC-2026-014') out.push(['bad', 'Advisory CSAF opublikowane', 'embargo do 15.12, publikacja po 2.5.0']);
    return out;
  }
  function closeCaseWindow(r, api) {
    if (!r) return null;
    var conds = closeConditions(r), blocked = conds.some(function (c) { return c[0] === 'bad'; }) && (r.exploited || (r.e && r.e.lines));
    var st = { decision: '', release: '2.5.0', dup: '', good: '', bad: '', actions: '', tasks: true, tellReporter: !!(r.clocks && r.clocks.ack) };
    var opened = r.received ? Math.max(1, Math.round((toMin(NOW) - toMin(r.received)) / 1440)) : null;
    var w = PJ.window({ title: 'Zamknij sprawę ' + r.key, icon: 'check-circle', size: 'lg', body: '<div class="p12-cl" data-p12w="body"></div>',
      foot: '<span class="p12-foot-hint">' + icon('archive', 'icon-sm') + 'Zamknięta sprawa zostaje jako dowód; da się ją otworzyć ponownie</span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button>' +
        (blocked ? '<button class="btn" type="button" data-p12w="plan">' + icon('calendar') + 'Zaplanuj przegląd po fakcie</button><button class="btn btn-primary" type="button" aria-disabled="true" data-tip-wide data-tip="Najpierw spełnij warunki: zgłoszenia CRA, poprawki we wszystkich liniach, powiadomienia i advisory">' + icon('check-circle') + 'Zamknij sprawę</button>'
          : '<button class="btn btn-primary" type="button" data-p12w="close">' + icon('check-circle') + 'Zamknij sprawę</button>'),
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p12w="body"]');
        function paint() {
          host.innerHTML = '<div class="p12-cl-head"><span class="cell-ico p12-lico">' + icon('shield-alert') + '</span><span class="cell-2"><span class="cell-title">' + esc(r.title) + '</span><span class="cell-sub"><span class="pj-key">' + esc(r.key) + '</span> · ' + esc(r.sev) + (opened ? ' · otwarta ' + opened + ' ' + PJ.plural(opened, 'dzień', 'dni', 'dni') : '') + ' · krok ' + esc(stepLabel(r)) + '</span></span>' + PJ.confBadge() + '</div>' +
            '<section class="p12-cl-sec"><div class="pj-sec-title">' + icon('list-ordered') + 'Warunki zamknięcia</div><div class="p12-conds">' + conds.map(function (c) { return '<div class="p12-cond is-' + c[0] + '">' + icon(c[0] === 'ok' ? 'check-circle' : 'x-circle') + '<span class="cell-2"><span class="cell-title">' + esc(c[1]) + '</span><span class="cell-sub">' + esc(c[2]) + '</span></span></div>'; }).join('') + '</div>' +
            (blocked ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('lock') + 'Sprawy nie da się jeszcze zamknąć</div><div class="pj-box-text">Podatność jest aktywnie wykorzystywana: zamknięcie przychodzi po raporcie końcowym, wydaniu poprawek we wszystkich wspieranych liniach, powiadomieniu klientów i publikacji advisory. Przegląd po fakcie możesz zaplanować już teraz.</div></div>' : '') + '</section>' +
            (blocked ? '' : '<section class="p12-cl-sec"><div class="pj-sec-title">' + icon('flag') + 'Decyzja</div><div class="p12-decs" role="radiogroup" aria-label="Decyzja">' + [['naprawiona', 'Naprawiona', 'poprawka w wydaniu'], ['niepotwierdzona', 'Niepotwierdzona', 'nie da się odtworzyć ani wykorzystać'], ['duplikat', 'Duplikat', 'ta sama podatność w innej sprawie'], ['ryzyko', 'Ryzyko zaakceptowane', 'wyjątek z terminem i środkami kompensującymi']].map(function (d) {
                return '<button class="p12-dec' + (st.decision === d[0] ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + (st.decision === d[0]) + '" data-p12w-dec="' + d[0] + '"><b>' + d[1] + '</b><span>' + d[2] + '</span></button>';
              }).join('') + '</div>' +
              (st.decision === 'naprawiona' ? '<div class="pj-form"><label>Wydanie z poprawką</label><select class="select" name="release" aria-label="Wydanie z poprawką">' + D.releases.filter(function (x) { return !x.product; }).map(function (x) { return '<option' + (x.v === st.release ? ' selected' : '') + '>' + x.v + '</option>'; }).join('') + '</select><span class="pj-form-hint">VEX produktu dostaje status fixed; advisory CSAF po publikacji wydania.</span></div>' : '') +
              (st.decision === 'duplikat' ? '<div class="pj-form"><label>Sprawa główna</label><select class="select" name="dup" aria-label="Sprawa główna">' + api.rows().filter(function (x) { return x.key !== r.key && x.kind === 'psirt'; }).map(function (x) { return '<option value="' + x.key + '">' + x.key + ' · ' + esc(x.title) + '</option>'; }).join('') + '</select></div>' : '') +
              (st.decision === 'ryzyko' ? '<div class="pj-box is-warn"><div class="pj-box-text">Akceptację ryzyka zatwierdza osoba inna niż wnioskodawca (Magdalena Kamińska); polityka organizacji: w okresie wsparcia znana podatność wykorzystywalna dostaje poprawkę (wzorem Załącznika I część II; przepis dla wydań od 11.12.2027).</div></div>' : '') + '</section>' +
              '<section class="p12-cl-sec"><div class="pj-sec-title">' + icon('history') + 'Przegląd po fakcie</div><div class="pj-form">' +
              '<label>Co zadziałało</label><textarea class="textarea" name="good" rows="2" placeholder="Np. potwierdzenie przyjęcia następnego dnia roboczego, ocena w 2 dni" aria-label="Co zadziałało">' + esc(st.good) + '</textarea><span class="pj-form-hint p12-err" data-err="good" hidden></span>' +
              '<label>Co poprawić</label><textarea class="textarea" name="bad" rows="2" placeholder="Np. brak testu enumeracji kont w regresji" aria-label="Co poprawić">' + esc(st.bad) + '</textarea><span class="pj-form-hint p12-err" data-err="bad" hidden></span>' +
              '<label>Działania</label><textarea class="textarea" name="actions" rows="2" placeholder="Jedno działanie w wierszu; każde może stać się zadaniem" aria-label="Działania">' + esc(st.actions) + '</textarea>' +
              '<span class="pj-form-hint"><label class="p12-check"><input type="checkbox" name="tasks"' + (st.tasks ? ' checked' : '') + '> utwórz zadania w projekcie NextApp z działań (typ Bezpieczeństwo)</label></span>' +
              (st.tellReporter !== null && r.clocks && r.clocks.ack ? '<label>Zgłaszający</label><label class="p12-check"><input type="checkbox" name="tellReporter"' + (st.tellReporter ? ' checked' : '') + '> wyślij wiadomość zamykającą (wynik, podziękowanie w advisory za zgodą)</label>' : '') +
              '</div></section>');
        }
        host.addEventListener('click', function (e) { var b = e.target.closest('[data-p12w-dec]'); if (b) { st.decision = b.getAttribute('data-p12w-dec'); paint(); } });
        host.addEventListener('input', function (e) { var n = e.target; if (n.name && n.type !== 'checkbox') st[n.name] = n.value; });
        host.addEventListener('change', function (e) { var n = e.target; if (n.type === 'checkbox') st[n.name] = n.checked; else if (n.name) st[n.name] = n.value; });
        var plan = bd.querySelector('[data-p12w="plan"]');
        if (plan) plan.addEventListener('click', function () {
          var due = r.clocks && r.clocks.final ? addHours(r.clocks.final.due, 24).slice(0, 10) : '2026-12-17';
          w.close();
          PJ.toast('Przegląd po fakcie ' + r.key + ' zaplanowany na ' + F.date(due) + ' (po raporcie końcowym); zaproszenie: ' + D.person('jm').name + ', ' + D.person('ps').name + ', ' + D.person('kd').name, { icon: 'calendar', undo: function () {} });
        });
        var go = bd.querySelector('[data-p12w="close"]');
        if (go) go.addEventListener('click', function () {
          if (!st.decision) { PJ.toast('Wybierz decyzję', { tone: 'warn' }); return; }
          if (!err(bd, 'good', st.good.trim().length < 10 ? 'Przegląd po fakcie: co zadziałało' : '')) return;
          if (!err(bd, 'bad', st.bad.trim().length < 10 ? 'Przegląd po fakcie: co poprawić' : '')) return;
          var label = { naprawiona: 'naprawiona w ' + st.release, niepotwierdzona: 'niepotwierdzona', duplikat: 'duplikat ' + (bd.querySelector('[name="dup"]') ? bd.querySelector('[name="dup"]').value : ''), ryzyko: 'ryzyko zaakceptowane (do zatwierdzenia przez MK)' }[st.decision];
          var n = st.tasks ? st.actions.split('\n').filter(function (x) { return x.trim(); }).length : 0;
          w.close();
          var was = CLOSED[r.key];
          CLOSED[r.key] = { at: NOW, by: 'jm', decision: label, review: { good: st.good.trim(), bad: st.bad.trim(), actions: st.actions.trim() || 'brak' } };
          api.closed(r);
          PJ.toast(r.key + ' zamknięta: ' + label + (n ? '; utworzono ' + n + ' ' + PJ.plural(n, 'zadanie', 'zadania', 'zadań') : '') + (st.tellReporter && r.clocks && r.clocks.ack ? '; wiadomość do zgłaszającego wysłana' : ''), { icon: 'check-circle', undo: function () { if (was) CLOSED[r.key] = was; else delete CLOSED[r.key]; api.closed(r); } });
        });
        paint();
      } });
    return w;
  }
})();
