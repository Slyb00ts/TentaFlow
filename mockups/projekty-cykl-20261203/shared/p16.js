// ===== File: p16.js - P16 Zgodność CRA i SSDLC: CRA profile, Annex I matrix, SSDLC phases with SSDF / SAMM / IEC 62443-4-1 map, Annex VII documentation; TentaFlow category assessment =====
// Views (segmented, also as scenes): przeglad (default) | zalacznik | ssdlc | dokumentacja. Scene "tentaflow" switches the
// panel to the TentaFlow project and shows its CRA profile with the questions about the core functionality (założenia 12.2).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), C = D.cra, f = D.facts.cra;
  function q(n) { return doc.querySelector('[data-p16="' + n + '"]'); }
  var body = q('body');
  var NOW_DAY = D.time.toMin(D.NOW.slice(0, 10));
  function days(iso) { return Math.round((D.time.toMin(iso) - NOW_DAY) / 1440); }
  var ST = { ok: ['ok', 'spełnione'], czesciowo: ['warn', 'częściowo'], brak: ['bad', 'brak'] };
  var PROC_TIP = 'Moduł A: wewnętrzna kontrola producenta bez jednostki notyfikowanej (produkt domyślny; klasa I tylko przy pełnym zastosowaniu norm zharmonizowanych, wspólnych specyfikacji albo europejskiej certyfikacji co najmniej na poziomie „substantial”). Moduł B+C: jednostka notyfikowana bada typ i wydaje certyfikat, producent pilnuje zgodności każdej wersji z typem (klasa I bez norm, klasa II). Moduł H: jednostka notyfikowana zatwierdza i nadzoruje cały system jakości (zamiast B+C). Produkty krytyczne: europejski certyfikat cyberbezpieczeństwa tylko wtedy, gdy Komisja przyjmie akt delegowany; do tego czasu jak klasa II.';

  // =============================================================================
  // Annex I: control and evidence per requirement (states and tasks come from PJ_DATA.cra.annex)
  // =============================================================================
  var CTRL = {
    'I(2)(a)': ['Bramka bezpieczeństwa wydania: brak High i Critical bez decyzji lub wyjątku; codzienne sprawdzanie wydanych wersji', [['Przebiegi skanerów 03.12', 'p10-podatnosci.html?scene=skany'], ['Decyzje VEX', 'p10-podatnosci.html']], 'Dla 2.5.0 rozstrzyga bramka: F-1042 czeka na decyzję VEX.'],
    'I(2)(b)': ['Lista kontrolna konfiguracji domyślnej; test e2e resetu do ustawień fabrycznych', [['Wymagania bezpieczeństwa ASVS L2.xlsx', 'item:d-asvs'], ['Runda 2.5.0-rc.2', 'round:tr-250rc2']]],
    'I(2)(c)': ['Mechanizm automatycznych aktualizacji bezpieczeństwa z powiadomieniem, odroczeniem i rezygnacją', [], 'Brak w 2.5.0: aktualizacje instaluje administrator klienta ręcznie.'],
    'I(2)(d)': ['Uwierzytelnianie, role (w tym Audytor tylko do odczytu), zakresy tokenów API', [['Model zagrożeń - API raportów', 'item:d-threat'], ['Raport pentestu 2.4 - SecureLab.pdf', 'item:d-pentest']], 'Brakuje powiadamiania administratora o próbach nieuprawnionego dostępu; obejście autoryzacji w API eksportu (SEC-2026-014) naprawione w 2.5.0.'],
    'I(2)(e)': ['TLS 1.3 dla połączeń, szyfrowanie kolumn z danymi wrażliwymi, sekrety w magazynie kluczy', [['Wymagania bezpieczeństwa ASVS L2.xlsx', 'item:d-asvs']]],
    'I(2)(f)': ['Podpisane obrazy i paczki (cosign), provenance SLSA Build L2, sumy kontrolne konfiguracji', [['Podpis i provenance 2.5.0-rc.2', 'p11-sbom.html']]],
    'I(2)(g)': ['Rejestr pól z danymi osobowymi, retencja dzienników 183 dni', [['Specyfikacja funkcjonalna NextApp 2.5.pdf', 'item:d-spec']]],
    'I(2)(h)': ['Limity żądań API, kolejka importu, testy obciążeniowe widoku szafy', [['Specyfikacja funkcjonalna NextApp 2.5.pdf', 'item:d-spec']]],
    'I(2)(i)': ['Ograniczenie częstotliwości odpytywania Modbus, BACnet i SNMP; tryb tylko do odczytu dla urządzeń', [['Przegląd architektury 28.11.m4a', 'item:d-arch']]],
    'I(2)(j)': ['Wyłączone nieużywane endpointy, nagłówki bezpieczeństwa, minimalny obraz bazowy', [['Znalezisko F-1040', 'finding:F-1040'], ['Znalezisko F-1031', 'finding:F-1031']], 'Brak nagłówka Permissions-Policy (F-1040); ujawnienie wersji serwera ma wyjątek do 29.01.2027.'],
    'I(2)(k)': ['Najmniejsze uprawnienia kont usług, oddzielenie API raportów od administracyjnego', [['Przegląd architektury 28.11.m4a', 'item:d-arch']]],
    'I(2)(l)': ['Dziennik zdarzeń bezpieczeństwa w aplikacji', [['Specyfikacja funkcjonalna NextApp 2.5.pdf', 'item:d-spec']], 'Brakuje rezygnacji użytkownika z rejestrowania i eksportu zdarzeń do SIEM klienta.'],
    'I(2)(m)': ['Trwałe usunięcie danych i ustawień użytkownika z kopią potwierdzenia', [], 'Brak w 2.5.0: dane usuwa się logicznie, kopie zapasowe zostają.'],
    'II(1)': ['SBOM każdego wydania z własnego generatora, podpisany', [['SBOM 2.5.0-rc.2 (412 komponentów)', 'p11-sbom.html']]],
    'II(2)': ['Terminy naprawy według CVSS i umów klientów, backporty do linii wspieranych, wydania bezpieczeństwa', [['Znaleziska', 'p10-podatnosci.html'], ['Wydania i backporty', 'p08-wydania.html']]],
    'II(3)': ['SAST, sekrety, SCA i DAST przy każdym kandydacie; pentest raz na wydanie', [['Przebiegi skanerów', 'p10-podatnosci.html?scene=skany']], 'Pentest 2.5 zaplanowany na 07-11.12 (SecureLab); SAST i DAST działają w trybie CI, usługi nie są zainstalowane.'],
    'II(4)': ['Advisory CSAF po wydaniu poprawki i końcu embargo, changelog bezpieczeństwa', [['Sprawa SEC-2026-014', 'p12-psirt.html']]],
    'II(5)': ['Polityka skoordynowanego ujawniania, security.txt', [['Polityka ujawniania podatności (CVD).docx', 'item:d-cvd']]],
    'II(6)': ['Adres security@solutio.pl, zgłaszanie podatności opiekunom komponentów (art. 13 ust. 6)', [['Polityka ujawniania podatności (CVD).docx', 'item:d-cvd']]],
    'II(7)': ['Podpisane paczki aktualizacji, weryfikacja podpisu przy instalacji, kanał HTTPS', [['Podpis i provenance 2.5.0-rc.2', 'p11-sbom.html']]],
    'II(8)': ['Wydania bezpieczeństwa bez opłat dla linii wspieranych, advisory do klientów z rejestru instalacji', [['Wydania', 'p08-wydania.html']]]
  };
  var annexRows = C.annex.map(function (a) { var c = CTRL[a.id] || ['', []]; return { id: a.id, text: a.text, state: a.state, task: a.task, ctrl: c[0], ev: c[1], note: c[2] || '', part: a.id.indexOf('II') === 0 ? 'II' : 'I', created: null }; });
  function evLink(e) { var ref = e[1]; return /\.html/.test(ref) ? '<a class="p16-ev" href="' + ref + '">' + icon('arrow-r', 'icon-sm') + esc(e[0]) + '</a>' : '<button class="p16-ev" type="button" data-entity="' + ref + '" data-peek="' + ref + '">' + icon('file-text', 'icon-sm') + esc(e[0]) + '</button>'; }

  // =============================================================================
  // SSDLC: phases of 2.5.0 with exit criteria and the map to SSDF 1.1, SAMM 2, IEC 62443-4-1
  // =============================================================================
  var PHASES = {
    wymagania: { crit: [['ok', 'Wymagania bezpieczeństwa ASVS L2 przypisane do wydania (236 z 286 spełnionych)'], ['ok', 'Wpływ na bezpieczeństwo oceniony w każdym zadaniu']], ssdf: ['PO.1', 'PW.1.1'], samm: ['Design: Security Requirements'], iec: ['SR'] },
    projekt: { crit: [['ok', 'Model zagrożeń dla zmian o wpływie high (API raportów)'], ['ok', 'Przegląd architektury 28.11']], ssdf: ['PW.1', 'PW.2'], samm: ['Design: Threat Assessment', 'Design: Secure Architecture'], iec: ['SD'] },
    implementacja: { crit: [['ok', 'Review innej osoby dla każdego MR'], ['ok', 'SAST, sekrety i SCA bez High bez decyzji'], ['ok', 'Zależności z rejestrów z przypiętymi wersjami']], ssdf: ['PS.1', 'PW.4', 'PW.5', 'PW.7'], samm: ['Implementation: Secure Build', 'Verification: Architecture Assessment'], iec: ['SI'] },
    weryfikacja: { crit: [['ok', 'DAST na środowisku testowym (ZAP, 01.12)'], ['info', 'Testy uprawnień w rundzie rc.2 w toku'], ['info', 'Pentest 2.5 (SecureLab) 07-11.12']], ssdf: ['PW.8', 'PW.6'], samm: ['Verification: Security Testing', 'Verification: Requirements-driven Testing'], iec: ['SVV'] },
    wydanie: { crit: [['ok', 'SBOM podpisany, provenance SLSA Build L2'], ['ok', 'Bezpieczna konfiguracja domyślna'], ['warn', 'Brak znanych podatności wykorzystywalnych: F-1042 czeka'], ['info', 'Changelog bezpieczeństwa po embargo']], ssdf: ['PS.2', 'PS.3', 'PW.9'], samm: ['Implementation: Secure Deployment'], iec: ['SUM', 'SG'] },
    utrzymanie: { crit: [['ok', 'Codzienne sprawdzanie wydanych wersji wobec nowych podatności'], ['ok', 'PSIRT i zgłoszenia CRA (SEC-2026-014 w toku)'], ['ok', 'Polityka CVD i security.txt']], ssdf: ['RV.1', 'RV.2', 'RV.3'], samm: ['Operations: Incident Management', 'Implementation: Defect Management'], iec: ['DM', 'SUM'] }
  };
  var SAMM = [['Governance', 1.9], ['Design', 1.7], ['Implementation', 2.1], ['Verification', 1.6], ['Operations', 1.7]];
  var PH_ST = { ok: ['ok', 'gotowe'], 'w-toku': ['info', 'w toku'], czeka: ['warn', 'czeka'], trwa: ['accent', 'trwa'] };

  // =============================================================================
  // Annex VII documentation (9 sections of 2.5), declaration and Annex II information
  // =============================================================================
  var DOCS = [
    ['1', 'Ogólny opis produktu', 'przeznaczenie, wersje istotne dla zgodności, informacje z Załącznika II', 'ok', 'specyfikacja 2.5, profil CRA'],
    ['2a', 'Projekt, rozwój i architektura', 'jak komponenty się łączą, procesy produkcji i ich walidacja', 'ok', 'przegląd architektury, pipeline'],
    ['2b', 'Procesy obsługi podatności', 'SBOM, polityka CVD, adres kontaktowy, bezpieczna dystrybucja aktualizacji', 'ok', 'SBOM, CVD, security.txt, podpis'],
    ['3', 'Ocena ryzyka cyberbezpieczeństwa', 'jak stosowane są wymagania Załącznika I część I', 'czesciowo', 'brakuje uzasadnień dla I(2)(c) i I(2)(m)'],
    ['4', 'Informacje użyte do ustalenia okresu wsparcia', 'okres wsparcia linii 2.5 do 31.12.2031 z uzasadnieniem', 'ok', 'polityka linii wsparcia'],
    ['5', 'Zastosowane normy i specyfikacje', 'brak norm zharmonizowanych: opis rozwiązań (ASVS, SSDF, IEC 62443-4-1, EN 40000-1-2)', 'ok', 'mapa SSDLC'],
    ['6', 'Raporty z testów zgodności', 'testy części I i II Załącznika I', 'w-toku', 'runda rc.2, pentest 07-11.12'],
    ['7', 'Kopia deklaracji zgodności UE', 'po zamknięciu oceny zgodności', 'czeka', 'szkic deklaracji'],
    ['8', 'SBOM', 'na uzasadniony wniosek organu nadzoru rynku', 'ok', 'SBOM 2.5.0-rc.2, podpisany']
  ];
  var DOC_ST = { ok: ['ok', 'gotowa'], czesciowo: ['warn', 'częściowo'], 'w-toku': ['info', 'w toku'], czeka: ['muted', 'czeka'] };
  var ANNEX2 = [['ok', 'Dane producenta'], ['ok', 'Punkt kontaktowy do zgłaszania podatności i miejsce polityki CVD'], ['ok', 'Identyfikacja produktu i wersji'], ['ok', 'Przeznaczenie, środowisko i właściwości bezpieczeństwa'],
    ['ok', 'Znane okoliczności prowadzące do istotnego ryzyka'], ['muted', 'Adres URL deklaracji zgodności UE (po wystawieniu)'], ['ok', 'Rodzaj wsparcia i data końca wsparcia (31.12.2031)'],
    ['warn', 'Instrukcje: wyłączenie automatycznych aktualizacji (czeka na I(2)(c)), bezpieczne usunięcie danych (czeka na I(2)(m))'], ['ok', 'Gdzie jest SBOM: na życzenie klienta (udostępnienie jest dobrowolne)']];

  // =============================================================================
  // TentaFlow: questions about the core functionality (założenia 12.2, implementing regulation (EU) 2025/2392)
  // =============================================================================
  var TF_Q = [
    { q: 'Czy podstawową funkcją jest zarządzanie tożsamością lub dostępem uprzywilejowanym?', cls: 'klasa I (Załącznik III, część I)', a: 'nie', who: 'jm', at: '2026-11-20',
      why: 'Użytkownicy, role i SSO są funkcją pomocniczą platformy AI. Produkt nie jest sprzedawany do zarządzania tożsamościami w organizacji klienta.' },
    { q: 'Czy produkt jest wirtualną siecią prywatną (VPN)?', cls: 'klasa I (Załącznik III, część I)', a: 'nie', who: 'jm', at: '2026-11-20',
      why: 'Mesh łączy wyłącznie własne węzły platformy (QUIC, parowanie kluczami). Nie jest ogólnym tunelem dla ruchu użytkownika ani jego urządzeń.' },
    { q: 'Czy produkt jest hypervisorem albo środowiskiem uruchomieniowym kontenerów?', cls: 'klasa II (Załącznik III, część II)', a: 'decyzja', who: 'jm', at: null, due: '2026-12-18',
      why: 'TentaFlow steruje zewnętrznym Dockerem i zewnętrznymi hypervisorami, sam ich nie implementuje. Do rozstrzygnięcia: czy izolacja usług i agentów (limity zasobów, odebrane uprawnienia jądra) wystarcza, żeby uznać platformę za środowisko uruchomieniowe kontenerów.' },
    { q: 'Czy produkt jest systemem zarządzania siecią (zarządza połączonymi elementami sieci, monitoruje je i steruje ich konfiguracją)?', cls: 'klasa I (Załącznik III, część I pkt 6)', a: 'decyzja', who: 'jm', at: null, due: '2026-12-18',
      why: 'Mesh TentaFlow zarządza węzłami: paruje je, monitoruje i wdraża na nich usługi. Do rozstrzygnięcia: czy to zarządzanie elementami sieci w rozumieniu opisu z rozporządzenia 2025/2392, czy zarządzanie własnymi węzłami aplikacji.' },
    { q: 'Czy produkt jest systemem zarządzania informacjami i zdarzeniami bezpieczeństwa (SIEM)?', cls: 'klasa I (Załącznik III, część I pkt 7)', a: 'decyzja', who: 'jm', at: null, due: '2026-12-18',
      why: 'Moduł Bezpieczeństwo zbiera i koreluje wyniki skanów (SBOM, podatności, sekrety, SAST, DAST) projektów. Do rozstrzygnięcia: czy to funkcja podstawowa produktu, czy pomocnicza dla procesu wytwarzania.' }
  ];

  // =============================================================================
  // Views
  // =============================================================================
  function card(title, ic, inner, extra) { return '<section class="p16-card' + (extra || '') + '"><header class="p16-card-h">' + icon(ic) + '<span>' + title + '</span></header>' + inner + '</section>'; }
  function procLabel(text) { return '<span class="p16-proc">' + esc(text) + '<button class="p16-help" type="button" data-p16-act="procs" data-tip="' + esc(PROC_TIP) + '" data-tip-wide aria-label="Procedury oceny zgodności A, B+C i H">' + icon('info') + '</button></span>'; }
  function termsCard() {
    var T = [['2026-06-11', 'Jednostki notyfikowane (rozdział IV)'], ['2026-09-11', 'Obowiązki zgłoszeniowe (art. 14)'], ['2027-12-11', 'Pełne stosowanie CRA']];
    return card('Terminy CRA', 'calendar', '<ol class="p16-terms">' + T.map(function (x) {
      var d = days(x[0]), past = d <= 0;
      return '<li class="' + (past ? 'is-past' : 'is-next') + '"><span class="p16-term-d">' + F.date(x[0]) + '</span><span class="p16-term-t"><b>' + esc(x[1]) + '</b><span>' + (past ? 'obowiązuje od ' + (-d) + ' dni' : 'za ' + d + ' dni') + '</span></span></li>';
    }).join('') + '</ol><div class="p16-note">Art. 14 dotyczy też produktów wprowadzonych przed 11.12.2027; zdarzeń sprzed 11.09.2026 nie zgłasza się wstecz.</div>');
  }
  function normsCard() {
    return card('Stan norm', 'book', '<div class="p16-norm-alert">' + icon('alert') + '<span><b>Brak norm zharmonizowanych w Dz.U. UE</b><span>Domniemanie zgodności dają tylko normy opublikowane w Dzienniku Urzędowym; dziś żadna nie jest.</span></span></div>' +
      '<ul class="p16-norms"><li><span class="pj-key">EN 40000-1-1, 1-2</span><span>opublikowane przez CEN 18.11.2026 (słownik, zasady i ryzyko); bez domniemania zgodności; źródło wtórne, do sprawdzenia</span></li><li><span class="pj-key">EN 40000-1-3</span><span>obsługa podatności (Załącznik I część II); głosowanie formalne od 19.11.2026; źródło wtórne, do sprawdzenia</span></li><li><span class="pj-key">EN 40000-1-4</span><span>ogólne wymagania bezpieczeństwa; termin 30.10.2027; źródło wtórne, do sprawdzenia</span></li></ul>' +
      '<div class="p16-note">Dla produktu domyślnego moduł A jest dostępny bez norm. Produkt klasy I bez norm wymagałby B+C albo H.</div>');
  }
  function przegladNextApp() {
    var stack = [['ok', f.met, 'spełnione'], ['warn', f.partial, 'częściowo'], ['bad', f.missing, 'brak']];
    var profile = card('Profil CRA · Solutio (NextApp)', 'badge-check', '<dl class="pj-props p16-props">' +
      '<dt>Kategoria</dt><dd>' + PJ.st('ok', C.category) + PJ.st('warn', 'do potwierdzenia', 'hourglass') + '<span class="p16-why">Ocena wewnętrzna: podstawową funkcją jest zarządzanie infrastrukturą obiektu (DCIM, BMS). Odczyt urządzeń przez SNMP i sterowanie urządzeniami BMS mogą przypominać system zarządzania siecią (klasa I, pkt 6); uważamy je za funkcje pomocnicze, ale ocenę potwierdzi prawnik przed wydaniem 2.5.0.</span></dd>' +
      '<dt>Procedura</dt><dd>' + procLabel(C.procedure) + '</dd>' +
      '<dt>Przegląd</dt><dd>' + F.date(C.reviewed) + ' · ' + PJ.who('jm', { size: 'sm' }) + '</dd>' +
      '<dt>Okres wsparcia</dt><dd>' + esc(C.support) + '<span class="p16-why">Linia 2.5 do 31.12.2031, 5 lat od wydania linii (polityka organizacji, wzorem art. 13 ust. 8). Oczekiwany czas używania DCIM u klientów; według wytycznych Komisji C/2026/6013 5 lat to zabezpieczenie, nie wartość domyślna.</span></dd>' +
      '<dt>Stosowanie CRA</dt><dd>Pełne wymagania (Załącznik I, art. 13) obejmą wydania NextApp wprowadzone do obrotu od 11.12.2027 albo istotnie zmodyfikowane po tej dacie (art. 69 ust. 2): według roadmapy pierwsze takie wydanie przyjdzie po linii 2.6, data nieustalona.<span class="p16-why">Wydania wcześniejsze (2.3, 2.4, 2.5.0 z 15.12.2026, 2.6.0 planowane w Q1 2027) podlegają tylko art. 14, od 11.09.2026 (art. 69 ust. 3). Macierz Załącznika I dla 2.5.0 to przygotowanie i polityka organizacji, nie obowiązek tego wydania.</span></dd>' +
      '<dt>Zakres</dt><dd>wersja instalowana u klienta: CRA; usługa SaaS: NIS2</dd>' +
      '<dt>Punkt kontaktowy</dt><dd><span class="pj-key">' + esc(C.contact) + '</span><a class="pj-link p16-small" href="' + esc(C.securityTxt) + '" target="_blank" rel="noopener">security.txt</a></dd>' +
      '<dt>Polityka CVD</dt><dd><button class="pj-link" type="button" data-entity="item:d-cvd">Polityka ujawniania podatności (CVD)</button><span class="p16-why">potwierdzenie przyjęcia w 2 dni rob. (praktyka), advisory CSAF po poprawce</span></dd>' +
      '<dt>Koordynator CSIRT</dt><dd>' + esc(C.csirt) + '</dd><dt>Przedstawiciel SRP</dt><dd>' + PJ.who('jm', { size: 'sm' }) + '</dd></dl>', ' is-profile');
    var release = card('Wydanie 2.5.0', 'rocket', '<div class="p16-big"><div><span class="p16-big-v"><span data-bind="cra.met">' + f.met + '</span><small> z <span data-bind="cra.total">' + f.total + '</span></small></span><span class="p16-big-l">wymagań Załącznika I spełnionych</span></div>' +
      '<button class="p16-big-btn" type="button" data-view-go="zalacznik">' + icon('arrow-r') + 'Macierz</button></div>' +
      '<span class="pj-stack p16-stack">' + stack.map(function (s) { return '<i class="is-' + s[0] + '" style="width:' + (s[1] / f.total * 100) + '%" data-tip="' + s[1] + ' ' + s[2] + '"></i>'; }).join('') + '</span>' +
      '<div class="p16-legend">' + stack.map(function (s) { return '<span><i class="is-' + s[0] + '"></i>' + s[2] + ' <b>' + s[1] + '</b></span>'; }).join('') + '</div>' +
      '<div class="p16-mini"><button type="button" data-view-go="dokumentacja"><span>Dokumentacja techniczna</span><b><span data-bind="cra.docsReady">' + f.docsReady + '</span> z <span data-bind="cra.docs">' + f.docs + '</span></b></button>' +
      '<button type="button" data-view-go="ssdlc"><span>Fazy SSDLC</span><b>' + C.ssdlc.filter(function (p) { return p.state === 'ok'; }).length + ' z ' + C.ssdlc.length + ' gotowe</b></button>' +
      '<button type="button" data-view-go="ssdlc"><span>Samoocena SAMM ' + C.samm.year + '</span><b><span data-bind="cra.samm">' + f.samm + '</span> <small>cel <span data-bind="cra.sammTarget">' + f.sammTarget + '</span></small></b></button>' +
      '<a href="p10-podatnosci.html"><span>Bramka bezpieczeństwa</span><b class="is-warn">czeka: ' + esc(D.facts.security.gateBlocker) + '</b></a></div>' +
      '<div class="p16-missing">' + annexRows.filter(function (a) { return a.state === 'brak'; }).map(function (a) { return PJ.rowHtml('task:' + a.task, { why: a.id + ' · brak w Załączniku I' }); }).join('') + '</div>');
    var duty = card('Obowiązki zgłoszeniowe', 'shield-alert', '<button class="p16-duty" type="button" data-open-tab="psirt:SEC-2026-014"><span class="cell-2"><span class="cell-title">SEC-2026-014 · zgłoszenie 72 h do ENISA SRP</span><span class="cell-sub">wczesne ostrzeżenie wysłane 02.12 16:05 (SRP-26-PL-00871)</span></span><span data-clock="psirt:SEC-2026-014/report"></span></button>');
    return '<div class="p16-grid"><div class="p16-col">' + profile + '</div><div class="p16-col">' + release + duty + '</div><div class="p16-col">' + termsCard() + normsCard() + '</div></div>';
  }
  function przegladTentaFlow() {
    var open = TF_Q.filter(function (x) { return x.a === 'decyzja'; }).length;
    var profile = card('Profil CRA · TentaFlow', 'badge-check', '<dl class="pj-props p16-props">' +
      '<dt>Kategoria</dt><dd>' + PJ.st('warn', 'domyślna, ocena w toku') + '<span class="p16-why">O kategorii decyduje podstawowa funkcja produktu (opisy w rozporządzeniu wykonawczym (UE) 2025/2392). ' + open + ' ' + PJ.plural(open, 'pytanie czeka', 'pytania czekają', 'pytań czeka') + ' na decyzję.</span></dd>' +
      '<dt>Procedura</dt><dd>' + procLabel('moduł A, jeśli kategoria domyślna') + '<span class="p16-why">Gdyby wyszła klasa II: B+C albo H z jednostką notyfikowaną.</span></dd>' +
      '<dt>Produkt</dt><dd>platforma AI: przepływy, modele, agenci, mesh węzłów, zarządzanie kontenerami i usługami; instalowana u klienta</dd>' +
      '<dt>Zakres</dt><dd>instalacja u klienta: CRA; wersja SaaS (jeśli powstanie): NIS2; osobno AI Act</dd>' +
      '<dt>Okres wsparcia</dt><dd>linia 0.4 jest w kanale beta; okres zadeklarujemy dla pierwszej linii stabilnej</dd>' +
      '<dt>Punkt kontaktowy</dt><dd><span class="pj-key">' + esc(C.contact) + '</span></dd><dt>Koordynator CSIRT</dt><dd>' + esc(C.csirt) + '</dd>' +
      '<dt>Zatwierdza</dt><dd>' + PJ.who('jm', { size: 'sm' }) + ' <span class="pj-muted">osoba odpowiedzialna za zgodność</span></dd></dl>' +
      '<div class="p16-note">Ocena robocza do potwierdzenia przez osobę odpowiedzialną za zgodność; to nie jest porada prawna. Zmiana podstawowej funkcji albo istotna modyfikacja uruchamia ponowną ocenę.</div>', ' is-profile');
    var qs = card('Pytania o podstawową funkcję', 'list', '<div class="p16-qs">' + TF_Q.map(function (x, i) {
      var dec = x.a === 'decyzja';
      return '<article class="p16-q' + (dec ? ' is-open' : '') + '"><header><span class="p16-q-n">' + (i + 1) + '</span><b>' + esc(x.q) + '</b></header>' +
        '<div class="p16-q-cls">' + esc(x.cls) + (dec ? PJ.st('warn', 'do decyzji', 'hourglass') : PJ.st('ok', 'odpowiedź: nie', 'check')) + '</div><p>' + esc(x.why) + '</p>' +
        '<footer>' + PJ.who(x.who, { size: 'sm' }) + '<span class="pj-muted">' + (x.at ? 'odpowiedź ' + F.date(x.at) : 'decyzja do ' + F.date(x.due)) + '</span><span class="pj-spacer"></span>' +
        (dec ? '<button class="btn btn-sm" type="button" data-p16-act="opinion">' + icon('forward') + 'Poproś o opinię prawną</button><button class="btn btn-sm" type="button" aria-disabled="true" data-tip="Odpowiedź zatwierdza osoba odpowiedzialna za zgodność (Joanna Mazur)">' + icon('check') + 'Zapisz odpowiedź</button>'
          : '<button class="pj-icon-btn is-sm" type="button" data-menu="p16-q" data-ref="' + i + '" aria-label="Więcej akcji pytania" aria-haspopup="menu">' + icon('more') + '</button>') + '</footer></article>';
    }).join('') + '</div><div class="p16-note">Integracja komponentu z listy kategorii nie przenosi sama całego produktu do klasy, ale producent ocenia bezpieczeństwo całości razem z tym komponentem (motyw 3 rozporządzenia 2025/2392). Dodatkowe funkcje nie wykluczają kategorii, jeśli podstawowa funkcja jej odpowiada (motyw 4).</div>');
    return '<div class="p16-grid is-tf"><div class="p16-col">' + profile + '</div><div class="p16-col is-wide">' + qs + '</div><div class="p16-col">' + termsCard() + normsCard() + '</div></div>';
  }

  // ----- Annex I matrix (PJ.table) -----
  var annexTable = null, chips = null;
  function buildAnnex(host) {
    host.innerHTML = '<div class="p16-annex"></div>';
    var cols = [
      { key: 'req', label: 'Wymaganie', flex: 220, ideal: 290, grow: 2, pri: 1, sort: function (a) { return a.id; }, render: function (a) { return '<span class="cell-2"><span class="cell-title">' + esc(a.text) + '</span><span class="cell-sub"><span class="pj-key">' + esc(a.id) + '</span> · część ' + a.part + '</span></span>'; } },
      { key: 'ctrl', label: 'Kontrola lub środek', flex: 200, ideal: 260, grow: 2, pri: 3, sort: false, render: function (a) { return '<span class="p16-cell-text">' + esc(a.ctrl || '-') + '</span>'; } },
      { key: 'ev', label: 'Dowód', width: 190, pri: 4, sort: function (a) { return a.ev.length; }, render: function (a) { return a.ev.length ? '<span class="p16-cell-text">' + esc(a.ev[0][0]) + (a.ev.length > 1 ? ' <span class="pj-muted">+' + (a.ev.length - 1) + '</span>' : '') + '</span>' : '<span class="pj-muted">brak dowodu</span>'; } },
      { key: 'state', label: 'Stan 2.5.0', width: 116, pri: 1, sort: function (a) { return { brak: 0, czesciowo: 1, ok: 2 }[a.state]; }, render: function (a) { return PJ.st(ST[a.state][0], ST[a.state][1]); } },
      { key: 'task', label: 'Zadanie', width: 92, pri: 2, sort: function (a) { return a.task || a.created || 'z'; }, render: function (a) { var k = a.task || a.created; return k ? '<button class="pj-key p16-task" type="button" data-open-tab="task:' + k + '" data-peek="task:' + k + '">' + k + '</button>' : a.state === 'czesciowo' ? '<button class="pj-link p16-small" type="button" data-p16-act="task" data-ref="' + a.id + '">Utwórz</button>' : '<span class="pj-muted">-</span>'; } },
      { key: 'more', label: '', width: 40, pri: 1, sort: false, render: function (a) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p16-req" data-ref="' + a.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
    ];
    annexTable = PJ.table(host.querySelector('.p16-annex'), { name: 'zalacznik', label: 'Załącznik I', rows: annexRows, columns: cols, rowHeight: 56, id: function (a) { return a.id; },
      search: function (a) { return a.id + ' ' + a.text + ' ' + a.ctrl + ' ' + a.note; }, onOpen: function (a) { reqCtx(a); },
      foot: function (v, all) { var c = { ok: 0, czesciowo: 0, brak: 0 }; all.forEach(function (a) { c[a.state]++; }); return (v.length !== all.length ? '<span>Pokazano <b>' + v.length + '</b> z ' + all.length + '</span><span class="pj-sep-dot"></span>' : '') + '<span><b>' + all.length + '</b> wymagań</span><span class="pj-sep-dot"></span><span class="p16-ok">' + c.ok + ' spełnionych</span><span class="pj-sep-dot"></span><span class="p16-warn">' + c.czesciowo + ' częściowo</span><span class="pj-sep-dot"></span><span class="p16-bad">' + c.brak + ' brak</span><span class="pj-spacer"></span><span class="pj-muted p16-foot-r">Załącznik I CRA · wydanie 2.5.0 · braki jako zadania</span>'; },
      empty: function () { return '<div class="pj-empty">' + icon('badge-check') + '<b>Nic nie pasuje do filtrów</b></div>'; } });
    function cnt(fn) { return annexRows.filter(fn).length; }
    var host2 = q('chips'), fresh = host2.cloneNode(false); host2.replaceWith(fresh);
    chips = PJ.filterChips(fresh, { name: 'zalacznik', defs: [
      { key: 'stan', label: 'Stan', icon: 'circle-dot', pinned: true, options: [['ok', 'Spełnione'], ['czesciowo', 'Częściowo'], ['brak', 'Brak']].map(function (o) { return { v: o[0], label: o[1], count: cnt(function (a) { return a.state === o[0]; }) }; }) },
      { key: 'czesc', label: 'Część', icon: 'layers', pinned: true, options: [{ v: 'I', label: 'I: właściwości produktu', count: cnt(function (a) { return a.part === 'I'; }) }, { v: 'II', label: 'II: obsługa podatności', count: cnt(function (a) { return a.part === 'II'; }) }] }
    ], onChange: function (v) { annexTable.setFilter(annexFilter(v)); } });
    annexTable.setFilter(annexFilter(chips.values()));
  }
  function annexFilter(v) { return function (a) { return (!v.stan || a.state === v.stan) && (!v.czesc || a.part === v.czesc); }; }
  function reqCtx(a) {
    if (annexTable) annexTable.activate(a.id, { open: false });
    PJ.ctx({ type: 'Załącznik I · część ' + a.part, icon: 'badge-check', key: a.id, title: a.text, sub: PJ.st(ST[a.state][0], ST[a.state][1]) + '<span>wydanie 2.5.0</span>', menu: function () { return reqMenu(a.id); }, tabs: [
      { id: 'wymaganie', label: 'Kontrola i dowody', render: function () {
        return '<dl class="pj-props"><dt>Kontrola</dt><dd>' + esc(a.ctrl) + '</dd>' + (a.note ? '<dt>Uwagi</dt><dd>' + esc(a.note) + '</dd>' : '') + '</dl>' +
          '<section><div class="pj-sec-title">' + icon('file-text') + 'Dowody<span class="n">' + a.ev.length + '</span></div>' + (a.ev.length ? '<div class="p16-evs">' + a.ev.map(evLink).join('') + '</div>' : '<div class="pj-muted p16-small">Brak dowodu: wymaganie nie jest jeszcze spełnione.</div>') + '</section>' +
          (a.task ? '<section><div class="pj-sec-title">' + icon('board') + 'Zadanie</div>' + PJ.rowHtml('task:' + a.task) + '</section>' : a.state === 'czesciowo' ? '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p16-act="task" data-ref="' + a.id + '">' + icon('board') + 'Utwórz zadanie dla braku</button></div>' : '') +
          '<div class="p16-note">Dowody i dokumentacja są przechowywane co najmniej 10 lat albo przez okres wsparcia, zależnie od tego, co dłuższe (polityka organizacji; przepis dla wydań od 11.12.2027).</div>';
      } },
      { id: 'wydania', label: 'Wydania', render: function () {
        var prev = a.state === 'ok' ? 'ok' : a.id === 'II(1)' ? 'ok' : a.state === 'brak' ? 'brak' : 'czesciowo';
        return '<table class="pj-matrix"><thead><tr><th>Wydanie</th><th>Stan</th></tr></thead><tbody><tr><td class="pj-key">2.5.0</td><td>' + PJ.st(ST[a.state][0], ST[a.state][1]) + '</td></tr><tr><td class="pj-key">2.4.3</td><td>' + PJ.st(ST[prev][0], ST[prev][1]) + '</td></tr></tbody></table><div class="p16-note">Macierz liczy się osobno dla każdego wydania, bo dowody (testy, SBOM, skany) są per wersja.</div>';
      } }] });
  }
  function reqMenu(id) {
    var a = annexRows.filter(function (x) { return x.id === id; })[0];
    return [{ header: a.id }, { label: 'Pokaż kontrolę i dowody', icon: 'info', run: function () { reqCtx(a); } }, { label: 'Dodaj dowód…', icon: 'paperclip', run: function () { PJ.newItem('item', { kind: 'Pliki' }); } },
      a.task ? { label: 'Otwórz zadanie ' + a.task, icon: 'board', run: function () { PJ.openTab({ ref: 'task:' + a.task }); } } : { label: 'Utwórz zadanie…', icon: 'board', run: function () { createTask(a); } },
      { label: 'Przypisz właściciela', icon: 'user-plus', items: [{ header: 'Właściciel wymagania' }].concat(['jm', 'ak', 'pz', 'jw'].map(function (p) { var x = D.person(p); return { label: x.name, end: x.fn, run: function () { PJ.toast(a.id + ': właściciel ' + x.name, { undo: function () {} }); } }; })) },
      { label: 'Zmień stan…', icon: 'edit', disabled: 'Stan wynika z dowodów; zmienia go dodanie albo wygaśnięcie dowodu' }];
  }
  PJ.registerMenu('p16-req', function (a, id) { return reqMenu(id); });
  PJ.registerMenu('p16-q', function (a, i) {
    var x = TF_Q[+i];
    return [{ header: 'Pytanie ' + (+i + 1) }, { label: 'Kopiuj uzasadnienie', icon: 'copy', run: function () { PJ.copy(x.why, 'Uzasadnienie skopiowane'); } },
      { label: 'Poproś o ponowną ocenę', icon: 'refresh', run: function () { PJ.toast('Prośba o ponowną ocenę pytania ' + (+i + 1) + ' wysłana do Joanny Mazur', { undo: function () {} }); } },
      { label: 'Zmień odpowiedź…', icon: 'edit', disabled: 'Odpowiedź zatwierdza osoba odpowiedzialna za zgodność (Joanna Mazur)' }];
  });
  function createTask(a) {
    PJ.newItem('task', { type: 'feature' });
    var bds = doc.querySelectorAll('.window-backdrop'), inp = bds.length && bds[bds.length - 1].querySelector('[name="title"]');
    if (inp) inp.value = 'CRA ' + a.id + ': ' + (a.note || a.text);
    pendingReq = a;
  }
  var pendingReq = null;
  PJ.on('created', function (d) {
    if (d.kind !== 'task' || !pendingReq) return;
    var a = pendingReq; pendingReq = null;
    a.created = d.key || 'NA-237';
    if (annexTable) { annexTable.update(a.id); if (annexTable.active() === a.id) reqCtx(a); }
    undoReq = a;
  });
  var undoReq = null;
  PJ.on('created-undo', function (d) {
    if (d.kind !== 'task' || !undoReq) return;
    var a = undoReq; undoReq = null; delete a.created;
    if (annexTable) { annexTable.update(a.id); if (annexTable.active() === a.id) reqCtx(a); }
  });

  // ----- SSDLC -----
  function ssdlcView() {
    var phases = C.ssdlc;
    var stepper = '<ol class="p16-steps">' + phases.map(function (p, i) { var s = PH_ST[p.state]; return '<li class="is-' + s[0] + '"><button type="button" data-p16-phase="' + p.id + '"><span class="p16-step-n">' + (p.state === 'ok' ? icon('check') : i + 1) + '</span><b>' + esc(p.label) + '</b><span>' + esc(p.note || s[1]) + '</span></button></li>'; }).join('') + '</ol>';
    var cards = phases.map(function (p, i) {
      var x = PHASES[p.id], s = PH_ST[p.state];
      return '<article class="p16-phase is-' + s[0] + '" data-phase-card="' + p.id + '"><header><span class="p16-step-n">' + (i + 1) + '</span><b>' + esc(p.label) + '</b>' + PJ.st(s[0], s[1]) + '</header>' +
        '<div class="p16-crit">' + x.crit.map(function (c) { return '<div class="p16-c is-' + c[0] + '">' + icon(c[0] === 'ok' ? 'check-circle' : c[0] === 'warn' ? 'alert' : 'circle-dot') + '<span>' + esc(c[1]) + '</span></div>'; }).join('') + '</div>' +
        '<div class="p16-map"><div><span class="p16-map-l">SSDF 1.1</span>' + x.ssdf.map(function (k) { return '<span class="p16-tag" data-tip="NIST SP 800-218, praktyka ' + k + '">' + k + '</span>'; }).join('') + '</div>' +
        '<div><span class="p16-map-l">SAMM 2</span>' + x.samm.map(function (k) { return '<span class="p16-tag is-samm">' + esc(k) + '</span>'; }).join('') + '</div>' +
        '<div><span class="p16-map-l">IEC 62443-4-1</span>' + x.iec.map(function (k) { return '<span class="p16-tag is-iec" data-tip="' + esc(IEC[k]) + '">' + k + '</span>'; }).join('') + '</div></div></article>';
    }).join('');
    var sammCard = card('Samoocena OWASP SAMM ' + C.samm.year, 'gauge', '<div class="p16-samm-top"><span class="p16-big-v"><span data-bind="cra.samm">' + f.samm + '</span></span><span class="p16-big-l">średnia, cel <b data-bind="cra.sammTarget">' + f.sammTarget + '</b></span></div>' +
      SAMM.map(function (x) { return '<div class="p16-samm-row"><span>' + x[0] + '</span><span class="p16-samm-bar"><i style="--p:' + (x[1] / 3) + '"></i><b style="left:' + (2.2 / 3 * 100) + '%"></b></span><span class="pj-key">' + String(x[1]).replace('.', ',') + '</span></div>'; }).join('') +
      '<div class="p16-note">Skala 0-3 w pięciu funkcjach biznesowych SAMM 2. Kreska: cel 2,2.</div>');
    var slsa = card('Provenance i ramy', 'shield-check', '<dl class="pj-props p16-props"><dt>SLSA Build</dt><dd>' + PJ.st('ok', 'L2 osiągnięty') + '<span class="p16-why">cel organizacji L2; L3 wymaga izolowanych buildów (NA-227)</span></dd><dt>IEC 62443-4-1</dt><dd>8 praktyk: SM, SR, SD, SI, SVV, DM, SUM, SG; SM wspólne dla wszystkich faz</dd><dt>SSDF</dt><dd>wersja 1.1 (SP 800-218); 1.2 jest szkicem</dd></dl>' +
      '<div class="p16-norm-alert is-info">' + icon('info') + '<span><b>Ramy SSDLC nie dają domniemania zgodności z CRA</b><span>Służą jako źródło dowodów do dokumentacji technicznej (Załącznik VII pkt 5).</span></span></div>');
    return '<div class="p16-ssdlc">' + stepper + '<div class="p16-ssdlc-grid"><div class="p16-phases">' + cards + '</div><div class="p16-col">' + sammCard + slsa + '</div></div></div>';
  }
  var IEC = { SM: 'Security management', SR: 'Specification of security requirements', SD: 'Secure by design', SI: 'Secure implementation', SVV: 'Security verification and validation testing', DM: 'Management of security-related issues', SUM: 'Security update management', SG: 'Security guidelines' };

  // ----- Documentation -----
  function docsView() {
    var list = card('Dokumentacja techniczna 2.5 (Załącznik VII)', 'book', '<div class="p16-docs">' + DOCS.map(function (d) {
      var s = DOC_ST[d[3]];
      return '<div class="p16-doc"><span class="p16-doc-n">' + d[0] + '</span><span class="cell-2"><span class="cell-title">' + esc(d[1]) + '</span><span class="cell-sub">' + esc(d[2]) + '</span></span><span class="p16-doc-src">' + esc(d[4]) + '</span>' + PJ.st(s[0], s[1]) +
        '<button class="pj-icon-btn is-sm" type="button" data-menu="p16-doc" data-ref="' + d[0] + '" aria-label="Akcje sekcji ' + d[0] + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
    }).join('') + '</div><div class="p16-note">Sekcje generowane z danych projektu i wersjonowane per wydanie. Gotowe: <b data-bind="cra.docsReady">' + f.docsReady + '</b> z <b data-bind="cra.docs">' + f.docs + '</b>. Projektu z dowodami nie można usunąć przez 10 lat albo okres wsparcia.</div>', ' is-docs');
    var decl = card('Deklaracja zgodności UE', 'file-text', '<dl class="pj-props p16-props"><dt>Stan</dt><dd>' + PJ.st('muted', 'szkic') + '<span class="p16-why">wystawiana po zamknięciu oceny zgodności (moduł A)</span></dd><dt>Treść</dt><dd>Załącznik V: produkt, producent, oświadczenie o wyłącznej odpowiedzialności, zastosowane normy i specyfikacje</dd><dt>Oznakowanie CE</dt><dd>na deklaracji albo na stronie produktu (oprogramowanie)</dd><dt>Wersja skrócona</dt><dd>uproszczona deklaracja (Załącznik VI) z adresem URL pełnej</dd></dl>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p16-act="decl">' + icon('eye') + 'Podgląd szkicu</button></div>');
    var info = card('Informacje dla użytkownika (Załącznik II)', 'info', '<div class="p16-crit">' + ANNEX2.map(function (c) { return '<div class="p16-c is-' + c[0] + '">' + icon(c[0] === 'ok' ? 'check-circle' : c[0] === 'warn' ? 'alert' : 'circle-dot') + '<span>' + esc(c[1]) + '</span></div>'; }).join('') + '</div>');
    return '<div class="p16-grid is-docs"><div class="p16-col is-wide">' + list + '</div><div class="p16-col">' + decl + info + '</div></div>';
  }
  PJ.registerMenu('p16-doc', function (a, n) {
    var d = DOCS.filter(function (x) { return x[0] === n; })[0];
    return [{ header: 'Sekcja ' + n + ': ' + d[1] }, { label: 'Otwórz sekcję', icon: 'eye', run: function () { docCtx(d); } }, { label: 'Wygeneruj ponownie z danych', icon: 'refresh', run: function () { PJ.toast('Sekcja ' + n + ' wygenerowana ponownie z danych wydania 2.5 (wersja 2.5-r4)', { undo: function () {} }); } },
      { label: 'Porównaj z wersją 2.4', icon: 'diff', run: function () { PJ.toast('Porównanie sekcji ' + n + ' z dokumentacją 2.4 otwarte w panelu', { tone: 'info' }); docCtx(d); } }, { label: 'Przypisz', icon: 'user-plus', items: [{ header: 'Odpowiada za sekcję' }].concat(['jm', 'ak', 'kd', 'tl'].map(function (p) { var x = D.person(p); return { label: x.name, end: x.fn, run: function () { PJ.toast('Sekcja ' + n + ': odpowiada ' + x.name, { undo: function () {} }); } }; })) }];
  });
  function docCtx(d) {
    var s = DOC_ST[d[3]];
    PJ.ctx({ type: 'Załącznik VII · sekcja ' + d[0], icon: 'book', title: d[1], sub: PJ.st(s[0], s[1]) + '<span>wydanie 2.5</span>', tabs: [{ id: 'sekcja', label: 'Sekcja', render: function () {
      return '<dl class="pj-props"><dt>Zakres</dt><dd>' + esc(d[2]) + '</dd><dt>Źródła danych</dt><dd>' + esc(d[4]) + '</dd><dt>Wersja</dt><dd>2.5-r3 · wygenerowana 02.12 18:00</dd></dl>' +
        (d[3] !== 'ok' ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Do uzupełnienia</div><div class="pj-box-text">' + esc(d[0] === '3' ? 'Ocena ryzyka musi uzasadnić brak automatycznych aktualizacji i trwałego usuwania danych albo wskazać termin ich wdrożenia.' : d[0] === '6' ? 'Raport z pentestu 2.5 trafi tu po 11.12; runda testów rc.2 jest w toku.' : 'Deklarację wystawia się po zamknięciu oceny zgodności.') + '</div></div>' : '');
    } }] });
  }

  // =============================================================================
  // Render, view switch, events
  // =============================================================================
  var view = 'przeglad';
  var VIEWS = ['przeglad', 'zalacznik', 'ssdlc', 'dokumentacja'];
  function isTf() { return PJ.project().id === 'tentaflow'; }
  function render() {
    var pid = PJ.project().id, tf = pid === 'tentaflow';
    q('view').querySelectorAll('[data-view]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === view); });
    var annex = view === 'zalacznik' && !tf && pid === 'nextapp';
    doc.querySelector('[data-p16="chips"]').hidden = !annex;
    q('searchbox').hidden = !annex;
    q('meta').hidden = annex;
    q('meta').textContent = (tf ? 'TentaFlow · ocena kategorii w toku' : pid === 'nextapp' ? 'Solutio (NextApp) · przegląd ' + F.date(C.reviewed) + ' · wydanie 2.5.0' : '');
    body.classList.toggle('is-table', annex);
    if (pid !== 'nextapp' && !tf) { body.innerHTML = '<div class="pj-empty">' + icon('badge-check') + '<b>Zgodność CRA dotyczy produktów</b><span>' + esc(PJ.project().name) + ' nie jest produktem z elementami cyfrowymi; moduł działa w projektach typu Rozwój produktu.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p16-proj="nextapp">NextApp</button><button class="btn btn-sm" type="button" data-p16-proj="tentaflow">TentaFlow</button></div></div>'; return; }
    if (tf && view !== 'przeglad') { body.innerHTML = '<div class="pj-empty">' + icon('hourglass') + '<b>' + esc({ zalacznik: 'Macierz Załącznika I', ssdlc: 'Fazy SSDLC', dokumentacja: 'Dokumentacja techniczna' }[view]) + ' TentaFlow powstanie po ocenie kategorii</b><span>Najpierw rozstrzygnięcie pytania o hypervisor i kontenery (do 18.12): od kategorii zależy procedura i zakres dokumentacji.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-view-go="przeglad">' + icon('arrow-l') + 'Profil CRA TentaFlow</button></div></div>'; return; }
    if (view === 'przeglad') body.innerHTML = '<div class="p16-scroll">' + (tf ? przegladTentaFlow() : przegladNextApp()) + '</div>';
    else if (view === 'zalacznik') buildAnnex(body);
    else if (view === 'ssdlc') body.innerHTML = '<div class="p16-scroll">' + ssdlcView() + '</div>';
    else body.innerHTML = '<div class="p16-scroll">' + docsView() + '</div>';
    PJ.hydrate(body);
  }
  function setView(v) { view = v; PJ.ui.set('view', v); render(); }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-view], [data-view-go], [data-p16-act], [data-p16-phase], [data-p16-proj]');
    if (!b || !doc.querySelector('.app').contains(b)) return;
    if (b.hasAttribute('data-view')) { setView(b.getAttribute('data-view')); return; }
    if (b.hasAttribute('data-view-go')) { setView(b.getAttribute('data-view-go')); return; }
    if (b.hasAttribute('data-p16-proj')) { PJ.setProject(b.getAttribute('data-p16-proj')); return; }
    if (b.hasAttribute('data-p16-phase')) { var card = body.querySelector('[data-phase-card="' + b.getAttribute('data-p16-phase') + '"]'); if (card) { card.scrollIntoView({ block: 'nearest', behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' }); body.querySelectorAll('.p16-phase.is-hl').forEach(function (n) { n.classList.remove('is-hl'); }); card.classList.add('is-hl'); } return; }
    var act = b.getAttribute('data-p16-act'), ref = b.getAttribute('data-ref');
    if (act === 'procs') procsCtx();
    else if (act === 'opinion') {
      // the button turns into a status so the request is visible on the card, not only in a toast
      var was = b.innerHTML;
      b.innerHTML = icon('check') + 'Opinia zamówiona ' + D.NOW.slice(8, 10) + '.' + D.NOW.slice(5, 7); b.setAttribute('aria-disabled', 'true'); b.removeAttribute('data-p16-act');
      PJ.toast('Prośba o opinię prawną wysłana; termin decyzji 18.12', { undo: function () { b.innerHTML = was; b.removeAttribute('aria-disabled'); b.setAttribute('data-p16-act', 'opinion'); } });
    }
    else if (act === 'task') createTask(annexRows.filter(function (x) { return x.id === ref; })[0]);
    else if (act === 'decl') PJ.window({ title: 'Deklaracja zgodności UE · szkic', icon: 'file-text', size: 'lg', body: '<div class="p16-decl"><h3>Deklaracja zgodności UE</h3><p><b>1.</b> Produkt: Solutio (NextApp), wersja 2.5.0.</p><p><b>2.</b> Producent: Solutio sp. z o.o.</p><p><b>3.</b> Niniejszą deklarację zgodności wydaje się na wyłączną odpowiedzialność producenta.</p><p><b>4.</b> Przedmiot deklaracji jest zgodny z rozporządzeniem (UE) 2024/2847.</p><p><b>5.</b> Zastosowane specyfikacje: brak norm zharmonizowanych; opis rozwiązań w dokumentacji technicznej, sekcja 5.</p><p><b>6.</b> Procedura oceny zgodności: moduł A (kontrola wewnętrzna), bez jednostki notyfikowanej.</p><p class="pj-muted">Szkic: data i podpis po zamknięciu oceny zgodności.</p></div>' });
  });
  function procsCtx() {
    PJ.ctx({ type: 'CRA · Załącznik VIII', icon: 'book', title: 'Procedury oceny zgodności', tabs: [{ id: 'procedury', label: 'Procedury', render: function () {
      var rows = [['Moduł A', 'wewnętrzna kontrola', 'sam producent, bez jednostki notyfikowanej', 'produkt domyślny; klasa I przy pełnym zastosowaniu norm zharmonizowanych, wspólnych specyfikacji albo certyfikacji co najmniej „substantial”'],
        ['Moduł B+C', 'badanie typu UE i zgodność z typem', 'jednostka notyfikowana bada typ i wydaje certyfikat; producent pilnuje zgodności każdej wersji z typem', 'klasa I bez norm, klasa II'],
        ['Moduł H', 'pełne zapewnienie jakości', 'jednostka notyfikowana zatwierdza i nadzoruje system jakości (projektowanie, wytwarzanie, obsługa podatności)', 'klasa I bez norm, klasa II (zamiast B+C)'],
        ['Certyfikat UE', 'europejski schemat certyfikacji', 'jednostka certyfikująca', 'produkty krytyczne, jeśli Komisja przyjmie akt delegowany (inaczej jak klasa II); klasa I zamiast norm']];
      return rows.map(function (r) { return '<div class="p16-procrow"><b>' + r[0] + '</b><span class="pj-muted">' + r[1] + '</span><span>' + esc(r[2]) + '</span><span class="p16-procwhen">' + icon('arrow-r', 'icon-sm') + esc(r[3]) + '</span></div>'; }).join('') +
        '<div class="p16-note">Wszystkie procedury wymagają oceny ryzyka, dokumentacji technicznej, deklaracji zgodności UE i oznakowania CE.</div>';
    } }] });
  }
  PJ.registerMenu('p16-export', function () {
    var tf = isTf(), items = [{ header: tf ? 'TentaFlow' : 'Solutio (NextApp) · 2.5.0' }];
    if (view === 'przeglad') items.push({ label: 'Profil CRA (PDF)', icon: 'file-pdf', run: function () { PJ.toast('Pobieranie: profil CRA ' + (tf ? 'TentaFlow' : 'NextApp') + ' (PDF)'); } }, tf ? { label: 'Ocena kategorii z pytaniami (PDF)', icon: 'file-pdf', run: function () { PJ.toast('Pobieranie: ocena kategorii TentaFlow (PDF)'); } } : { label: 'Pakiet dla organu nadzoru (ZIP)', icon: 'archive', run: function () { PJ.toast('Pakiet dla organu nadzoru: dokumentacja techniczna, SBOM, VEX, raporty testów (ZIP)'); } });
    else if (view === 'zalacznik') items.push({ label: 'Macierz Załącznika I (XLSX)', icon: 'file-xls', run: function () { PJ.toast('Pobieranie: macierz Załącznika I 2.5.0 (XLSX)'); } }, { label: 'Macierz z dowodami (PDF)', icon: 'file-pdf', run: function () { PJ.toast('Pobieranie: macierz Załącznika I z dowodami (PDF)'); } });
    else if (view === 'ssdlc') items.push({ label: 'Mapa SSDLC na SSDF, SAMM, IEC (XLSX)', icon: 'file-xls', run: function () { PJ.toast('Pobieranie: mapa SSDLC 2.5.0 (XLSX)'); } }, { label: 'Samoocena SAMM (YAML, SAMM Toolbox)', icon: 'file-code', run: function () { PJ.toast('Pobieranie: samoocena SAMM 2026 (YAML)'); } });
    else items.push({ label: 'Dokumentacja techniczna 2.5 (PDF)', icon: 'file-pdf', run: function () { PJ.toast('Pobieranie: dokumentacja techniczna 2.5, 6 z 9 sekcji gotowych (PDF)'); } }, { label: 'Deklaracja zgodności UE', icon: 'file-text', disabled: 'Deklarację wystawia się po zamknięciu oceny zgodności' });
    return items.concat([{ sep: true }, { note: 'Dowody i dokumentacja: co najmniej 10 lat albo okres wsparcia (polityka organizacji).' }]);
  });
  PJ.on('project', function () { PJ.ctx(null); render(); });

  // =============================================================================
  // Scenes
  // =============================================================================
  // the module of TentaFlow (panel ?projekt=tentaflow) is the TentaFlow profile, never the NextApp one under its header
  if (sc.scene === 'tentaflow' || (!sc.param('scene') && PJ.project().id === 'tentaflow')) { view = 'przeglad'; if (PJ.project().id !== 'tentaflow') PJ.setProject('tentaflow'); else render(); }
  else {
    view = VIEWS.indexOf(sc.scene) >= 0 ? sc.scene : 'przeglad';
    if (PJ.project().id === 'tentaflow') PJ.setProject('nextapp'); else render();
    if (sc.scene === 'zalacznik' && PJ.bp() === 'wide') reqCtx(annexRows.filter(function (a) { return a.id === 'I(2)(d)'; })[0]);
  }
})();
