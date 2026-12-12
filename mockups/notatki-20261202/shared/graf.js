// ===== File: graf.js - WebGL2 graph engine for the Notatki mockups: instanced rendering, worker layout, search, filters =====
(function () {
  'use strict';

  var KINDS = ['note', 'person', 'org', 'topic', 'project', 'tag'];
  var EDGE_KINDS = ['wiki-link', 'mention', 'relation', 'similarity', 'project-link', 'bridge'];
  var K_NOTE = 0, K_PERSON = 1, K_ORG = 2, K_TOPIC = 3, K_PROJECT = 4, K_TAG = 5;
  var E_WIKI = 0, E_MENTION = 1, E_RELATION = 2, E_SIMILARITY = 3, E_PROJECT = 4, E_BRIDGE = 5;

  // Per-node data lives in textures of this fixed width so a shader turns an index into a texel with two bit ops.
  var TEX_W = 1024;
  var CACHE_PREFIX = 'nt-graf:v1:';
  var NO_OWNER = 255;
  var DAY_ZERO = Date.UTC(2024, 11, 2);
  var DAY_SPAN = 730;

  // ---------------------------------------------------------------------------------------------
  // Small helpers
  // ---------------------------------------------------------------------------------------------

  function clamp(v, lo, hi) { return v < lo ? lo : (v > hi ? hi : v); }

  function mulberry32(seed) {
    var a = seed >>> 0;
    return function () {
      a = (a + 0x6D2B79F5) | 0;
      var t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  var FOLD_RE = /[ąćęłńóśźż]/g;
  var FOLD_MAP = { 'ą': 'a', 'ć': 'c', 'ę': 'e', 'ł': 'l', 'ń': 'n', 'ó': 'o', 'ś': 's', 'ź': 'z', 'ż': 'z' };
  function foldChar(ch) { return FOLD_MAP[ch]; }

  // Folds case and Polish diacritics one character to one character, so match positions found in the
  // folded string are valid in the original label.
  function fold(text) { return text.toLowerCase().replace(FOLD_RE, foldChar); }

  function capitalize(s) { return s.charAt(0).toUpperCase() + s.slice(1); }

  function pad2(v) { return v < 10 ? '0' + v : '' + v; }

  function dayToDate(day) { return new Date(DAY_ZERO + day * 86400000); }

  function dayIso(day) {
    var d = dayToDate(day);
    return d.getUTCFullYear() + '-' + pad2(d.getUTCMonth() + 1) + '-' + pad2(d.getUTCDate());
  }

  function dayShort(day) {
    var d = dayToDate(day);
    return pad2(d.getUTCDate()) + '.' + pad2(d.getUTCMonth() + 1);
  }

  function parseColor(text, fallback) {
    var s = (text || '').trim();
    var m;
    if (s.charAt(0) === '#') {
      if (s.length === 4) {
        return [parseInt(s.charAt(1) + s.charAt(1), 16) / 255, parseInt(s.charAt(2) + s.charAt(2), 16) / 255,
          parseInt(s.charAt(3) + s.charAt(3), 16) / 255];
      }
      if (s.length >= 7) {
        return [parseInt(s.slice(1, 3), 16) / 255, parseInt(s.slice(3, 5), 16) / 255, parseInt(s.slice(5, 7), 16) / 255];
      }
    }
    m = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/.exec(s);
    if (m) return [parseFloat(m[1]) / 255, parseFloat(m[2]) / 255, parseFloat(m[3]) / 255];
    return fallback ? parseColor(fallback, null) : [1, 1, 1];
  }

  function cssColor(rgb, alpha) {
    return 'rgba(' + Math.round(rgb[0] * 255) + ',' + Math.round(rgb[1] * 255) + ',' + Math.round(rgb[2] * 255) + ',' + alpha + ')';
  }

  // ---------------------------------------------------------------------------------------------
  // Synthetic data: word lists
  // ---------------------------------------------------------------------------------------------

  var SPEC_PEOPLE = ['Anna Kowalska', 'Piotr Jarocki', 'Marta Zielińska', 'Tomasz Wrona', 'Karolina Wójcik'];
  var SPEC_TEAMS = ['Zespół Platformy AI', 'Zarząd', 'Dział Sprzedaży'];
  var SPEC_FOLDERS = ['Praca / Spotkania', 'Praca / Architektura', 'Praca / Przetargi', 'Dziennik', 'Pomysły', 'Osobiste'];
  // Ids the same people and folders carry in shared/data.js, in the order of the two lists above.
  var SPEC_PEOPLE_IDS = ['ak', 'pj', 'mz', 'tw', 'kw'];
  var SPEC_FOLDER_IDS = ['praca/spotkania', 'praca/architektura', 'praca/przetargi', 'dziennik', 'pomysly', 'osobiste'];
  var SPEC_PROJECT_IDS = ['prj-12', 'prj-7', 'prj-15'];
  var SPEC_PROJECTS = [
    { name: 'Platforma AI - przetarg', code: 'PRJ-12' },
    { name: 'Wdrożenie Euvic', code: 'PRJ-7' },
    { name: 'TentaGraf', code: 'PRJ-15' }
  ];
  var TAGS = ['#spotkanie', '#decyzja', '#rag', '#tentagraf', '#vllm', '#przetarg', '#pomysł', '#do-zrobienia',
    '#architektura', '#klient', '#ryzyko', '#demo', '#oferta', '#retro', '#badania', '#bezpieczeństwo',
    '#wdrożenie', '#koszty', '#harmonogram', '#pytanie', '#notatka-głosowa', '#onboarding', '#umowa', '#testy',
    '#wydajność', '#uprawnienia', '#import', '#szkic', '#pilne', '#przegląd', '#cytat', '#lektura'];
  var FIRST_M = ['Piotr', 'Tomasz', 'Marek', 'Paweł', 'Krzysztof', 'Michał', 'Jakub', 'Adam', 'Łukasz', 'Grzegorz',
    'Rafał', 'Marcin', 'Bartosz', 'Kamil', 'Wojciech', 'Dariusz', 'Szymon', 'Mateusz', 'Robert', 'Andrzej'];
  var FIRST_F = ['Anna', 'Marta', 'Karolina', 'Agnieszka', 'Katarzyna', 'Magdalena', 'Joanna', 'Ewa', 'Monika',
    'Aleksandra', 'Natalia', 'Zofia', 'Dorota', 'Justyna', 'Paulina', 'Beata', 'Iwona', 'Weronika', 'Sylwia', 'Izabela'];
  // Adjectival surnames are stored in the masculine form; the feminine one swaps the final "i" for "a".
  var SURNAMES_ADJ = ['Kowalski', 'Jarocki', 'Zieliński', 'Wiśniewski', 'Kamiński', 'Lewandowski', 'Szymański',
    'Dąbrowski', 'Kozłowski', 'Jankowski', 'Wojciechowski', 'Kwiatkowski', 'Piotrowski', 'Grabowski', 'Pawłowski',
    'Michalski', 'Zawadzki', 'Sikorski', 'Jabłoński', 'Rutkowski', 'Ostrowski', 'Malinowski', 'Górski', 'Sadowski',
    'Borkowski', 'Czarnecki', 'Kubacki', 'Lipiński', 'Wysocki', 'Majewski'];
  var SURNAMES_NOUN = ['Nowak', 'Wrona', 'Wójcik', 'Mazur', 'Krawczyk', 'Kaczmarek', 'Stępień', 'Wróbel', 'Dudek',
    'Pawlak', 'Walczak', 'Baran', 'Szewczyk', 'Sikora', 'Kubiak', 'Bąk', 'Wilk', 'Lis', 'Kołodziej', 'Gajda'];
  var ORG_PREFIX = ['Nord', 'Info', 'Data', 'Tele', 'Net', 'Soft', 'Inter', 'Euro', 'Pol', 'Bit', 'Vero', 'Alfa',
    'Omni', 'Geo', 'Medi', 'Logi', 'Fin', 'Eko', 'Cyber', 'Aero', 'Hydro', 'Agro', 'Opti', 'Prime'];
  var ORG_SUFFIX = ['tech', 'via', 'pol', 'max', 'sys', 'com', 'lab', 'nova', 'link', 'base', 'core', 'plan', 'bud',
    'trans', 'med', 'bank', 'park', 'team', 'pro', 'mix'];
  var ORG_FORM = ['', ' Sp. z o.o.', ' S.A.', ' Polska', ' Group'];
  var TOPICS_BASE = ['RAG', 'vLLM', 'graf wiedzy', 'wyszukiwanie hybrydowe', 'transkrypcja lokalna', 'diaryzacja',
    'embeddingi', 'reranker', 'baza wektorowa', 'klaster Spark', 'kwantyzacja', 'okno kontekstu',
    'strumieniowanie odpowiedzi', 'uprawnienia', 'RODO', 'retencja danych', 'audyt AI', 'SLA', 'OPZ', 'przetarg',
    'wycena', 'harmonogram', 'rejestr ryzyk', 'sieć mesh', 'synchronizacja', 'addony', 'SDK UI', 'edytor',
    'dyktowanie', 'wiki-linki', 'indeksowanie', 'kopie zapasowe', 'monitoring', 'koszty GPU', 'onboarding',
    'szkolenia', 'demo dla klienta', 'pilotaż', 'migracja danych', 'tryb offline'];
  var TOPIC_HEAD = ['architektura', 'wdrożenie', 'monitoring', 'migracja', 'audyt', 'wycena', 'harmonogram',
    'bezpieczeństwo', 'wydajność', 'koszt', 'testy', 'dokumentacja', 'integracja', 'konfiguracja', 'skalowanie',
    'optymalizacja', 'licencjonowanie', 'utrzymanie', 'strojenie', 'ocena jakości', 'plan rozwoju', 'przegląd',
    'ryzyka', 'odbiór', 'wymagania', 'budżet', 'zakres', 'projekt techniczny', 'analiza', 'porównanie',
    'wersjonowanie', 'automatyzacja', 'rozliczenie', 'stabilność', 'dostępność', 'obciążenie'];
  // Genitive forms, so "head + object" reads as correct Polish without a declension engine.
  var TOPIC_OBJ = ['klastra GPU', 'bazy wektorowej', 'modelu językowego', 'potoku RAG', 'grafu wiedzy',
    'transkrypcji', 'indeksu pełnotekstowego', 'bramy API', 'serwera wnioskowania', 'magazynu dokumentów',
    'edytora notatek', 'systemu uprawnień', 'synchronizacji', 'kopii zapasowych', 'postępowania przetargowego',
    'umowy SLA', 'środowiska testowego', 'sieci mesh', 'addonów', 'agentów', 'embeddingów', 'rerankera',
    'sejfu haseł', 'panelu administratora', 'czatu projektowego', 'wyszukiwarki', 'importu z Obsidiana',
    'aplikacji mobilnej', 'kontenerów usług', 'kolejki zadań', 'dziennika audytu', 'polityki retencji',
    'rejestru zgód', 'modułu rozliczeń', 'łącznika Teams', 'skrzynki pocztowej', 'kalendarza spotkań',
    'rozpoznawania mowy', 'syntezy mowy', 'analizy obrazu', 'kamer', 'przepływów', 'harmonogramu zadań',
    'katalogu modeli', 'węzłów brzegowych', 'pamięci podręcznej', 'limitów tokenów', 'raportów zużycia'];
  var FOLDERS_EXTRA = ['Praca / Klienci', 'Praca / Wdrożenia', 'Praca / Badania', 'Praca / Zespół',
    'Praca / Infrastruktura', 'Praca / Bezpieczeństwo', 'Praca / Sprzedaż', 'Praca / Szkolenia',
    'Praca / Rekrutacja', 'Praca / Finanse', 'Praca / Prawne', 'Praca / Produkt', 'Praca / Wsparcie', 'Archiwum',
    'Czytelnia', 'Kursy', 'Konferencje', 'Podróże', 'Dom', 'Zdrowie'];
  var PROJECT_HEAD = ['Wdrożenie', 'Pilotaż', 'Migracja', 'Audyt', 'Integracja'];
  // Every template carries a date or a small number, so a hub entity does not produce rows of identical titles.
  var NOTE_ORG = ['{e} - spotkanie {d}', '{e}: ustalenia po demo {d}', '{e} - pytania do oferty {d}',
    '{e}: zakres wdrożenia, etap {s}', '{e} - oferta, wersja {s}', '{e}: notatka z rozmowy {d}',
    '{e} - warunki umowy, szkic {s}', '{e}: plan pilotażu, tydzień {s}'];
  var NOTE_TOPIC = ['{E} - notatki z {d}', '{E}: decyzje z {d}', '{E} - wnioski z testów {d}', 'Do ustalenia: {e} ({d})',
    '{E} - otwarte pytania, runda {s}', 'Przegląd {d}: {e}', '{E} - plan, wersja {s}', '{E}: co poszło nie tak {d}',
    'Szkic {s}: {e}', '{E} - pomiary z {d}'];
  var NOTE_PERSON = ['Rozmowa: {e}, {d}', '{e} - uwagi do planu z {d}', '{e}: pytania po spotkaniu {d}', '{e} - ustalenia z {d}'];
  var NOTE_PLAIN = ['Dziennik {iso}', 'Retro sprintu {n}', 'Plan tygodnia {n}', 'Lista zadań na {d}',
    'Notatka robocza {n}', 'Pomysły z {d}', 'Podsumowanie miesiąca - {iso}', 'Do przeczytania - {d}'];

  function personName(index) {
    var firsts = FIRST_M.length + FIRST_F.length;
    var surnames = SURNAMES_ADJ.length + SURNAMES_NOUN.length;
    // The stride shares no factor with the number of combinations, so the walk visits each name once per
    // round while neighbours in the sequence differ in both first name and surname.
    var slot = (index * 487 + 3) % (firsts * surnames);
    var f = slot % firsts;
    var s = Math.floor(slot / firsts);
    var female = f >= FIRST_M.length;
    var first = female ? FIRST_F[f - FIRST_M.length] : FIRST_M[f];
    var last;
    if (s < SURNAMES_ADJ.length) {
      last = SURNAMES_ADJ[s];
      if (female) last = last.slice(0, -1) + 'a';
    } else {
      last = SURNAMES_NOUN[s - SURNAMES_ADJ.length];
    }
    var round = Math.floor(index / (firsts * surnames));
    return first + ' ' + last + (round > 0 ? ' (' + (round + 1) + ')' : '');
  }

  function orgName(index) {
    if (index === 0) return 'Euvic';
    var k = index - 1;
    var base = ORG_PREFIX.length * ORG_SUFFIX.length;
    var p = k % ORG_PREFIX.length;
    // The offset keeps consecutive names from sharing a suffix.
    var s = (Math.floor(k / ORG_PREFIX.length) + p * 7) % ORG_SUFFIX.length;
    var form = Math.floor(k / base) % ORG_FORM.length;
    return ORG_PREFIX[p] + ORG_SUFFIX[s] + ORG_FORM[form];
  }

  function topicName(index) {
    if (index < TOPICS_BASE.length) return TOPICS_BASE[index];
    var k = index - TOPICS_BASE.length;
    var combos = TOPIC_HEAD.length * TOPIC_OBJ.length;
    var h = k % TOPIC_HEAD.length;
    var o = (Math.floor(k / TOPIC_HEAD.length) + h * 5) % TOPIC_OBJ.length;
    var round = Math.floor(k / combos);
    return TOPIC_HEAD[h] + ' ' + TOPIC_OBJ[o] + (round > 0 ? ' (' + (round + 1) + ')' : '');
  }

  // Titles written by hand in data.js, if that file is loaded on the page.
  function handwrittenNotes() {
    var data = window.NT_DATA;
    var out = [];
    if (!data) return out;
    var src = data.notes || [];
    // data.js keeps the hand-written entries first and says how many there are.
    var count = Math.min(src.length, typeof data.handCount === 'number' ? data.handCount : 64);
    for (var i = 0; i < count; i++) {
      var it = src[i];
      if (!it || typeof it.title !== 'string' || !it.title || it.trashed) continue;
      var created = typeof it.created === 'string' ? Date.parse(it.created.slice(0, 10) + 'T00:00:00Z') : NaN;
      out.push({
        id: it.id !== undefined ? it.id : i, title: it.title,
        group: SPEC_FOLDER_IDS.indexOf(it.folder), owner: SPEC_PEOPLE_IDS.indexOf(it.author || data.me),
        project: SPEC_PROJECT_IDS.indexOf(it.project),
        day: isNaN(created) ? -1 : clamp(Math.round((created - DAY_ZERO) / 86400000), 0, DAY_SPAN)
      });
    }
    return out;
  }

  // ---------------------------------------------------------------------------------------------
  // Synthetic data: generator
  // ---------------------------------------------------------------------------------------------

  function generate(options) {
    var opts = options || {};
    var n = Math.max(60, Math.floor(opts.nodes || 3000));
    var seed = (opts.seed === undefined ? 20261202 : opts.seed) >>> 0;
    var rng = mulberry32(seed);
    var i, k, g, p, a, b;

    var nTags = clamp(Math.round(n / 150), 8, TAGS.length);
    var nProjects = clamp(Math.round(n / 400), 3, 40);
    var nPeople = Math.max(SPEC_PEOPLE.length, Math.round(n * 0.05));
    var nOrgs = Math.max(4, Math.round(n * 0.04));
    var nTopics = Math.max(12, Math.round(n * 0.08));
    var nNotes = n - nTags - nProjects - nPeople - nOrgs - nTopics;
    var oPeople = nNotes, oOrgs = oPeople + nPeople, oTopics = oOrgs + nOrgs, oProjects = oTopics + nTopics, oTags = oProjects + nProjects;
    var nFolders = clamp(Math.round(n / 110), SPEC_FOLDERS.length, 150);
    var nGroups = nFolders + nProjects;
    var nEntities = nPeople + nOrgs + nTopics;

    var kind = new Uint8Array(n);
    var group = new Uint16Array(n);
    var owner = new Uint8Array(n).fill(NO_OWNER);
    var project = new Int16Array(n).fill(-1);
    var time = new Uint16Array(n);
    var tagMask = new Uint32Array(n);
    var degree = new Uint32Array(n);
    var weight = new Float32Array(n);
    var labels = new Array(n);

    for (i = 0; i < n; i++) {
      kind[i] = i < oPeople ? K_NOTE : i < oOrgs ? K_PERSON : i < oTopics ? K_ORG : i < oProjects ? K_TOPIC : i < oTags ? K_PROJECT : K_TAG;
    }

    // Folder sizes follow a flattened Zipf curve: a few big folders, a long tail of small ones.
    var folderCum = new Float64Array(nFolders);
    var acc = 0;
    for (g = 0; g < nFolders; g++) {
      acc += (0.6 + rng() * 0.8) / Math.pow(g + 1, 0.72);
      folderCum[g] = acc;
    }
    function pickFolder() {
      var r = rng() * acc, lo = 0, hi = nFolders - 1;
      while (lo < hi) {
        var mid = (lo + hi) >> 1;
        if (folderCum[mid] < r) lo = mid + 1; else hi = mid;
      }
      return lo;
    }

    var owners = [];
    for (i = 0; i < SPEC_PEOPLE.length; i++) owners.push({ id: i, name: SPEC_PEOPLE[i], kind: 'user' });
    for (i = 0; i < SPEC_TEAMS.length; i++) owners.push({ id: owners.length, name: SPEC_TEAMS[i], kind: 'group' });
    var folderOwner = new Uint8Array(nFolders);
    for (g = 0; g < nFolders; g++) folderOwner[g] = rng() < 0.55 ? 0 : Math.floor(rng() * owners.length);

    var groupNotes = new Array(nGroups);
    var groupEnts = new Array(nGroups);
    for (g = 0; g < nGroups; g++) { groupNotes[g] = []; groupEnts[g] = []; }

    for (i = 0; i < nNotes; i++) {
      g = pickFolder();
      group[i] = g;
      groupNotes[g].push(i);
      owner[i] = rng() < 0.8 ? folderOwner[g] : Math.floor(rng() * owners.length);
      // Squaring skews dates towards today: a vault grows faster the longer it is used.
      var u = rng();
      time[i] = Math.round(DAY_SPAN * (1 - u * u));
    }

    // Hand-written notes of data.js take the first note nodes of their own folder. Link targets are drawn
    // with a bias towards the start of a folder, so these become its best connected notes, and what the
    // screen shows for them (folder, author, date, project) agrees with the note itself.
    var refs = {}, writtenTitle = {}, writtenProject = {};
    var written = handwrittenNotes(), nextInFolder = {};
    for (k = 0; k < written.length; k++) {
      var w = written[k];
      var home = w.group >= 0 && w.group < nFolders ? w.group : 0;
      var slot = nextInFolder[home] || 0;
      if (slot >= groupNotes[home].length) continue;
      nextInFolder[home] = slot + 1;
      var reserved = groupNotes[home][slot];
      refs[reserved] = w.id;
      writtenTitle[reserved] = w.title;
      writtenProject[reserved] = w.project;
      if (w.day >= 0) time[reserved] = w.day;
      if (w.owner >= 0) owner[reserved] = w.owner;
    }

    // Each project owns a small set of entities of its own (the project's knowledge base).
    var projectEnts = new Array(nProjects);
    var entityFree = new Uint8Array(n);
    for (p = 0; p < nProjects; p++) {
      projectEnts[p] = [];
      var want = 6 + Math.floor(rng() * 14);
      for (k = 0; k < want; k++) {
        // Skip the first entities of every kind: those are the hubs shared by the whole vault.
        var e = oPeople + 8 + Math.floor(rng() * (nEntities - 8));
        if (entityFree[e] || (e >= oOrgs && e < oOrgs + 2) || (e >= oTopics && e < oTopics + 12)) continue;
        entityFree[e] = 1;
        group[e] = nFolders + p;
        project[e] = p;
        projectEnts[p].push(e);
      }
    }
    var globalEnts = [];
    for (i = oPeople; i < oProjects; i++) {
      if (entityFree[i]) continue;
      g = pickFolder();
      group[i] = g;
      groupEnts[g].push(i);
      globalEnts.push(i);
    }
    // Pools are sampled with a bias towards their start. Ordering them by relative position within the
    // kind puts the first people, companies and topics side by side, so hubs come in every kind.
    function poolRank(id) {
      return id < oOrgs ? (id - oPeople) / nPeople : id < oTopics ? (id - oOrgs) / nOrgs : (id - oTopics) / nTopics;
    }
    function byPoolRank(x, y) { return poolRank(x) - poolRank(y) || x - y; }
    globalEnts.sort(byPoolRank);
    for (g = 0; g < nFolders; g++) groupEnts[g].sort(byPoolRank);
    for (p = 0; p < nProjects; p++) {
      i = oProjects + p;
      group[i] = nFolders + p;
      project[i] = p;
      owner[i] = Math.floor(rng() * SPEC_PEOPLE.length);
    }
    for (i = oTags; i < n; i++) {
      group[i] = pickFolder();
      tagMask[i] = (1 << (i - oTags)) >>> 0;
    }

    // Edges: collected in growable typed arrays, deduplicated by an undirected pair key.
    var cap = Math.ceil(n * 3.6) + 64;
    var edges = new Uint32Array(cap * 2);
    var edgeKind = new Uint8Array(cap);
    var edgeWeight = new Uint8Array(cap);
    var m = 0;
    var seen = new Set();
    function addEdge(s, t, ek, w) {
      if (s === t || m >= cap) return false;
      var key = s < t ? s * n + t : t * n + s;
      if (seen.has(key)) return false;
      seen.add(key);
      edges[m * 2] = s;
      edges[m * 2 + 1] = t;
      edgeKind[m] = ek;
      edgeWeight[m] = clamp(Math.round(w), 1, 255);
      degree[s]++;
      degree[t]++;
      m++;
      return true;
    }
    // Low indices are picked far more often, which is what turns the first items of a list into hubs.
    function skewed(list, power) { return list[Math.floor(list.length * Math.pow(rng(), power))]; }

    var firstEnt = new Int32Array(nNotes).fill(-1);
    for (i = 0; i < nNotes; i++) {
      g = group[i];
      var mentions = 1 + (rng() < 0.45 ? 1 : 0) + (rng() < 0.15 ? 1 : 0);
      for (k = 0; k < mentions; k++) {
        var local = groupEnts[g];
        var ent = (local.length > 0 && rng() < 0.72) ? skewed(local, 2.2) : skewed(globalEnts, 3);
        if (addEdge(i, ent, E_MENTION, 90 + rng() * 80) && firstEnt[i] < 0) firstEnt[i] = ent;
      }
      var r = rng();
      var tagCount = r < 0.08 ? 2 : (r < 0.43 ? 1 : 0);
      for (k = 0; k < tagCount; k++) {
        var tg = Math.floor(nTags * Math.pow(rng(), 1.7));
        if (addEdge(i, oTags + tg, E_MENTION, 110)) tagMask[i] = (tagMask[i] | (1 << tg)) >>> 0;
      }
      var links = (rng() < 0.55 ? 1 : 0) + (rng() < 0.25 ? 1 : 0) + (rng() < 0.1 ? 1 : 0);
      for (k = 0; k < links; k++) {
        var target = rng() < 0.85 ? skewed(groupNotes[g], 2) : Math.floor(nNotes * rng() * rng());
        addEdge(i, target, E_WIKI, 170 + rng() * 80);
      }
    }

    var relations = Math.round(n * 0.22);
    for (k = 0; k < relations; k++) {
      g = pickFolder();
      var pool = groupEnts[g];
      if (pool.length < 2) continue;
      a = skewed(pool, 1.6);
      b = rng() < 0.8 ? skewed(pool, 1.6) : skewed(globalEnts, 2.5);
      addEdge(a, b, E_RELATION, 130 + rng() * 70);
    }

    var similar = Math.round(n * 0.25);
    for (k = 0; k < similar; k++) {
      g = pickFolder();
      var notesOf = groupNotes[g];
      if (notesOf.length < 2) continue;
      a = notesOf[Math.floor(rng() * notesOf.length)];
      b = rng() < 0.9 ? notesOf[Math.floor(rng() * notesOf.length)] : Math.floor(rng() * nNotes);
      addEdge(a, b, E_SIMILARITY, 30 + rng() * 80);
    }

    var projects = [];
    for (p = 0; p < nProjects; p++) {
      var pNode = oProjects + p;
      var own = projectEnts[p];
      for (k = 0; k < own.length; k++) {
        addEdge(pNode, own[k], E_RELATION, 180);
        if (k > 0 && rng() < 0.7) addEdge(own[k], own[Math.floor(rng() * k)], E_RELATION, 150);
      }
      // Notes attached to the project come from one to three folders, so the cluster docks next to them.
      var folderCount = 1 + Math.floor(rng() * 3);
      for (var fc = 0; fc < folderCount; fc++) {
        g = pickFolder();
        var src = groupNotes[g];
        if (src.length === 0) continue;
        var attach = 4 + Math.floor(rng() * 12);
        for (k = 0; k < attach; k++) {
          var note = skewed(src, 1.8);
          // a hand-written note is attached to its own project only (below), or to none
          if (writtenProject[note] !== undefined) continue;
          if (addEdge(note, pNode, E_PROJECT, 220)) project[note] = p;
        }
        // Bridges: entities the folder's notes talk about that also occur in the project's own files.
        var shared = groupEnts[g];
        if (shared.length === 0 || own.length === 0) continue;
        var bridges = 2 + Math.floor(rng() * 4);
        for (k = 0; k < bridges; k++) {
          var sharedEnt = skewed(shared, 2);
          addEdge(sharedEnt, own[Math.floor(rng() * own.length)], E_BRIDGE, 170);
          if (rng() < 0.4) addEdge(sharedEnt, pNode, E_BRIDGE, 150);
        }
      }
      projects.push({ id: p, node: pNode, group: nFolders + p, name: '', code: '' });
    }
    for (i = 0; i < nNotes; i++) {
      p = writtenProject[i];
      if (p === undefined || p < 0 || p >= nProjects) continue;
      if (addEdge(i, oProjects + p, E_PROJECT, 220)) project[i] = p;
    }

    // No node may float alone: an orphan says nothing in a connection graph.
    for (i = 0; i < n; i++) {
      if (degree[i] > 0) continue;
      g = group[i] < nFolders ? group[i] : pickFolder();
      var anchor = groupNotes[g].length > 0 ? groupNotes[g][0] : Math.floor(rng() * nNotes);
      addEdge(i === anchor ? (anchor + 1) % nNotes : anchor, i, kind[i] === K_NOTE ? E_WIKI : E_MENTION, 120);
    }

    var targetEdges = Math.min(cap, n * 3);
    var guard = n * 12;
    while (m < targetEdges && guard-- > 0) {
      g = pickFolder();
      var bucket = groupNotes[g];
      if (bucket.length < 3) continue;
      a = bucket[Math.floor(rng() * bucket.length)];
      if (rng() < 0.5) addEdge(a, bucket[Math.floor(rng() * bucket.length)], E_SIMILARITY, 30 + rng() * 80);
      else addEdge(a, skewed(bucket, 2), E_WIKI, 170 + rng() * 80);
    }

    // An entity appears in the timeline with the first note that mentions it.
    for (i = nNotes; i < n; i++) time[i] = 65535;
    for (var pass = 0; pass < 2; pass++) {
      for (k = 0; k < m; k++) {
        a = edges[k * 2];
        b = edges[k * 2 + 1];
        if (a >= nNotes && time[b] < time[a]) time[a] = time[b];
        if (b >= nNotes && time[a] < time[b]) time[b] = time[a];
      }
    }
    var maxDegree = 1;
    for (i = 0; i < n; i++) {
      if (time[i] === 65535) time[i] = 0;
      if (degree[i] > maxDegree) maxDegree = degree[i];
    }
    for (i = 0; i < n; i++) {
      weight[i] = Math.sqrt(degree[i] / maxDegree);
      if (kind[i] === K_PROJECT) weight[i] = Math.max(weight[i], 0.7);
    }

    // Labels.
    var nameSlot = 0;
    for (i = 0; i < nPeople; i++) {
      var person = i < SPEC_PEOPLE.length ? SPEC_PEOPLE[i] : '';
      // A generated name must not repeat one of the five people of the sample organisation.
      while (!person || (i >= SPEC_PEOPLE.length && SPEC_PEOPLE.indexOf(person) >= 0)) person = personName(nameSlot++);
      labels[oPeople + i] = person;
    }
    for (i = 0; i < nOrgs; i++) labels[oOrgs + i] = orgName(i);
    for (i = 0; i < nTopics; i++) labels[oTopics + i] = topicName(i);
    for (i = 0; i < nTags; i++) labels[oTags + i] = TAGS[i];
    for (p = 0; p < nProjects; p++) {
      if (p < SPEC_PROJECTS.length) {
        projects[p].name = SPEC_PROJECTS[p].name;
        projects[p].code = SPEC_PROJECTS[p].code;
      } else {
        projects[p].name = PROJECT_HEAD[p % PROJECT_HEAD.length] + ' ' + orgName(1 + p * 3);
        projects[p].code = 'PRJ-' + (17 + p);
      }
      labels[oProjects + p] = projects[p].name;
    }
    for (i = 0; i < nNotes; i++) {
      var ref = firstEnt[i];
      var refKind = ref >= 0 ? kind[ref] : -1;
      var templates = refKind === K_ORG ? NOTE_ORG : refKind === K_TOPIC ? NOTE_TOPIC : refKind === K_PERSON ? NOTE_PERSON : NOTE_PLAIN;
      var tpl = templates[Math.floor(rng() * templates.length)];
      var name = ref >= 0 ? labels[ref] : '';
      labels[i] = tpl.replace('{e}', name).replace('{E}', capitalize(name)).replace('{d}', dayShort(time[i]))
        .replace('{iso}', dayIso(time[i])).replace('{n}', '' + (1 + Math.floor(rng() * 48))).replace('{s}', '' + (1 + Math.floor(rng() * 6)));
    }

    for (i = 0; i < nNotes; i++) if (writtenTitle[i] !== undefined) labels[i] = writtenTitle[i];

    var groups = [];
    for (g = 0; g < nGroups; g++) {
      var folder = g < nFolders;
      var gName = !folder ? projects[g - nFolders].name
        : g < SPEC_FOLDERS.length ? SPEC_FOLDERS[g]
          : g - SPEC_FOLDERS.length < FOLDERS_EXTRA.length ? FOLDERS_EXTRA[g - SPEC_FOLDERS.length]
            : 'Praca / Klienci / ' + orgName(g);
      groups.push({ id: g, name: gName, kind: folder ? 'folder' : 'project', project: folder ? -1 : g - nFolders, size: 0 });
    }
    for (i = 0; i < n; i++) groups[group[i]].size++;
    var tags = [];
    for (i = 0; i < nTags; i++) tags.push({ id: i, name: TAGS[i], node: oTags + i });

    return {
      seed: seed,
      nodeCount: n,
      edgeCount: m,
      kind: kind,
      group: group,
      owner: owner,
      project: project,
      time: time,
      tagMask: tagMask,
      degree: degree,
      weight: weight,
      labels: labels,
      edges: edges.subarray(0, m * 2),
      edgeKind: edgeKind.subarray(0, m),
      edgeWeight: edgeWeight.subarray(0, m),
      groups: groups,
      owners: owners,
      projects: projects,
      tags: tags,
      refs: refs,
      timeMin: 0,
      timeMax: DAY_SPAN,
      timeBase: dayIso(0)
    };
  }

  // Adapter for graphs described as a list of node objects ({kind: 'note', label, cluster, owner, noteId})
  // plus Uint32 edge pairs, the shape NT_DATA.makeGraph returns. Edge kinds follow from the two ends.
  function fromNodeList(source, options) {
    var list = source.nodes, n = list.length, pairs = source.edges, m = pairs.length >> 1, i, k;
    var out = {
      layoutKey: (options && options.key) || 'list', nodeCount: n, edgeCount: m,
      kind: new Uint8Array(n), group: new Uint16Array(n), owner: new Uint8Array(n).fill(NO_OWNER),
      project: new Int16Array(n).fill(-1), time: new Uint16Array(n), tagMask: new Uint32Array(n),
      labels: new Array(n), edges: new Uint32Array(pairs), edgeKind: new Uint8Array(m), edgeWeight: new Uint8Array(m),
      groups: [], owners: [], projects: [], tags: [], refs: {}, timeMin: 0, timeMax: 0, timeBase: dayIso(DAY_SPAN)
    };
    var clusters = source.clusters || [], ownerIndex = {};
    for (k = 0; k < clusters.length; k++) {
      out.groups.push({ id: k, name: clusters[k].label, kind: clusters[k].kind || 'folder', project: -1, size: 0 });
      if (clusters[k].kind === 'project') { out.groups[k].project = out.projects.length; out.projects.push({ id: out.projects.length, name: clusters[k].label, group: k }); }
    }
    for (i = 0; i < n; i++) {
      var node = list[i];
      var kd = KINDS.indexOf(node.kind);
      out.kind[i] = kd < 0 ? K_NOTE : kd;
      out.group[i] = node.cluster || 0;
      out.labels[i] = node.label || '';
      if (out.groups[out.group[i]]) {
        out.groups[out.group[i]].size++;
        out.project[i] = out.groups[out.group[i]].project;
      }
      if (node.owner !== undefined && node.owner !== null) {
        if (ownerIndex[node.owner] === undefined) { ownerIndex[node.owner] = out.owners.length; out.owners.push({ id: out.owners.length, name: String(node.owner), kind: 'user' }); }
        out.owner[i] = ownerIndex[node.owner];
      }
      if (node.noteId !== undefined && node.noteId !== null) out.refs[i] = node.noteId;
    }
    for (k = 0; k < m; k++) {
      var a = out.kind[pairs[k * 2]], b = out.kind[pairs[k * 2 + 1]];
      var notes = (a === K_NOTE ? 1 : 0) + (b === K_NOTE ? 1 : 0);
      var ek = (a === K_PROJECT || b === K_PROJECT) ? (notes === 1 ? E_PROJECT : E_BRIDGE) : notes === 2 ? E_WIKI : notes === 1 ? E_MENTION : E_RELATION;
      out.edgeKind[k] = ek;
      out.edgeWeight[k] = ek === E_WIKI || ek === E_PROJECT ? 200 : ek === E_MENTION ? 130 : 165;
    }
    return out;
  }

  // Neighbourhood of one node as a graph of its own: what a mini-graph in a side panel mounts.
  function subgraph(graph, center, depth, maxNodes) {
    var n = graph.nodeCount, m = graph.edgeCount;
    var limit = maxNodes || 160;
    var map = new Int32Array(n).fill(-1);
    var order = [center];
    var level = [0];
    map[center] = 0;
    var adj = buildAdjacency(n, m, graph.edges);
    for (var head = 0; head < order.length && order.length < limit; head++) {
      if (level[head] >= (depth || 1)) continue;
      var u = order[head];
      for (var j = adj.start[u]; j < adj.start[u + 1] && order.length < limit; j++) {
        var v = adj.node[j];
        if (map[v] >= 0) continue;
        map[v] = order.length;
        order.push(v);
        level.push(level[head] + 1);
      }
    }
    var count = order.length;
    var out = {
      seed: (graph.seed || 0) ^ (center * 2654435761 >>> 0), nodeCount: count, edgeCount: 0, center: 0,
      kind: new Uint8Array(count), group: new Uint16Array(count), owner: new Uint8Array(count),
      project: new Int16Array(count), time: new Uint16Array(count), tagMask: new Uint32Array(count),
      weight: new Float32Array(count), labels: new Array(count), source: new Int32Array(order),
      groups: graph.groups, owners: graph.owners, projects: graph.projects, tags: graph.tags, refs: {},
      timeMin: graph.timeMin, timeMax: graph.timeMax, timeBase: graph.timeBase
    };
    for (var i = 0; i < count; i++) {
      var s = order[i];
      out.kind[i] = graph.kind[s];
      out.group[i] = graph.group ? graph.group[s] : 0;
      out.owner[i] = graph.owner ? graph.owner[s] : NO_OWNER;
      out.project[i] = graph.project ? graph.project[s] : -1;
      out.time[i] = graph.time ? graph.time[s] : 0;
      out.tagMask[i] = graph.tagMask ? graph.tagMask[s] : 0;
      out.weight[i] = graph.weight ? graph.weight[s] : 0;
      out.labels[i] = graph.labels[s];
      if (graph.refs && graph.refs[s] !== undefined) out.refs[i] = graph.refs[s];
    }
    var es = [], ek = [], ew = [];
    for (var e = 0; e < m; e++) {
      var x = map[graph.edges[e * 2]], y = map[graph.edges[e * 2 + 1]];
      if (x < 0 || y < 0) continue;
      es.push(x, y);
      ek.push(graph.edgeKind ? graph.edgeKind[e] : 0);
      ew.push(graph.edgeWeight ? graph.edgeWeight[e] : 128);
    }
    out.edges = new Uint32Array(es);
    out.edgeKind = new Uint8Array(ek);
    out.edgeWeight = new Uint8Array(ew);
    out.edgeCount = ek.length;
    return out;
  }

  function buildAdjacency(n, m, edges) {
    var start = new Uint32Array(n + 1);
    var k, a, b;
    for (k = 0; k < m; k++) { start[edges[k * 2] + 1]++; start[edges[k * 2 + 1] + 1]++; }
    for (k = 0; k < n; k++) start[k + 1] += start[k];
    var fill = new Uint32Array(n);
    var node = new Uint32Array(m * 2);
    var edge = new Uint32Array(m * 2);
    for (k = 0; k < m; k++) {
      a = edges[k * 2];
      b = edges[k * 2 + 1];
      node[start[a] + fill[a]] = b; edge[start[a] + fill[a]++] = k;
      node[start[b] + fill[b]] = a; edge[start[b] + fill[b]++] = k;
    }
    return { start: start, node: node, edge: edge };
  }

  // First positions: every cluster gets a disc sized by its member count, discs are laid on a sunflower
  // spiral with the biggest in the middle. The first frame already reads as communities.
  function seedPositions(graph, out) {
    var n = graph.nodeCount;
    var groupCount = 1, i, g;
    for (i = 0; i < n; i++) if (graph.group[i] + 1 > groupCount) groupCount = graph.group[i] + 1;
    var size = new Uint32Array(groupCount);
    for (i = 0; i < n; i++) size[graph.group[i]]++;
    var order = [];
    for (g = 0; g < groupCount; g++) if (size[g] > 0) order.push(g);
    order.sort(function (x, y) { return size[y] - size[x] || x - y; });
    var cx = new Float32Array(groupCount), cy = new Float32Array(groupCount), cr = new Float32Array(groupCount);
    var spread = 15;
    var area = 0;
    for (var k = 0; k < order.length; k++) {
      g = order[k];
      cr[g] = spread * Math.sqrt(size[g]);
      var ring = k === 0 ? 0 : Math.sqrt(area / Math.PI) + cr[g];
      var angle = k * 2.399963229728653;
      cx[g] = Math.cos(angle) * ring;
      cy[g] = Math.sin(angle) * ring;
      area += Math.PI * cr[g] * cr[g] * 1.25;
    }
    var rng = mulberry32((graph.seed || 1) ^ 0x9e3779b9);
    for (i = 0; i < n; i++) {
      g = graph.group[i];
      var rad = cr[g] * Math.sqrt(rng());
      var ang = rng() * 6.283185307179586;
      out[i * 4] = out[i * 4 + 2] = cx[g] + Math.cos(ang) * rad;
      out[i * 4 + 1] = out[i * 4 + 3] = cy[g] + Math.sin(ang) * rad;
    }
  }

  // ---------------------------------------------------------------------------------------------
  // Layout cache: positions quantised to 16 bits, base64 in localStorage
  // ---------------------------------------------------------------------------------------------

  function cacheKey(graph) {
    if (graph.seed === undefined && graph.layoutKey === undefined) return null;
    return CACHE_PREFIX + graph.nodeCount + ':' + graph.edgeCount + ':' + (graph.layoutKey !== undefined ? graph.layoutKey : graph.seed);
  }

  function saveLayout(key, pos, n) {
    if (!key || n === 0) return;
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity, i;
    for (i = 0; i < n; i++) {
      var x = pos[i * 4 + 2], y = pos[i * 4 + 3];
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
    var extent = Math.max(maxX - minX, maxY - minY, 1e-3);
    var q = new Uint16Array(n * 2);
    for (i = 0; i < n; i++) {
      q[i * 2] = Math.round((pos[i * 4 + 2] - minX) / extent * 65535);
      q[i * 2 + 1] = Math.round((pos[i * 4 + 3] - minY) / extent * 65535);
    }
    var bytes = new Uint8Array(q.buffer);
    var text = '';
    for (i = 0; i < bytes.length; i += 8192) text += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
    try {
      localStorage.setItem(key, minX + ',' + minY + ',' + extent + '|' + btoa(text));
    } catch (err) {
      // Storage full or blocked: the layout is simply computed again on the next visit.
    }
  }

  function loadLayout(key, out, n) {
    if (!key) return false;
    var raw;
    try { raw = localStorage.getItem(key); } catch (err) { return false; }
    if (!raw) return false;
    var cut = raw.indexOf('|');
    var head = raw.slice(0, cut).split(',');
    var minX = parseFloat(head[0]), minY = parseFloat(head[1]), extent = parseFloat(head[2]);
    var text;
    try { text = atob(raw.slice(cut + 1)); } catch (err) { return false; }
    if (text.length !== n * 4 || !(extent > 0)) return false;
    for (var i = 0; i < n; i++) {
      var qx = text.charCodeAt(i * 4) | (text.charCodeAt(i * 4 + 1) << 8);
      var qy = text.charCodeAt(i * 4 + 2) | (text.charCodeAt(i * 4 + 3) << 8);
      out[i * 4] = out[i * 4 + 2] = minX + qx / 65535 * extent;
      out[i * 4 + 1] = out[i * 4 + 3] = minY + qy / 65535 * extent;
    }
    return true;
  }

  function clearLayoutCache() {
    try {
      for (var i = localStorage.length - 1; i >= 0; i--) {
        var key = localStorage.key(i);
        if (key && key.indexOf(CACHE_PREFIX) === 0) localStorage.removeItem(key);
      }
    } catch (err) {
      // Nothing to clear when storage is unavailable.
    }
  }

  // ---------------------------------------------------------------------------------------------
  // Layout worker. The function is stringified into a Blob, so it must not reference anything
  // outside its own body.
  // ---------------------------------------------------------------------------------------------

  function layoutWorkerMain(scope) {
    var THETA2 = 0.81;
    var REPULSION = 26;
    var MIN_D2 = 4;
    var MAX_D2 = 1100 * 1100;
    var GRAVITY = 0.006;
    var COHESION = 0.06;
    // A link that leaves its community pulls weakly; otherwise shared hubs drag every cluster into one ball.
    // Project links and bridges keep most of their pull: a project cluster should dock beside its folders.
    var CROSS_GAIN = [0.18, 0.18, 0.18, 0.1, 0.75, 0.6];
    var CROSS_EXTRA = 40;
    var GROUP_GAP = 38;
    var GROUP_PUSH = 0.32;
    var VELOCITY_KEEP = 0.6;
    var ALPHA_MIN = 0.002;
    var ALPHA_DECAY = 0.0228;
    var MAX_SPEED = 60;
    var TICK_MS = 16;
    var LINK_DIST = [30, 36, 38, 54, 44, 110];
    var LINK_GAIN = [1, 0.8, 0.8, 0.25, 0.9, 0.3];

    var n = 0, m = 0, groupCount = 0;
    var x, y, vx, vy, fx, fy, heat, na, mass, grp;
    var es, et, eStrength, eBias, eDist;
    var gx, gy, gn, gr, gpx, gpy;
    var qChild, qCx, qCy, qMass, qSize, qNext, qCap = 0, qCount = 0;
    var stack = new Int32Array(1024);
    var alpha = 0;
    var running = false, paused = false, settleOnly = false, dragging = -1, hot = false;
    var timer = 0, tickNo = 0, calm = 0;
    var spare = [];
    var adjStart, adjNode;

    function init(msg) {
      n = msg.n;
      m = msg.m;
      groupCount = msg.groupCount;
      x = new Float32Array(n); y = new Float32Array(n);
      vx = new Float32Array(n); vy = new Float32Array(n);
      fx = new Float32Array(n).fill(NaN); fy = new Float32Array(n).fill(NaN);
      heat = new Float32Array(n); na = new Float32Array(n); mass = new Float32Array(n);
      grp = msg.group;
      var i, k;
      for (i = 0; i < n; i++) { x[i] = msg.pos[i * 2]; y[i] = msg.pos[i * 2 + 1]; }
      es = new Uint32Array(m); et = new Uint32Array(m);
      eStrength = new Float32Array(m); eBias = new Float32Array(m); eDist = new Float32Array(m);
      var deg = new Uint32Array(n);
      for (k = 0; k < m; k++) {
        es[k] = msg.edges[k * 2]; et[k] = msg.edges[k * 2 + 1];
        deg[es[k]]++; deg[et[k]]++;
      }
      for (k = 0; k < m; k++) {
        var ds = deg[es[k]], dt = deg[et[k]], ek = msg.edgeKind[k];
        var cross = grp[es[k]] !== grp[et[k]];
        eStrength[k] = LINK_GAIN[ek] / Math.min(ds, dt) * (cross ? CROSS_GAIN[ek] : 1);
        eBias[k] = ds / (ds + dt);
        eDist[k] = LINK_DIST[ek] + 0.9 * Math.sqrt(Math.max(ds, dt)) + (cross ? CROSS_EXTRA : 0);
      }
      for (i = 0; i < n; i++) mass[i] = 1 + 0.55 * Math.sqrt(deg[i]);
      adjStart = new Uint32Array(n + 1);
      for (k = 0; k < m; k++) { adjStart[es[k] + 1]++; adjStart[et[k] + 1]++; }
      for (i = 0; i < n; i++) adjStart[i + 1] += adjStart[i];
      adjNode = new Uint32Array(m * 2);
      var fill = new Uint32Array(n);
      for (k = 0; k < m; k++) {
        adjNode[adjStart[es[k]] + fill[es[k]]++] = et[k];
        adjNode[adjStart[et[k]] + fill[et[k]]++] = es[k];
      }
      gx = new Float64Array(groupCount); gy = new Float64Array(groupCount); gn = new Float64Array(groupCount);
      gr = new Float64Array(groupCount); gpx = new Float64Array(groupCount); gpy = new Float64Array(groupCount);
      qCap = n * 4 + 64;
      qChild = new Int32Array(qCap * 4);
      qCx = new Float32Array(qCap); qCy = new Float32Array(qCap);
      qMass = new Float32Array(qCap); qSize = new Float32Array(qCap);
      qNext = new Int32Array(n);
      spare = [new Float32Array(n * 2), new Float32Array(n * 2)];
      alpha = msg.alpha;
      settleOnly = !!msg.settle;
      paused = false;
      tickNo = 0;
      calm = 0;
      dragging = -1;
      hot = false;
      wake();
    }

    // Quadtree in flat arrays, rebuilt every tick. A child slot holds -1 (empty), an internal node index
    // (>= 0) or a body encoded as -2 - index; bodies landing on the same spot chain through qNext.
    function buildTree() {
      var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity, i;
      for (i = 0; i < n; i++) {
        if (x[i] < minX) minX = x[i];
        if (x[i] > maxX) maxX = x[i];
        if (y[i] < minY) minY = y[i];
        if (y[i] > maxY) maxY = y[i];
      }
      var size = Math.max(maxX - minX, maxY - minY) + 1;
      qCount = 1;
      qChild[0] = qChild[1] = qChild[2] = qChild[3] = -1;
      qSize[0] = size;
      for (i = 0; i < n; i++) {
        var node = 0, x0 = minX, y0 = minY, half = size * 0.5, depth = 0, px = x[i], py = y[i];
        qNext[i] = -1;
        for (;;) {
          var q = 0;
          if (px >= x0 + half) { q = 1; x0 += half; }
          if (py >= y0 + half) { q |= 2; y0 += half; }
          var slot = node * 4 + q, c = qChild[slot];
          if (c === -1) { qChild[slot] = -2 - i; break; }
          if (c >= 0) { node = c; half *= 0.5; depth++; continue; }
          if (depth >= 26 || qCount >= qCap) { qNext[i] = -2 - c; qChild[slot] = -2 - i; break; }
          var j = -2 - c, created = qCount++, base = created * 4, h2 = half * 0.5, qj = 0;
          qChild[base] = qChild[base + 1] = qChild[base + 2] = qChild[base + 3] = -1;
          qSize[created] = half;
          if (x[j] >= x0 + h2) qj = 1;
          if (y[j] >= y0 + h2) qj |= 2;
          qChild[base + qj] = c;
          qChild[slot] = created;
          node = created;
          half = h2;
          depth++;
        }
      }
      // Children are always created after their parent, so one backward sweep folds masses bottom-up.
      for (var t = qCount - 1; t >= 0; t--) {
        var ms = 0, sx = 0, sy = 0, b = t * 4;
        for (var k = 0; k < 4; k++) {
          var ch = qChild[b + k];
          if (ch === -1) continue;
          if (ch >= 0) {
            ms += qMass[ch]; sx += qCx[ch] * qMass[ch]; sy += qCy[ch] * qMass[ch];
          } else {
            var body = -2 - ch;
            do { ms += mass[body]; sx += x[body] * mass[body]; sy += y[body] * mass[body]; body = qNext[body]; } while (body >= 0);
          }
        }
        qMass[t] = ms;
        qCx[t] = sx / ms;
        qCy[t] = sy / ms;
      }
    }

    function repel(i) {
      var px = x[i], py = y[i], ax = 0, ay = 0, sp = 0, dx, dy, d2, f;
      stack[sp++] = 0;
      while (sp > 0) {
        var node = stack[--sp];
        dx = qCx[node] - px;
        dy = qCy[node] - py;
        d2 = dx * dx + dy * dy;
        var s = qSize[node];
        if (s * s < THETA2 * d2) {
          if (d2 < MAX_D2) { f = qMass[node] / d2; ax -= dx * f; ay -= dy * f; }
          continue;
        }
        var b = node * 4;
        for (var k = 0; k < 4; k++) {
          var c = qChild[b + k];
          if (c === -1) continue;
          if (c >= 0) { stack[sp++] = c; continue; }
          var j = -2 - c;
          do {
            if (j !== i) {
              dx = x[j] - px;
              dy = y[j] - py;
              d2 = dx * dx + dy * dy;
              if (d2 < 1e-6) {
                // Coincident bodies get a deterministic nudge instead of a division by zero.
                dx = ((i * 0.6180339 + j * 0.3819660) % 1 - 0.5) * 0.1;
                dy = ((i * 0.3819660 + j * 0.6180339) % 1 - 0.5) * 0.1;
                d2 = dx * dx + dy * dy + 1e-6;
              }
              if (d2 < MAX_D2) {
                if (d2 < MIN_D2) d2 = Math.sqrt(MIN_D2 * d2);
                f = mass[j] / d2;
                ax -= dx * f;
                ay -= dy * f;
              }
            }
            j = qNext[j];
          } while (j >= 0);
        }
      }
      vx[i] += ax * REPULSION * na[i];
      vy[i] += ay * REPULSION * na[i];
    }

    function step() {
      var i, k, g;
      alpha += -alpha * ALPHA_DECAY;
      if (alpha < ALPHA_MIN) alpha = 0;
      hot = false;
      for (i = 0; i < n; i++) {
        var h = heat[i];
        if (h > 0) {
          // Heat stays while the node is held and drains afterwards, so only the dragged neighbourhood moves.
          if (dragging < 0) { h *= 0.93; if (h < 0.004) h = 0; heat[i] = h; }
          if (h > 0) hot = true;
        }
        na[i] = alpha > h * 0.35 ? alpha : h * 0.35;
      }
      if (alpha === 0 && !hot) return false;

      for (g = 0; g < groupCount; g++) { gx[g] = 0; gy[g] = 0; gn[g] = 0; gr[g] = 0; gpx[g] = 0; gpy[g] = 0; }
      for (i = 0; i < n; i++) { g = grp[i]; gx[g] += x[i]; gy[g] += y[i]; gn[g]++; }
      for (g = 0; g < groupCount; g++) if (gn[g] > 0) { gx[g] /= gn[g]; gy[g] /= gn[g]; }
      for (i = 0; i < n; i++) { g = grp[i]; gr[g] += (x[i] - gx[g]) * (x[i] - gx[g]) + (y[i] - gy[g]) * (y[i] - gy[g]); }
      for (g = 0; g < groupCount; g++) if (gn[g] > 0) gr[g] = Math.sqrt(gr[g] / gn[g]) * 1.6 + 10;
      // Communities collide as discs sized by their real spread: this is what keeps folders apart on screen.
      for (g = 0; g < groupCount; g++) {
        if (gn[g] === 0) continue;
        for (var h2 = g + 1; h2 < groupCount; h2++) {
          if (gn[h2] === 0) continue;
          var cdx = gx[h2] - gx[g], cdy = gy[h2] - gy[g];
          var want = gr[g] + gr[h2] + GROUP_GAP;
          var cd2 = cdx * cdx + cdy * cdy;
          if (cd2 >= want * want) continue;
          var cd = Math.sqrt(cd2);
          if (cd < 0.01) { cdx = 0.01 * (g + 1); cdy = 0.01; cd = Math.sqrt(cdx * cdx + cdy * cdy); }
          var push = (want - cd) / cd * GROUP_PUSH;
          var share = gn[h2] / (gn[g] + gn[h2]);
          gpx[g] -= cdx * push * share;
          gpy[g] -= cdy * push * share;
          gpx[h2] += cdx * push * (1 - share);
          gpy[h2] += cdy * push * (1 - share);
        }
      }

      buildTree();
      for (i = 0; i < n; i++) {
        var a = na[i];
        if (a === 0) continue;
        repel(i);
        g = grp[i];
        vx[i] += ((gx[g] - x[i]) * COHESION - x[i] * GRAVITY + gpx[g]) * a;
        vy[i] += ((gy[g] - y[i]) * COHESION - y[i] * GRAVITY + gpy[g]) * a;
      }
      for (k = 0; k < m; k++) {
        var s = es[k], t = et[k];
        var as = na[s], at = na[t];
        if (as === 0 && at === 0) continue;
        var dx = x[t] + vx[t] - x[s] - vx[s];
        var dy = y[t] + vy[t] - y[s] - vy[s];
        var len = Math.sqrt(dx * dx + dy * dy);
        if (len < 1e-3) { dx = 0.01; len = 0.01; }
        var pull = (len - eDist[k]) / len * eStrength[k];
        dx *= pull;
        dy *= pull;
        var bias = eBias[k];
        vx[t] -= dx * bias * at;
        vy[t] -= dy * bias * at;
        vx[s] += dx * (1 - bias) * as;
        vy[s] += dy * (1 - bias) * as;
      }
      var moved = 0, active = 0;
      for (i = 0; i < n; i++) {
        if (fx[i] === fx[i]) {
          x[i] = fx[i]; y[i] = fy[i]; vx[i] = 0; vy[i] = 0;
          continue;
        }
        if (na[i] === 0) { vx[i] = 0; vy[i] = 0; continue; }
        var ux = vx[i] * VELOCITY_KEEP, uy = vy[i] * VELOCITY_KEEP;
        if (ux > MAX_SPEED) ux = MAX_SPEED; else if (ux < -MAX_SPEED) ux = -MAX_SPEED;
        if (uy > MAX_SPEED) uy = MAX_SPEED; else if (uy < -MAX_SPEED) uy = -MAX_SPEED;
        vx[i] = ux;
        vy[i] = uy;
        x[i] += ux;
        y[i] += uy;
        moved += (ux < 0 ? -ux : ux) + (uy < 0 ? -uy : uy);
        active++;
      }
      tickNo++;
      // Stop early when nothing visibly moves any more, without waiting for alpha to run out.
      calm = (dragging < 0 && moved < 0.006 * active) ? calm + 1 : 0;
      if (calm > 12) { alpha = 0; for (i = 0; i < n; i++) heat[i] = 0; return false; }
      return true;
    }

    function post(done, ms) {
      var buf = spare.pop();
      if (!buf) {
        // The final positions must arrive even when the page still holds both buffers.
        if (!done) return;
        buf = new Float32Array(n * 2);
      }
      for (var i = 0; i < n; i++) { buf[i * 2] = x[i]; buf[i * 2 + 1] = y[i]; }
      scope.postMessage({ type: 'tick', pos: buf, alpha: alpha, tick: tickNo, ms: ms, done: done }, [buf.buffer]);
    }

    function loop() {
      timer = 0;
      if (paused || n === 0) { running = false; return; }
      var t0 = Date.now();
      var alive = true;
      if (settleOnly) {
        // Reduced motion: iterate silently in slices so messages still get through, show only the result.
        while (alive && Date.now() - t0 < 24) alive = step();
        if (!alive) settleOnly = false;
      } else {
        // Small graphs have time to spare inside one display frame: several steps per post settle them sooner.
        var steps = n < 1500 ? 3 : (n < 6000 ? 2 : 1);
        for (var r = 0; r < steps && alive; r++) alive = step();
      }
      var ms = Date.now() - t0;
      if (!alive) {
        running = false;
        post(true, ms);
        return;
      }
      if (!settleOnly) post(false, ms);
      timer = setTimeout(loop, settleOnly ? 0 : Math.max(0, TICK_MS - ms));
    }

    function wake() {
      if (running || paused) return;
      running = true;
      calm = 0;
      timer = setTimeout(loop, 0);
    }

    function warm(id, amount) {
      heat[id] = Math.max(heat[id], amount);
      for (var a = adjStart[id]; a < adjStart[id + 1]; a++) {
        var v = adjNode[a];
        heat[v] = Math.max(heat[v], amount * 0.6);
        for (var b = adjStart[v]; b < adjStart[v + 1]; b++) heat[adjNode[b]] = Math.max(heat[adjNode[b]], amount * 0.3);
      }
    }

    scope.onmessage = function (event) {
      var msg = event.data;
      switch (msg.type) {
        case 'init': init(msg); break;
        case 'buf': if (msg.pos.length === n * 2) spare.push(msg.pos); break;
        case 'drag':
          if (dragging !== msg.id) { dragging = msg.id; warm(msg.id, 1); }
          fx[msg.id] = msg.x; fy[msg.id] = msg.y;
          wake();
          break;
        case 'drop': dragging = -1; wake(); break;
        case 'unpin': fx[msg.id] = NaN; fy[msg.id] = NaN; warm(msg.id, 0.6); wake(); break;
        case 'pause': paused = true; if (timer) { clearTimeout(timer); timer = 0; } running = false; break;
        case 'resume': paused = false; if (msg.alpha > alpha) alpha = msg.alpha; wake(); break;
      }
    };
  }

  function createLayoutWorker() {
    try {
      var blob = new Blob(['(' + layoutWorkerMain.toString() + ')(self);'], { type: 'text/javascript' });
      var url = URL.createObjectURL(blob);
      var worker = new Worker(url);
      URL.revokeObjectURL(url);
      return worker;
    } catch (err) {
      return createInlineLayout();
    }
  }

  // Same layout code on the main thread, for the rare browser that refuses a Blob worker on file://.
  function createInlineLayout() {
    var alive = true;
    var host = {
      onmessage: null,
      postMessage: function (msg) { setTimeout(function () { if (alive && scope.onmessage) scope.onmessage({ data: msg }); }, 0); },
      terminate: function () { if (scope.onmessage) scope.onmessage({ data: { type: 'pause' } }); alive = false; }
    };
    var scope = {
      onmessage: null,
      postMessage: function (msg) { setTimeout(function () { if (alive && host.onmessage) host.onmessage({ data: msg }); }, 0); }
    };
    layoutWorkerMain(scope);
    return host;
  }

  // ---------------------------------------------------------------------------------------------
  // Shaders. Positions, static node data and node state live in textures indexed by node id, so
  // edges read their endpoints on the GPU and no per-edge buffer is ever rewritten.
  // ---------------------------------------------------------------------------------------------

  var VS_COMMON = [
    '#version 300 es',
    'precision highp float;',
    'precision highp int;',
    'precision highp sampler2D;',
    'uniform sampler2D uPos;',    // previous xy, next xy
    'uniform sampler2D uMeta;',   // radius, day, weight, kind
    'uniform sampler2D uState;',  // filter alpha from, filter alpha to, highlight, pinned
    'uniform vec4 uView;',        // centre x, centre y, zoom, position mix
    'uniform vec4 uScreen;',      // 2 / width, 2 / height, radius scale, minimum radius in px
    'uniform vec4 uAnim;',        // filter mix, focus mix, dim alpha, reserved
    'uniform vec2 uTime;',        // cut day, fade width
    'ivec2 tc(uint i) { return ivec2(int(i & 1023u), int(i >> 10u)); }',
    'vec2 nodePos(ivec2 c) { vec4 p = texelFetch(uPos, c, 0); return mix(p.xy, p.zw, uView.w); }',
    'float timeFade(float day) { return 1.0 - smoothstep(uTime.x, uTime.x + uTime.y, day); }'
  ].join('\n');

  var NODE_VS = VS_COMMON + '\n' + [
    'layout(location = 0) in vec2 aCorner;',
    'layout(location = 1) in uvec2 aNode;',  // node index, overlay flags
    'uniform sampler2D uColor;',
    'uniform float uOverlay;',
    'out vec2 vUv;',
    'out vec3 vColor;',
    'out vec3 vShape;',
    'flat out uint vFlags;',
    'void main() {',
    '  ivec2 c = tc(aNode.x);',
    '  vec4 meta = texelFetch(uMeta, c, 0);',
    '  vec4 st = texelFetch(uState, c, 0);',
    '  float a = mix(st.r, st.g, uAnim.x) * timeFade(meta.y);',
    '  float r = max(uScreen.w, meta.x * uScreen.z);',
    '  float pad = 1.0;',
    '  if (uOverlay > 0.5) {',
    '    bool ping = (aNode.y & 4u) != 0u;',
    '    if (!ping) a *= uAnim.y;',
    '    pad = ping ? 34.0 : 6.0;',
    '  } else {',
    '    a *= mix(1.0, st.b > 0.25 ? 1.0 : uAnim.z, uAnim.y);',
    '  }',
    '  vec2 off = aCorner * (r + pad);',
    '  vec2 p = (nodePos(c) - uView.xy) * uView.z + off;',
    // An invisible instance is moved outside the clip volume, so it costs no fragments at all.
    '  gl_Position = a < 0.004 ? vec4(2.0, 2.0, 0.0, 1.0) : vec4(p.x * uScreen.x, -p.y * uScreen.y, 0.0, 1.0);',
    '  vUv = off;',
    '  vColor = texelFetch(uColor, c, 0).rgb;',
    '  vShape = vec3(r, st.a, a);',
    '  vFlags = aNode.y;',
    '}'
  ].join('\n');

  var NODE_FS = [
    '#version 300 es',
    'precision highp float;',
    'in vec2 vUv;',
    'in vec3 vColor;',
    'in vec3 vShape;',      // radius px, pinned, alpha
    'flat in uint vFlags;', // 1 hover ring, 2 selection ring, 4 ping
    'uniform vec3 uBg;',
    'uniform vec3 uRing;',
    'uniform vec3 uAccent;',
    'uniform vec3 uFs;',    // css px per device px, ping progress, overlay
    'out vec4 outColor;',
    'float band(float d, float centre, float halfWidth, float px) { return clamp((halfWidth - abs(d - centre)) / px + 0.5, 0.0, 1.0); }',
    'void main() {',
    '  float d = length(vUv);',
    '  float r = vShape.x;',
    '  float px = uFs.x;',
    '  float fill = clamp((r - d) / px + 0.5, 0.0, 1.0);',
    '  float rimWidth = min(1.2, r * 0.28);',
    '  float rim = clamp((d - r + rimWidth) / px + 0.5, 0.0, 1.0);',
    '  bool pinned = vShape.y > 0.5;',
    '  vec3 col = mix(vColor, pinned ? uRing : uBg, rim * (pinned ? 0.95 : 0.55));',
    '  vec4 c = vec4(col, 1.0) * fill;',
    '  if (uFs.z > 0.5) {',
    '    if ((vFlags & 3u) != 0u) {',
    '      bool selected = (vFlags & 2u) != 0u;',
    '      float ring = band(d, r + 2.75, selected ? 1.0 : 0.65, px) * (selected ? 1.0 : 0.7);',
    '      c = c * (1.0 - ring) + vec4(uRing, 1.0) * ring;',
    '    }',
    '    if ((vFlags & 4u) != 0u) {',
    '      float wave = band(d, r + 3.0 + 28.0 * uFs.y, 1.0, px) * (1.0 - uFs.y);',
    '      c = c * (1.0 - wave) + vec4(uAccent, 1.0) * wave;',
    '    }',
    '  }',
    '  outColor = c * vShape.z;',
    '}'
  ].join('\n');

  var EDGE_VS = VS_COMMON + '\n' + [
    'layout(location = 0) in vec2 aCorner;',  // x along 0..1, y across -1..1
    'layout(location = 1) in uvec3 aEdge;',   // source, target, kind | weight << 8 | path << 16
    'uniform vec4 uEdgeColor[6];',
    'uniform vec4 uEdge;',    // lod threshold, alpha scale, width px, minimum weight
    'uniform vec4 uEdge2;',   // css px per device px, overlay, length fade start px, length fade end px
    'uniform uint uEdgeMask;',
    'uniform vec3 uAccent;',
    'uniform vec3 uText;',
    'out vec4 vColor;',
    'out vec3 vLine;',
    'flat out float vDash;',
    'void main() {',
    '  ivec2 ca = tc(aEdge.x);',
    '  ivec2 cb = tc(aEdge.y);',
    '  uint kind = aEdge.z & 255u;',
    '  float w = float((aEdge.z >> 8u) & 255u) / 255.0;',
    '  bool path = (aEdge.z & 65536u) != 0u;',
    '  vec4 sa = texelFetch(uState, ca, 0);',
    '  vec4 sb = texelFetch(uState, cb, 0);',
    '  float a = min(mix(sa.r, sa.g, uAnim.x) * timeFade(texelFetch(uMeta, ca, 0).y),',
    '                mix(sb.r, sb.g, uAnim.x) * timeFade(texelFetch(uMeta, cb, 0).y));',
    '  vec4 col = uEdgeColor[kind];',
    '  float width = uEdge.z * (0.7 + 0.7 * w);',
    '  if (uEdge2.y > 0.5) {',
    '    a *= uAnim.y * (path ? 1.0 : 0.5);',
    '    col.rgb = path ? uAccent : mix(col.rgb, uText, 0.3);',
    '    width = path ? 2.6 : width + 0.25;',
    '  } else {',
    '    bool lit = sa.b > 0.25 && sb.b > 0.25 && max(sa.b, sb.b) > 0.75;',
    '    a *= col.a * uEdge.y * smoothstep(uEdge.x - 0.1, uEdge.x, w) * mix(1.0, lit ? 1.0 : uAnim.z * (0.4 + 0.6 * uAnim.z), uAnim.y);',
    '  }',
    '  a *= float((uEdgeMask >> kind) & 1u) * step(uEdge.w, w);',
    '  vec2 p0 = (nodePos(ca) - uView.xy) * uView.z;',
    '  vec2 p1 = (nodePos(cb) - uView.xy) * uView.z;',
    '  vec2 d = p1 - p0;',
    '  float len = length(d);',
    // Zoomed in, the lines that cost the most fill say the least: ones that only cross the view with both
    // ends far outside it, and ones long compared with the view (links to distant hubs). Both fade out and
    // are then culled; hovering a node still shows all of its links through the overlay layer.
    '  if (uEdge2.y < 0.5) {',
    '    vec2 o0 = abs(p0 * uScreen.xy) - 1.0;',
    '    vec2 o1 = abs(p1 * uScreen.xy) - 1.0;',
    '    a *= (1.0 - smoothstep(0.05, 0.7, min(max(o0.x, o0.y), max(o1.x, o1.y)))) * (1.0 - smoothstep(uEdge2.z, uEdge2.w, len));',
    '  }',
    '  vec2 dir = d / max(len, 0.0001);',
    '  float halfWidth = width * 0.5;',
    '  float reach = halfWidth + uEdge2.x * 0.75;',
    '  vec2 p = mix(p0, p1, aCorner.x) + vec2(-dir.y, dir.x) * (aCorner.y * reach);',
    '  gl_Position = (a < 0.004 || len < 0.5) ? vec4(2.0, 2.0, 0.0, 1.0) : vec4(p.x * uScreen.x, -p.y * uScreen.y, 0.0, 1.0);',
    '  vColor = vec4(col.rgb, a);',
    '  vLine = vec3(aCorner.y * reach, aCorner.x * len, halfWidth);',
    '  vDash = (kind == 3u || kind == 5u) ? 1.0 : 0.0;',
    '}'
  ].join('\n');

  var EDGE_FS = [
    '#version 300 es',
    'precision highp float;',
    'in vec4 vColor;',
    'in vec3 vLine;',       // across px, along px, half width
    'flat in float vDash;',
    'uniform vec4 uEdge2;',
    'out vec4 outColor;',
    'void main() {',
    '  float px = uEdge2.x;',
    '  float cov = clamp((vLine.z - abs(vLine.x)) / px + 0.5, 0.0, 1.0);',
    '  if (vDash > 0.5) {',
    '    float phase = abs(fract(vLine.y / 9.0) - 0.5) * 9.0;',
    '    cov *= clamp((2.6 - phase) / px + 0.5, 0.0, 1.0);',
    '  }',
    '  outColor = vec4(vColor.rgb, 1.0) * (vColor.a * cov);',
    '}'
  ].join('\n');

  var COMMON_UNIFORMS = ['uPos', 'uMeta', 'uState', 'uView', 'uScreen', 'uAnim', 'uTime'];
  var NODE_UNIFORMS = COMMON_UNIFORMS.concat(['uColor', 'uOverlay', 'uBg', 'uRing', 'uAccent', 'uFs']);
  var EDGE_UNIFORMS = COMMON_UNIFORMS.concat(['uEdgeColor', 'uEdge', 'uEdge2', 'uEdgeMask', 'uAccent', 'uText']);

  function compileProgram(gl, vsSource, fsSource, uniforms) {
    function shader(type, source) {
      var s = gl.createShader(type);
      gl.shaderSource(s, source);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error('NtGraph shader: ' + gl.getShaderInfoLog(s));
      return s;
    }
    var program = gl.createProgram();
    var vs = shader(gl.VERTEX_SHADER, vsSource);
    var fs = shader(gl.FRAGMENT_SHADER, fsSource);
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error('NtGraph program: ' + gl.getProgramInfoLog(program));
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    var loc = { program: program };
    for (var i = 0; i < uniforms.length; i++) loc[uniforms[i]] = gl.getUniformLocation(program, uniforms[i]);
    return loc;
  }

  // ---------------------------------------------------------------------------------------------
  // Engine
  // ---------------------------------------------------------------------------------------------

  var FLAG_HOVER = 1, FLAG_SELECTED = 2, FLAG_PING = 4;
  var EDGE_PATH_BIT = 65536;
  var HI_NEIGHBOUR = 128, HI_FOCUS = 255;
  var DIM_BYTE = 30;
  var MIN_RADIUS_PX = 1.4;
  var RADIUS_ZOOM_POWER = 0.65;
  var FRAME_SAMPLES = 120;
  var ATLAS_SIZE = 2048;
  var LABEL_MIN_RADIUS = 3;
  var LABEL_MAX_CHARS = 32;
  var DIM_HOVER = 0.14, DIM_SELECTION = 0.42, DIM_NEIGHBOURHOOD = 0.86;

  function smoothstep(lo, hi, v) {
    var t = clamp((v - lo) / (hi - lo), 0, 1);
    return t * t * (3 - 2 * t);
  }

  function easeInOut(t) { return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2; }

  function makeBuffer(gl, data, usage) {
    var b = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, b);
    gl.bufferData(gl.ARRAY_BUFFER, data, usage);
    return b;
  }

  function makeTexture(gl, unit, internal, height, type, data) {
    var t = gl.createTexture();
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texStorage2D(gl.TEXTURE_2D, 1, internal, TEX_W, height);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, TEX_W, height, gl.RGBA, type, data);
    return t;
  }

  function makeVao(gl, quad, instances, components) {
    var vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, instances);
    gl.enableVertexAttribArray(1);
    gl.vertexAttribIPointer(1, components, gl.UNSIGNED_INT, 0, 0);
    gl.vertexAttribDivisor(1, 1);
    gl.bindVertexArray(null);
    return vao;
  }

  function Engine(canvas, options) {
    var o = options || {};
    var self = this;
    this.canvas = canvas;
    this.ok = false;
    // Milliseconds since navigation start at which the current data set was first drawn.
    this.firstFrameAt = 0;
    this._opts = {
      labels: o.labels !== false,
      interactive: o.interactive !== false,
      layout: o.layout !== false,
      cache: o.cache !== false,
      maxLabels: o.maxLabels || 0,
      adaptive: o.adaptive !== false
    };
    this._pad = { top: 48, right: 48, bottom: 48, left: 48 };
    if (o.padding !== undefined) this._readPadding(o.padding);
    this._colorBy = o.colorBy || 'kind';
    this._listeners = {};
    this._graph = null;
    this._n = 0;
    this._m = 0;
    this._texH = 1;
    this._worker = null;
    this._layoutRunning = false;
    this._paused = false;
    this._cacheKey = null;
    this._layoutDirty = false;

    this._cam = { x: 0, y: 0, z: 1 };
    this._zoomTarget = 1;
    this._zoomFit = 1;
    this._zoomAnim = false;
    this._anchor = { sx: 0, sy: 0, wx: 0, wy: 0 };
    this._fly = { on: false, x0: 0, y0: 0, z0: 1, x1: 0, y1: 0, z1: 1, t: 0, dur: 1, lift: 0 };
    this._follow = { on: false, x: 0, y: 0, z: 1 };
    this._fitTmp = { x: 0, y: 0, z: 1 };
    this._autoFit = true;
    this._inertia = { on: false, vx: 0, vy: 0 };
    this._cssW = 0;
    this._cssH = 0;
    this._pxW = 1;
    this._pxH = 1;
    this._dpr = 1;
    this._renderScale = 1;
    this._slowMs = 0;
    this._dtAvg = 16.7;
    this._probeFrames = -1;
    this._probeSum = 0;
    this._scaleBefore = 0;
    this._scalePrev = 1;
    this._scaleLocked = false;
    this._applyRenderScale = false;
    this._sized = false;
    this._labelBudget = 40;
    this._labPlaced = 0;
    this._radiusScale = 1;

    this._posT = 1;
    this._posDur = 32;
    this._lastTickAt = 0;
    this._filter = {};
    this._filterMix = 1;
    this._edgeMask = 63;
    this._minWeight = 0;
    this._focusMix = 0;
    this._focusTarget = 0;
    this._dimAlpha = DIM_HOVER;
    this._dimTarget = DIM_HOVER;
    this._hover = -1;
    this._sel = -1;
    this._ping = -1;
    this._pingT = 1;
    this._timeCut = 1e9;
    this._timeFade = 1;
    this._pathLen = 0;
    this._markCount = 0;
    this._hiCount = 0;
    this._ovNodeCount = 0;
    this._ovEdgeCount = 0;
    this._forcedCount = 0;
    this._gridDirty = true;

    this._pointers = [{ id: -1, x: 0, y: 0 }, { id: -1, x: 0, y: 0 }];
    this._gesture = { mode: '', node: -1, downX: 0, downY: 0, lastX: 0, lastY: 0, lastT: 0, moved: false, dist: 1, zoom: 1, wx: 0, wy: 0 };

    this._raf = 0;
    this._dirty = false;
    this._lastFrame = 0;
    this._suspended = false;
    this._suspendedLayout = false;
    this._lost = false;
    this._destroyed = false;
    this._frameTimes = new Float32Array(FRAME_SAMPLES);
    this._frameSort = new Float32Array(FRAME_SAMPLES);
    this._frameCount = 0;
    this._frameIdx = 0;
    this._cpuSum = 0;
    this._cpuFrames = 0;
    this._lastFpsEmit = 0;
    this._fpsPayload = { fps: 0, median: 0, p95: 0, cpu: 0, frames: 0, idle: true, renderScale: 1 };
    this._hoverPayload = { id: -1, label: '', kind: 0, x: 0, y: 0 };
    this._stats = { nodes: 0, edges: 0, visibleNodes: 0, visibleEdges: 0, kinds: new Uint32Array(6), visibleKinds: new Uint32Array(6) };
    this._layoutPayload = { running: false, alpha: 0, tick: 0, ms: 0, cached: false };
    this._edgeColors = new Float32Array(24);
    this._theme = null;

    var mq = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;
    this._motionQuery = mq;
    this._reduced = o.reducedMotion !== undefined ? !!o.reducedMotion : !!(mq && mq.matches);
    this._forcedMotion = o.reducedMotion !== undefined;

    this._frame = this._frame.bind(this);
    this._onWorkerMessage = this._onWorkerMessage.bind(this);
    this._handlers = {
      down: this._onPointerDown.bind(this),
      move: this._onPointerMove.bind(this),
      up: this._onPointerUp.bind(this),
      leave: this._onPointerLeave.bind(this),
      wheel: this._onWheel.bind(this),
      dbl: this._onDoubleClick.bind(this),
      key: this._onKeyDown.bind(this),
      lost: function (e) { e.preventDefault(); self._lost = true; if (self._raf) { cancelAnimationFrame(self._raf); self._raf = 0; } },
      restored: function () { self._lost = false; if (self._initGL()) { if (self._graph) self._allocGL(); self._invalidate(); } },
      windowResize: function () { self._applySize(); },
      pageHide: function () { self._persistLayout(); },
      motion: function (e) { if (!self._forcedMotion) self._reduced = e.matches; },
      fonts: function () { self._resetAtlas(); self._invalidate(); }
    };

    this._readTheme();
    canvas.style.touchAction = 'none';
    if (!canvas.hasAttribute('tabindex')) canvas.tabIndex = 0;
    this._setupOverlay();
    if (!this._initGL()) {
      // Without WebGL2 the instance still answers search, filters, statistics and neighbour queries, so
      // the host page can present the same data as a list.
      if (o.unsupportedMessage !== false) this._showUnsupported();
      if (o.data) this.setData(o.data);
      return;
    }
    this.ok = true;

    canvas.addEventListener('webglcontextlost', this._handlers.lost);
    canvas.addEventListener('webglcontextrestored', this._handlers.restored);
    if (this._opts.interactive) {
      canvas.style.cursor = 'grab';
      canvas.addEventListener('pointerdown', this._handlers.down);
      canvas.addEventListener('pointermove', this._handlers.move);
      canvas.addEventListener('pointerup', this._handlers.up);
      canvas.addEventListener('pointercancel', this._handlers.up);
      canvas.addEventListener('pointerleave', this._handlers.leave);
      canvas.addEventListener('wheel', this._handlers.wheel, { passive: false });
      canvas.addEventListener('dblclick', this._handlers.dbl);
      canvas.addEventListener('keydown', this._handlers.key);
    }
    window.addEventListener('resize', this._handlers.windowResize);
    window.addEventListener('pagehide', this._handlers.pageHide);
    if (mq && mq.addEventListener) mq.addEventListener('change', this._handlers.motion);
    if (document.fonts && document.fonts.addEventListener) document.fonts.addEventListener('loadingdone', this._handlers.fonts);

    this._resizeObserver = new ResizeObserver(function (entries) {
      var rect = entries[entries.length - 1].contentRect;
      self._cssW = rect.width;
      self._cssH = rect.height;
      self._applySize();
    });
    this._resizeObserver.observe(canvas);

    if (o.data) this.setData(o.data);
  }

  var P = Engine.prototype;

  P._readPadding = function (value) {
    var p = this._pad;
    if (typeof value === 'number') {
      p.top = p.right = p.bottom = p.left = value;
    } else if (value) {
      if (value.top !== undefined) p.top = value.top;
      if (value.right !== undefined) p.right = value.right;
      if (value.bottom !== undefined) p.bottom = value.bottom;
      if (value.left !== undefined) p.left = value.left;
    }
  };

  P._emit = function (type, payload) {
    var list = this._listeners[type];
    if (!list) return;
    for (var i = 0; i < list.length; i++) list[i](payload);
  };

  P._readTheme = function () {
    var cs = getComputedStyle(this.canvas);
    function v(name, fallback) { return parseColor(cs.getPropertyValue(name), fallback); }
    function mix(a, b, t) { return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]; }
    var t = {
      kind: [v('--k-note', '#818cf8'), v('--k-person', '#60a5fa'), v('--k-org', '#f59e0b'), v('--k-topic', '#34d399'),
        v('--k-project', '#2dd4bf'), v('--k-tag', '#f472b6')],
      accent: v('--accent-1', '#6366f1'),
      accent2: v('--accent-2', '#a78bfa'),
      text: v('--text', '#e8ebf5'),
      text2: v('--text-2', '#a0a8c8'),
      text3: v('--text-3', '#6a7196'),
      bg: v('--bg', '#050818')
    };
    // Group, owner and project colouring needs more hues than there are tokens: lighter and darker
    // variants of the same tokens keep the palette inside the design system.
    var base = t.kind.concat([t.accent2, v('--success', '#22c55e'), v('--danger', '#ef4444'), t.accent]);
    t.palette = base.concat(base.map(function (c) { return mix(c, t.text, 0.42); }), base.map(function (c) { return mix(c, t.bg, 0.38); }));
    t.muted = mix(t.text3, t.bg, 0.25);
    this._theme = t;
    var ec = this._edgeColors;
    var edge = [[t.kind[K_NOTE], 0.34], [t.text2, 0.17], [t.kind[K_TOPIC], 0.24], [t.text3, 0.2], [t.kind[K_PROJECT], 0.42], [t.kind[K_PROJECT], 0.6]];
    for (var i = 0; i < 6; i++) {
      ec[i * 4] = edge[i][0][0];
      ec[i * 4 + 1] = edge[i][0][1];
      ec[i * 4 + 2] = edge[i][0][2];
      ec[i * 4 + 3] = edge[i][1];
    }
  };

  P._setupOverlay = function () {
    if (!this._opts.labels) return;
    var parent = this.canvas.parentElement;
    if (!parent) return;
    if (getComputedStyle(parent).position === 'static') parent.style.position = 'relative';
    var over = document.createElement('canvas');
    over.setAttribute('aria-hidden', 'true');
    over.style.cssText = 'position:absolute;pointer-events:none;';
    this._labelCanvas = over;
    this._lctx = over.getContext('2d');
    this._atlas = document.createElement('canvas');
    this._atlas.width = ATLAS_SIZE;
    this._atlas.height = ATLAS_SIZE;
    this._actx = this._atlas.getContext('2d');
    this._labelDpr = 1;
    this._atlasX = 0;
    this._atlasY = 0;
    this._atlasFull = false;
    parent.insertBefore(over, this.canvas.nextSibling);
  };

  P._showUnsupported = function () {
    var ctx = this._lctx;
    if (!ctx) return;
    var over = this._labelCanvas;
    over.style.cssText = 'position:absolute;inset:0;width:100%;height:100%;pointer-events:none;';
    over.width = 640;
    over.height = 120;
    ctx.fillStyle = cssColor(this._theme.text2, 1);
    ctx.font = '600 22px Manrope, system-ui, sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText('Graf wymaga WebGL2, którego ta przeglądarka nie udostępnia.', 320, 64);
  };

  P._initGL = function () {
    var gl = this.canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false });
    if (!gl) return false;
    this._gl = gl;
    this._nodeProg = compileProgram(gl, NODE_VS, NODE_FS, NODE_UNIFORMS);
    this._edgeProg = compileProgram(gl, EDGE_VS, EDGE_FS, EDGE_UNIFORMS);
    this._nodeQuad = makeBuffer(gl, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    this._edgeQuad = makeBuffer(gl, new Float32Array([0, -1, 1, -1, 0, 1, 1, 1]), gl.STATIC_DRAW);
    gl.disable(gl.DEPTH_TEST);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.clearColor(0, 0, 0, 0);
    var programs = [this._nodeProg, this._edgeProg];
    for (var i = 0; i < 2; i++) {
      gl.useProgram(programs[i].program);
      gl.uniform1i(programs[i].uPos, 0);
      gl.uniform1i(programs[i].uMeta, 1);
      gl.uniform1i(programs[i].uState, 2);
    }
    gl.useProgram(this._nodeProg.program);
    gl.uniform1i(this._nodeProg.uColor, 3);
    this._texPos = null;
    return true;
  };

  // GPU resources that depend on the loaded graph; also the whole restore path after a context loss.
  P._allocGL = function () {
    var gl = this._gl, h = this._texH;
    this._freeGLData();
    this._texPos = makeTexture(gl, 0, gl.RGBA32F, h, gl.FLOAT, this._posData);
    this._texMeta = makeTexture(gl, 1, gl.RGBA32F, h, gl.FLOAT, this._metaData);
    this._texState = makeTexture(gl, 2, gl.RGBA8, h, gl.UNSIGNED_BYTE, this._stateData);
    this._texColor = makeTexture(gl, 3, gl.RGBA8, h, gl.UNSIGNED_BYTE, this._colorData);
    this._nodeBuf = makeBuffer(gl, this._nodeInst, gl.STATIC_DRAW);
    this._edgeBuf = makeBuffer(gl, this._edgeInst, gl.STATIC_DRAW);
    this._ovNodeBuf = makeBuffer(gl, this._ovNodeInst, gl.DYNAMIC_DRAW);
    this._ovEdgeBuf = makeBuffer(gl, this._ovEdgeInst, gl.DYNAMIC_DRAW);
    this._nodeVao = makeVao(gl, this._nodeQuad, this._nodeBuf, 2);
    this._edgeVao = makeVao(gl, this._edgeQuad, this._edgeBuf, 3);
    this._ovNodeVao = makeVao(gl, this._nodeQuad, this._ovNodeBuf, 2);
    this._ovEdgeVao = makeVao(gl, this._edgeQuad, this._ovEdgeBuf, 3);
  };

  P._freeGLData = function () {
    var gl = this._gl;
    if (!gl || !this._texPos || this._lost) return;
    gl.deleteTexture(this._texPos);
    gl.deleteTexture(this._texMeta);
    gl.deleteTexture(this._texState);
    gl.deleteTexture(this._texColor);
    gl.deleteBuffer(this._nodeBuf);
    gl.deleteBuffer(this._edgeBuf);
    gl.deleteBuffer(this._ovNodeBuf);
    gl.deleteBuffer(this._ovEdgeBuf);
    gl.deleteVertexArray(this._nodeVao);
    gl.deleteVertexArray(this._edgeVao);
    gl.deleteVertexArray(this._ovNodeVao);
    gl.deleteVertexArray(this._ovEdgeVao);
    this._texPos = null;
  };

  P._uploadPositions = function () {
    var gl = this._gl;
    if (this._lost || !this._texPos) return;
    gl.activeTexture(gl.TEXTURE0);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, TEX_W, this._texH, gl.RGBA, gl.FLOAT, this._posData);
  };

  P._uploadState = function () {
    var gl = this._gl;
    if (this._lost || !this._texPos) return;
    gl.activeTexture(gl.TEXTURE2);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, TEX_W, this._texH, gl.RGBA, gl.UNSIGNED_BYTE, this._stateData);
  };

  // ----- data ----------------------------------------------------------------------------------

  P.setData = function (graph) {
    this._persistLayout();
    this._stopWorker();
    // The old textures have the old size: drop them first so nothing uploads the new arrays into them.
    this._freeGLData();
    var n = graph.nodeCount, m = graph.edgeCount, i, k;
    this._graph = graph;
    this._n = n;
    this._m = m;
    var h = this._texH = Math.max(1, Math.ceil(n / TEX_W));
    var texels = TEX_W * h;
    this._posData = new Float32Array(texels * 4);
    this._metaData = new Float32Array(texels * 4);
    this._stateData = new Uint8Array(texels * 4);
    this._colorData = new Uint8Array(texels * 4);

    var degree = graph.degree;
    if (!degree) {
      degree = new Uint32Array(n);
      for (k = 0; k < m; k++) { degree[graph.edges[k * 2]]++; degree[graph.edges[k * 2 + 1]]++; }
    }
    this._degree = degree;
    var weight = graph.weight;
    if (!weight) {
      weight = new Float32Array(n);
      var top = 1;
      for (i = 0; i < n; i++) if (degree[i] > top) top = degree[i];
      for (i = 0; i < n; i++) weight[i] = Math.sqrt(degree[i] / top);
    }
    this._weight = weight;
    this._time = graph.time || new Uint16Array(n);
    this._groupCount = 1;
    this._group = graph.group || new Uint16Array(n);
    for (i = 0; i < n; i++) if (this._group[i] + 1 > this._groupCount) this._groupCount = this._group[i] + 1;

    var radius = this._radius = new Float32Array(n);
    var maxRadius = 0;
    for (i = 0; i < n; i++) {
      var r = Math.min(22, 2.2 + 0.95 * Math.sqrt(degree[i]));
      if (graph.kind[i] === K_PROJECT) r = Math.min(26, r * 1.35 + 2);
      radius[i] = r;
      if (r > maxRadius) maxRadius = r;
      this._metaData[i * 4] = r;
      this._metaData[i * 4 + 1] = this._time[i];
      this._metaData[i * 4 + 2] = weight[i];
      this._metaData[i * 4 + 3] = graph.kind[i];
      this._stateData[i * 4] = 255;
      this._stateData[i * 4 + 1] = 255;
    }
    this._maxRadius = maxRadius;

    // Big nodes are drawn last (on top) and considered first for labels: one ordering serves both.
    var rank = this._rank = new Int32Array(n);
    for (i = 0; i < n; i++) rank[i] = i;
    rank.sort(function (a, b) { return radius[b] - radius[a] || weight[b] - weight[a] || a - b; });
    this._rankOf = new Int32Array(n);
    this._drawOrder = new Int32Array(n);
    this._nodeInst = new Uint32Array(n * 2);
    for (k = 0; k < n; k++) {
      this._rankOf[rank[k]] = k;
      this._nodeInst[(n - 1 - k) * 2] = rank[k];
      this._drawOrder[rank[k]] = n - 1 - k;
    }
    this._edgeInst = new Uint32Array(Math.max(1, m) * 3);
    var edgeKind = graph.edgeKind, edgeWeight = graph.edgeWeight;
    for (k = 0; k < m; k++) {
      this._edgeInst[k * 3] = graph.edges[k * 2];
      this._edgeInst[k * 3 + 1] = graph.edges[k * 2 + 1];
      this._edgeInst[k * 3 + 2] = (edgeKind ? edgeKind[k] : 0) | ((edgeWeight ? edgeWeight[k] : 160) << 8);
    }
    this._ovNodeInst = new Uint32Array((n + 4) * 2);
    this._ovEdgeInst = new Uint32Array((m + 4) * 3);
    this._adj = buildAdjacency(n, m, graph.edges);

    this._pass = new Uint8Array(n);
    this._mark = new Uint8Array(n);
    this._hiList = new Int32Array(n);
    this._bfsPrev = new Int32Array(n);
    this._bfsEdge = new Int32Array(n);
    this._bfsQueue = new Int32Array(n);
    this._bfsDepth = new Uint8Array(n);
    this._path = new Int32Array(n);
    this._pathEdges = new Int32Array(n);
    this._marks = new Int32Array(64);
    this._forced = new Int32Array(48);
    this._pinned = new Uint8Array(n);
    var cells = this._gridN = clamp(Math.ceil(Math.sqrt(n / 2)), 4, 256);
    this._gridStart = new Int32Array(cells * cells + 1);
    this._gridFill = new Int32Array(cells * cells);
    this._gridCell = new Int32Array(n);
    this._gridItems = new Int32Array(n);
    this._gridBox = { x: 0, y: 0, cell: 1 };
    this._gridDirty = true;

    this._labAlpha = new Float32Array(n);
    this._labIn = new Uint8Array(n);
    this._labWant = new Uint8Array(n);
    this._labSlot = new Uint8Array(n);
    this._slotX = new Uint16Array(n);
    this._slotY = new Uint16Array(n);
    this._slotW = new Uint16Array(n);
    this._labActive = new Int32Array(1024);
    this._labActiveCount = 0;
    this._labCand = new Int32Array(512);
    this._labRects = new Float32Array(4 * 512);
    this._resetAtlas();
    this._norm = null;

    this._hover = -1;
    this._sel = -1;
    this._ping = -1;
    this._pathLen = 0;
    this._markCount = 0;
    this._hiCount = 0;
    this._ovNodeCount = 0;
    this._ovEdgeCount = 0;
    this._forcedCount = 0;
    this._focusMix = 0;
    this._focusTarget = 0;

    var span = (graph.timeMax || 0) - (graph.timeMin || 0);
    this._timeFade = Math.max(1, span * 0.02);

    this._cacheKey = this._opts.cache ? cacheKey(graph) : null;
    var cached = false;
    if (graph.positions && graph.positions.length >= n * 2) {
      for (i = 0; i < n; i++) {
        this._posData[i * 4] = this._posData[i * 4 + 2] = graph.positions[i * 2];
        this._posData[i * 4 + 1] = this._posData[i * 4 + 3] = graph.positions[i * 2 + 1];
      }
      cached = true;
    } else {
      cached = loadLayout(this._cacheKey, this._posData, n);
      if (!cached) seedPositions({ nodeCount: n, group: this._group, seed: graph.seed }, this._posData);
    }
    this._posT = 1;
    this._layoutDirty = false;
    this._layoutPayload.cached = cached;

    this.firstFrameAt = 0;
    this._frameCount = 0;
    this._frameIdx = 0;
    this._renderScale = 1;
    this._scaleLocked = false;
    this._probeFrames = -1;
    this._slowMs = 0;
    this._dtAvg = 16.7;
    this._fillColors();
    this._applyFilter(false);
    if (this.ok) this._allocGL();
    this._autoFit = true;
    this._fly.on = false;
    this._follow.on = false;
    this._inertia.on = false;
    this._zoomAnim = false;
    if (this._cssW > 0) this._snapFit();
    if (this.ok && this._opts.layout && n > 1) this._startWorker(cached);
    this._invalidate();
    // Fold the labels while nothing else is happening, so even the first keystroke of a search is instant.
    var self = this;
    (window.requestIdleCallback || setTimeout)(function () { if (self._graph === graph) self._searchIndex(); });
    return this;
  };

  P._fillColors = function () {
    var g = this._graph, n = this._n, t = this._theme, out = this._colorData, mode = this._colorBy;
    var palette = t.palette, count = palette.length;
    for (var i = 0; i < n; i++) {
      var c;
      if (mode === 'group') c = palette[this._group[i] % count];
      else if (mode === 'owner') c = (g.owner && g.owner[i] !== NO_OWNER) ? palette[g.owner[i] % count] : t.muted;
      else if (mode === 'project') c = (g.project && g.project[i] >= 0) ? palette[g.project[i] % count] : t.muted;
      else c = t.kind[g.kind[i]] || t.text3;
      out[i * 4] = c[0] * 255;
      out[i * 4 + 1] = c[1] * 255;
      out[i * 4 + 2] = c[2] * 255;
      out[i * 4 + 3] = 255;
    }
  };

  // ----- layout worker --------------------------------------------------------------------------

  P._startWorker = function (cached) {
    var g = this._graph, n = this._n, m = this._m;
    var pos = new Float32Array(n * 2);
    for (var i = 0; i < n; i++) { pos[i * 2] = this._posData[i * 4 + 2]; pos[i * 2 + 1] = this._posData[i * 4 + 3]; }
    var w = this._worker = createLayoutWorker();
    w.onmessage = this._onWorkerMessage;
    var edges = new Uint32Array(g.edges.subarray(0, m * 2));
    var kinds = g.edgeKind ? new Uint8Array(g.edgeKind.subarray(0, m)) : new Uint8Array(m);
    var groups = new Uint16Array(this._group);
    // A remembered layout only relaxes; a fresh one starts hot. Reduced motion computes silently.
    w.postMessage({
      type: 'init', n: n, m: m, groupCount: this._groupCount, pos: pos, edges: edges, edgeKind: kinds, group: groups,
      alpha: cached ? (this._reduced ? 0 : 0.04) : 1, settle: this._reduced && !cached
    }, w instanceof Worker ? [pos.buffer, edges.buffer, kinds.buffer, groups.buffer] : undefined);
    this._layoutRunning = true;
    this._paused = false;
    this._lastTickAt = 0;
    this._emitLayout(cached ? 0.04 : 1, 0, 0);
  };

  P._stopWorker = function () {
    if (!this._worker) return;
    this._worker.onmessage = null;
    this._worker.terminate();
    this._worker = null;
    this._layoutRunning = false;
  };

  P._emitLayout = function (alpha, tick, ms) {
    var p = this._layoutPayload;
    p.running = this._layoutRunning && !this._paused;
    p.alpha = alpha;
    p.tick = tick;
    p.ms = ms;
    this._emit('layout', p);
  };

  P._onWorkerMessage = function (event) {
    var msg = event.data;
    if (msg.type !== 'tick' || !this._graph || msg.pos.length !== this._n * 2) return;
    var n = this._n, d = this._posData, buf = msg.pos, t = this._posT, i, o;
    var jump = this._reduced || this._lastTickAt === 0;
    // Whatever is on screen right now becomes the start of the next interpolation segment, so a tick
    // that arrives early or late never makes nodes jump.
    for (i = 0; i < n; i++) {
      o = i * 4;
      d[o] += (d[o + 2] - d[o]) * t;
      d[o + 1] += (d[o + 3] - d[o + 1]) * t;
      d[o + 2] = buf[i * 2];
      d[o + 3] = buf[i * 2 + 1];
      if (jump) { d[o] = d[o + 2]; d[o + 1] = d[o + 3]; }
    }
    var held = this._gesture.mode === 'node' && this._gesture.moved ? this._gesture.node : -1;
    if (held >= 0) {
      o = held * 4;
      d[o] = d[o + 2] = this._gesture.wx;
      d[o + 1] = d[o + 3] = this._gesture.wy;
    }
    var now = performance.now();
    if (this._lastTickAt > 0) this._posDur = clamp(this._posDur * 0.7 + (now - this._lastTickAt) * 0.3, 16, 140);
    this._lastTickAt = now;
    this._posT = jump ? 1 : 0;
    this._uploadPositions();
    this._gridDirty = true;
    this._layoutDirty = true;
    this._worker.postMessage({ type: 'buf', pos: buf }, this._worker instanceof Worker ? [buf.buffer] : undefined);
    if (this._autoFit && this._cssW > 0) {
      this._computeFit(this._follow);
      this._follow.on = true;
      if (this._reduced) this._snapFit();
    }
    if (msg.done) {
      this._layoutRunning = false;
      this._persistLayout();
    } else {
      this._layoutRunning = true;
    }
    this._emitLayout(msg.alpha, msg.tick, msg.ms);
    this._invalidate();
  };

  P._persistLayout = function () {
    if (!this._layoutDirty || !this._cacheKey || !this._graph) return;
    saveLayout(this._cacheKey, this._posData, this._n);
    this._layoutDirty = false;
  };

  // ----- size and camera ------------------------------------------------------------------------

  P._applySize = function () {
    if (this._destroyed || this._cssW <= 0 || this._cssH <= 0) return;
    var first = !this._sized;
    this._sized = true;
    var dpr = Math.min(2, window.devicePixelRatio || 1);
    this._dpr = dpr;
    var w = Math.max(1, Math.round(this._cssW * dpr * this._renderScale));
    var h = Math.max(1, Math.round(this._cssH * dpr * this._renderScale));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    this._pxW = w;
    this._pxH = h;
    var over = this._labelCanvas;
    if (over) {
      var lw = Math.round(this._cssW * dpr), lh = Math.round(this._cssH * dpr);
      if (over.width !== lw || over.height !== lh) {
        over.width = lw;
        over.height = lh;
      }
      over.style.left = this.canvas.offsetLeft + 'px';
      over.style.top = this.canvas.offsetTop + 'px';
      over.style.width = this._cssW + 'px';
      over.style.height = this._cssH + 'px';
      if (this._labelDpr !== dpr) { this._labelDpr = dpr; this._resetAtlas(); }
    }
    this._labelBudget = this._opts.maxLabels || clamp(Math.round(this._cssW * this._cssH / 20000), 6, 90);
    if (this._graph) {
      if (first || this._autoFit) this._snapFit();
      // A resized canvas is cleared by the browser: draw in the same task so no blank frame shows.
      this._frameNow();
    }
  };

  P._computeFit = function (out) {
    var n = this._n, d = this._posData, st = this._stateData, cut = this._timeCut + this._timeFade;
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (var i = 0; i < n; i++) {
      if (st[i * 4 + 1] === 0 || this._time[i] > cut) continue;
      var x = d[i * 4 + 2], y = d[i * 4 + 3];
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
    if (minX > maxX) { out.x = 0; out.y = 0; out.z = this._cam.z; return; }
    this._frameBox(minX, minY, maxX, maxY, 0, 3, out);
    this._zoomFit = out.z;
  };

  // Camera that shows a world box inside the padded part of the canvas (floating controls cover the rest).
  P._frameBox = function (minX, minY, maxX, maxY, extra, maxZoom, out) {
    var p = this._pad;
    var w = Math.max(40, this._cssW - p.left - p.right - extra * 2), h = Math.max(40, this._cssH - p.top - p.bottom - extra * 2);
    out.z = clamp(Math.min(w / Math.max(maxX - minX, 40), h / Math.max(maxY - minY, 40)), 0.004, maxZoom);
    out.x = (minX + maxX) * 0.5 + (p.right - p.left) * 0.5 / out.z;
    out.y = (minY + maxY) * 0.5 + (p.bottom - p.top) * 0.5 / out.z;
  };

  P._snapFit = function () {
    this._computeFit(this._fitTmp);
    this._cam.x = this._fitTmp.x;
    this._cam.y = this._fitTmp.y;
    this._cam.z = this._zoomTarget = this._fitTmp.z;
    this._follow.on = false;
  };

  P._flyTo = function (x, y, z, animate, duration) {
    var cam = this._cam, f = this._fly;
    this._inertia.on = false;
    this._zoomAnim = false;
    this._follow.on = false;
    z = clamp(z, this._zoomFit * 0.25, Math.max(6, this._zoomFit * 40));
    if (animate === false || this._reduced) {
      cam.x = x; cam.y = y; cam.z = this._zoomTarget = z;
      f.on = false;
      this._invalidate();
      return;
    }
    f.x0 = cam.x; f.y0 = cam.y; f.z0 = cam.z;
    f.x1 = x; f.y1 = y; f.z1 = z;
    var dist = Math.sqrt((x - cam.x) * (x - cam.x) + (y - cam.y) * (y - cam.y)) * Math.min(cam.z, z);
    var view = Math.max(200, Math.min(this._cssW, this._cssH));
    // A long hop pulls the camera back mid-flight, so the eye keeps its bearings.
    f.lift = clamp((dist / view - 0.8) * 0.22, 0, 0.6);
    f.dur = duration || 320 + Math.min(420, dist * 0.18);
    f.t = 0;
    f.on = true;
    this._invalidate();
  };

  P._stepCamera = function (dt) {
    var cam = this._cam, f = this._fly, active = false, k;
    if (f.on) {
      f.t += dt / f.dur;
      var t = f.t >= 1 ? 1 : f.t;
      var e = easeInOut(t);
      cam.x = f.x0 + (f.x1 - f.x0) * e;
      cam.y = f.y0 + (f.y1 - f.y0) * e;
      cam.z = Math.exp(Math.log(f.z0) + (Math.log(f.z1) - Math.log(f.z0)) * e) * (1 - f.lift * Math.sin(Math.PI * t));
      this._zoomTarget = cam.z;
      if (t >= 1) f.on = false; else active = true;
      return active;
    }
    var fol = this._follow;
    if (fol.on && this._autoFit) {
      k = 1 - Math.exp(-dt / 240);
      cam.x += (fol.x - cam.x) * k;
      cam.y += (fol.y - cam.y) * k;
      cam.z = Math.exp(Math.log(cam.z) + (Math.log(fol.z) - Math.log(cam.z)) * k);
      this._zoomTarget = cam.z;
      var off = (Math.abs(fol.x - cam.x) + Math.abs(fol.y - cam.y)) * cam.z;
      if (off < 0.3 && Math.abs(fol.z / cam.z - 1) < 0.002) fol.on = false; else active = true;
    }
    if (this._zoomAnim) {
      var lz = Math.log(cam.z), lt = Math.log(this._zoomTarget);
      k = 1 - Math.exp(-dt / 55);
      if (Math.abs(lt - lz) < 0.0015) { cam.z = this._zoomTarget; this._zoomAnim = false; } else { cam.z = Math.exp(lz + (lt - lz) * k); active = true; }
      var a = this._anchor;
      cam.x = a.wx - (a.sx - this._cssW * 0.5) / cam.z;
      cam.y = a.wy - (a.sy - this._cssH * 0.5) / cam.z;
    }
    var inr = this._inertia;
    if (inr.on) {
      cam.x -= inr.vx * dt / cam.z;
      cam.y -= inr.vy * dt / cam.z;
      k = Math.exp(-dt / 260);
      inr.vx *= k;
      inr.vy *= k;
      if (Math.abs(inr.vx) + Math.abs(inr.vy) < 0.012) inr.on = false; else active = true;
    }
    return active;
  };

  P._zoomAt = function (factor, sx, sy, smooth) {
    var cam = this._cam, a = this._anchor;
    this._fly.on = false;
    this._follow.on = false;
    this._inertia.on = false;
    this._autoFit = false;
    a.sx = sx;
    a.sy = sy;
    a.wx = cam.x + (sx - this._cssW * 0.5) / cam.z;
    a.wy = cam.y + (sy - this._cssH * 0.5) / cam.z;
    this._zoomTarget = clamp(this._zoomTarget * factor, this._zoomFit * 0.25, Math.max(6, this._zoomFit * 40));
    if (!smooth || this._reduced) {
      cam.z = this._zoomTarget;
      cam.x = a.wx - (sx - this._cssW * 0.5) / cam.z;
      cam.y = a.wy - (sy - this._cssH * 0.5) / cam.z;
      this._zoomAnim = false;
    } else {
      this._zoomAnim = true;
    }
    this._invalidate();
  };

  // ----- frame ----------------------------------------------------------------------------------

  P._invalidate = function () {
    this._dirty = true;
    if (!this._raf && !this._lost && !this._destroyed && !this._suspended && this.ok) this._raf = requestAnimationFrame(this._frame);
  };

  P._frameNow = function () {
    if (this._suspended) return;
    if (this._raf) { cancelAnimationFrame(this._raf); this._raf = 0; }
    this._lastFrame = 0;
    this._frame(performance.now());
  };

  P._frame = function (now) {
    this._raf = 0;
    if (this._lost || this._destroyed || this._suspended || !this._graph) return;
    var continuing = this._lastFrame > 0;
    var dt = continuing ? now - this._lastFrame : 16.7;
    if (continuing) {
      this._frameTimes[this._frameIdx] = dt;
      this._frameIdx = (this._frameIdx + 1) % FRAME_SAMPLES;
      if (this._frameCount < FRAME_SAMPLES) this._frameCount++;
    }
    var raw = dt;
    if (dt > 64) dt = 64;
    var t0 = performance.now();
    this._dirty = false;
    var more = this._stepCamera(dt);
    var instant = this._reduced;

    if (this._posT < 1) {
      this._posT = instant ? 1 : Math.min(1, this._posT + dt / this._posDur);
      if (this._posT < 1) more = true;
    }
    if (this._filterMix < 1) {
      this._filterMix = instant ? 1 : Math.min(1, this._filterMix + dt / 200);
      if (this._filterMix < 1) more = true;
    }
    if (this._focusMix !== this._focusTarget) {
      var step = instant ? 1 : dt / 120;
      this._focusMix = this._focusTarget > this._focusMix ? Math.min(1, this._focusMix + step) : Math.max(0, this._focusMix - step);
      if (this._focusMix !== this._focusTarget) more = true;
    }
    if (this._dimAlpha !== this._dimTarget) {
      var ds = instant ? 1 : dt / 160;
      this._dimAlpha = this._dimTarget > this._dimAlpha ? Math.min(this._dimTarget, this._dimAlpha + ds) : Math.max(this._dimTarget, this._dimAlpha - ds);
      if (this._dimAlpha !== this._dimTarget) more = true;
    }
    if (this._ping >= 0) {
      this._pingT += dt / 720;
      if (this._pingT >= 1) { this._ping = -1; this._rebuildFocus(); } else more = true;
    }

    this._draw();
    if (this._lctx && this._drawLabels(dt)) more = true;
    if (this.firstFrameAt === 0) this.firstFrameAt = performance.now();

    var cpu = performance.now() - t0;
    this._cpuSum += cpu;
    this._cpuFrames++;
    if (continuing && this._opts.adaptive && !this._scaleLocked) this._adaptResolution(raw);
    if (now - this._lastFpsEmit > 500 && this._frameCount > 4) this._emitFps(now, false);

    if (more || this._dirty) {
      this._lastFrame = now;
      if (!this._raf) this._raf = requestAnimationFrame(this._frame);
    } else {
      this._lastFrame = 0;
      this._emitFps(now, true);
    }
    if (this._applyRenderScale) {
      this._applyRenderScale = false;
      this._applySize();
    }
  };

  // On a GPU that cannot hold the frame rate, trade resolution for it. Each step down is kept only when
  // it measurably helped; slowness that is not fill-rate bound (a 30 Hz display, a busy page) reverts the
  // step and stops trying.
  P._adaptResolution = function (dt) {
    if (this._probeFrames >= 0) {
      // The first two frames after a resize pay for the reallocation and say nothing about steady state.
      if (++this._probeFrames > 2) this._probeSum += dt;
      if (this._probeFrames < 14) return;
      var after = this._probeSum / (this._probeFrames - 2);
      this._probeFrames = -1;
      this._slowMs = 0;
      this._dtAvg = after;
      if (after > this._scaleBefore * 0.85) {
        this._renderScale = this._scalePrev;
        this._scaleLocked = true;
        this._applyRenderScale = true;
      }
      return;
    }
    this._dtAvg += (dt - this._dtAvg) * 0.1;
    var floor = Math.max(0.5, 0.75 / this._dpr);
    if (this._dtAvg <= 25 || this._renderScale <= floor) { this._slowMs = 0; return; }
    this._slowMs += dt;
    if (this._slowMs < 700) return;
    this._scaleBefore = this._dtAvg;
    this._scalePrev = this._renderScale;
    this._renderScale = Math.max(floor, this._renderScale - (this._dtAvg > 45 ? 0.5 : 0.25));
    this._probeFrames = 0;
    this._probeSum = 0;
    this._applyRenderScale = true;
  };

  P._emitFps = function (now, idle) {
    var count = this._frameCount, sorted = this._frameSort, p = this._fpsPayload, i;
    this._lastFpsEmit = now;
    for (i = 0; i < FRAME_SAMPLES; i++) sorted[i] = i < count ? this._frameTimes[i] : Infinity;
    sorted.sort();
    p.frames = count;
    p.median = count > 0 ? sorted[count >> 1] : 0;
    p.p95 = count > 0 ? sorted[Math.min(count - 1, Math.floor(count * 0.95))] : 0;
    p.fps = p.median > 0 ? 1000 / p.median : 0;
    p.cpu = this._cpuFrames > 0 ? this._cpuSum / this._cpuFrames : 0;
    p.idle = idle;
    p.renderScale = this._renderScale;
    this._cpuSum = 0;
    this._cpuFrames = 0;
    this._emit('fps', p);
  };

  P._setCommon = function (p) {
    var gl = this._gl, cam = this._cam;
    gl.uniform4f(p.uView, cam.x, cam.y, cam.z, this._posT);
    gl.uniform4f(p.uScreen, 2 / this._cssW, 2 / this._cssH, this._radiusScale, MIN_RADIUS_PX);
    gl.uniform4f(p.uAnim, this._filterMix, this._focusMix, this._dimAlpha, 0);
    gl.uniform2f(p.uTime, this._timeCut, this._timeFade);
  };

  P._draw = function () {
    var gl = this._gl, cam = this._cam, n = this._n, m = this._m, t = this._theme;
    gl.viewport(0, 0, this._pxW, this._pxH);
    gl.clear(gl.COLOR_BUFFER_BIT);
    if (n === 0 || this._cssW <= 0 || !this._texPos) return;
    var px = 1 / (this._dpr * this._renderScale);
    var zoomRel = cam.z / this._zoomFit;
    this._radiusScale = Math.pow(cam.z, RADIUS_ZOOM_POWER);
    var ep = this._edgeProg, np = this._nodeProg;
    var overlay = this._focusMix > 0 || this._ping >= 0;

    if (m > 0) {
      // Zoomed out: weak edges drop out and the rest thins, so 60 000 lines do not turn into a grey slab.
      var far = 1 - smoothstep(1.5, 10, zoomRel);
      var width = clamp(0.9 * Math.pow(cam.z, 0.3), 0.7, 1.8);
      gl.useProgram(ep.program);
      this._setCommon(ep);
      gl.uniform4fv(ep.uEdgeColor, this._edgeColors);
      gl.uniform4f(ep.uEdge, this._lodBase * far, this._edgeFarAlpha + (1 - this._edgeFarAlpha) * smoothstep(0.7, 3.5, zoomRel), width, this._minWeight);
      // Overview keeps every line; the closer the camera, the shorter a line must be to stay.
      var longest = Math.max(this._cssW, this._cssH) * (1.8 - 1.4 * smoothstep(1.5, 5, zoomRel));
      gl.uniform4f(ep.uEdge2, px, 0, longest, longest * 2);
      gl.uniform1ui(ep.uEdgeMask, this._edgeMask);
      gl.uniform3f(ep.uAccent, t.accent[0], t.accent[1], t.accent[2]);
      gl.uniform3f(ep.uText, t.text[0], t.text[1], t.text[2]);
      gl.bindVertexArray(this._edgeVao);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, m);
    }

    gl.useProgram(np.program);
    this._setCommon(np);
    gl.uniform1f(np.uOverlay, 0);
    gl.uniform3f(np.uBg, t.bg[0], t.bg[1], t.bg[2]);
    gl.uniform3f(np.uRing, t.text[0], t.text[1], t.text[2]);
    gl.uniform3f(np.uAccent, t.accent[0], t.accent[1], t.accent[2]);
    gl.uniform3f(np.uFs, px, this._pingT, 0);
    gl.bindVertexArray(this._nodeVao);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, n);

    if (overlay && this._ovEdgeCount > 0) {
      gl.useProgram(ep.program);
      gl.uniform4f(ep.uEdge2, px, 1, 0, 0);
      gl.bindVertexArray(this._ovEdgeVao);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this._ovEdgeCount);
    }
    if (overlay && this._ovNodeCount > 0) {
      gl.useProgram(np.program);
      gl.uniform1f(np.uOverlay, 1);
      gl.uniform3f(np.uFs, px, this._pingT, 1);
      gl.bindVertexArray(this._ovNodeVao);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this._ovNodeCount);
    }
    gl.bindVertexArray(null);
  };

  // ----- labels ---------------------------------------------------------------------------------

  // Every label is rasterised once into an atlas (halo + fill) and then blitted, which keeps the per-frame
  // cost of text at one drawImage per visible label.
  P._resetAtlas = function () {
    if (!this._actx) return;
    var ctx = this._actx, dpr = this._labelDpr;
    ctx.clearRect(0, 0, ATLAS_SIZE, ATLAS_SIZE);
    ctx.font = '600 ' + (11 * dpr) + 'px Manrope, system-ui, sans-serif';
    ctx.textBaseline = 'middle';
    ctx.lineJoin = 'round';
    ctx.lineWidth = 3 * dpr;
    ctx.strokeStyle = cssColor(this._theme.bg, 0.92);
    ctx.fillStyle = cssColor(this._theme.text, 1);
    this._atlasRow = Math.ceil(16 * dpr);
    this._atlasX = 0;
    this._atlasY = 0;
    this._atlasFull = false;
    if (this._labSlot) this._labSlot.fill(0);
  };

  P._labelSlot = function (i) {
    if (this._labSlot[i]) return true;
    if (this._atlasFull) return false;
    var ctx = this._actx, dpr = this._labelDpr, row = this._atlasRow;
    var text = this._graph.labels[i] || '';
    if (text.length > LABEL_MAX_CHARS) text = text.slice(0, LABEL_MAX_CHARS - 1) + '…';
    var w = Math.ceil(ctx.measureText(text).width + 6 * dpr);
    if (this._atlasX + w > ATLAS_SIZE) { this._atlasX = 0; this._atlasY += row; }
    if (this._atlasY + row > ATLAS_SIZE) { this._atlasFull = true; return false; }
    ctx.strokeText(text, this._atlasX + 3 * dpr, this._atlasY + row * 0.5);
    ctx.fillText(text, this._atlasX + 3 * dpr, this._atlasY + row * 0.5);
    this._slotX[i] = this._atlasX;
    this._slotY[i] = this._atlasY;
    this._slotW[i] = w;
    this._labSlot[i] = 1;
    this._atlasX += w + 2;
    return true;
  };

  // Takes only integers: a double passed to a call that is not inlined is boxed on the heap, and this runs
  // a few hundred times per frame. The screen position is recomputed here from the typed arrays instead.
  P._placeLabel = function (i, force) {
    if (!this._labelSlot(i)) return false;
    var rects = this._labRects, count = this._labPlaced;
    if (count >= 512 || (!this._labIn[i] && this._labActiveCount >= this._labActive.length)) return false;
    var d = this._posData, cam = this._cam, o = i * 4, t = this._posT;
    var sx = (d[o] + (d[o + 2] - d[o]) * t - cam.x) * cam.z + this._cssW * 0.5;
    var sy = (d[o + 1] + (d[o + 3] - d[o + 1]) * t - cam.y) * cam.z + this._cssH * 0.5;
    var r = this._radius[i] * this._radiusScale;
    if (r < MIN_RADIUS_PX) r = MIN_RADIUS_PX;
    var half = this._slotW[i] / this._labelDpr * 0.5;
    var x0 = sx - half - 2, x1 = sx + half + 2, y0 = sy + r + 1, y1 = y0 + 15;
    if (!force) {
      for (var k = 0; k < count; k++) {
        var q = k * 4;
        if (x0 < rects[q + 2] && x1 > rects[q] && y0 < rects[q + 3] && y1 > rects[q + 1]) return false;
      }
    }
    rects[count * 4] = x0;
    rects[count * 4 + 1] = y0;
    rects[count * 4 + 2] = x1;
    rects[count * 4 + 3] = y1;
    this._labPlaced = count + 1;
    this._labWant[i] = 1;
    if (!this._labIn[i]) {
      this._labIn[i] = 1;
      this._labActive[this._labActiveCount++] = i;
    }
    return true;
  };

  P._drawLabels = function (dt) {
    var ctx = this._lctx, n = this._n, cam = this._cam, d = this._posData, st = this._stateData;
    var W = this._cssW, H = this._cssH, z = cam.z, t = this._posT, rs = this._radiusScale, dpr = this._labelDpr;
    var time = this._time, radius = this._radius, cut = this._timeCut;
    var i, k, o, sx, sy, r, more = false;
    if (this._atlasFull) this._resetAtlas();
    this._labPlaced = 0;

    var focus = this._hover >= 0 ? this._hover : this._sel;
    var focusOnly = this._focusTarget === 1 && this._dimTarget < 0.3;
    if (this._focusTarget === 1) {
      for (k = 0; k < this._forcedCount; k++) {
        i = this._forced[k];
        if (st[i * 4 + 1] === 0 || time[i] > cut) continue;
        o = i * 4;
        sx = (d[o] + (d[o + 2] - d[o]) * t - cam.x) * z + W * 0.5;
        sy = (d[o + 1] + (d[o + 3] - d[o + 1]) * t - cam.y) * z + H * 0.5;
        if (sx < -60 || sx > W + 60 || sy < -30 || sy > H + 30) continue;
        this._placeLabel(i, i === focus);
      }
    }

    // Candidates come in importance order, so the scan stops at the first node too small to deserve a label.
    var rank = this._rank, cand = this._labCand, found = 0, limit = Math.min(cand.length, this._labelBudget * 3);
    for (k = 0; k < n && found < limit; k++) {
      i = rank[k];
      if (radius[i] * rs < LABEL_MIN_RADIUS) break;
      o = i * 4;
      if (st[o + 1] < 128 || time[i] > cut || this._labWant[i]) continue;
      if (focusOnly && st[o + 2] === 0) continue;
      sx = (d[o] + (d[o + 2] - d[o]) * t - cam.x) * z + W * 0.5;
      if (sx < -60 || sx > W + 60) continue;
      sy = (d[o + 1] + (d[o + 3] - d[o + 1]) * t - cam.y) * z + H * 0.5;
      if (sy < -30 || sy > H + 30) continue;
      cand[found++] = i;
    }
    // Labels already on screen claim their spot first; otherwise panning would reshuffle them every frame.
    for (var pass = 0; pass < 2; pass++) {
      for (k = 0; k < found && this._labPlaced < this._labelBudget; k++) {
        i = cand[k];
        if ((this._labAlpha[i] > 0) !== (pass === 0)) continue;
        this._placeLabel(i, false);
      }
    }

    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this._labelCanvas.width, this._labelCanvas.height);
    var active = this._labActive, row = this._atlasRow, step = this._reduced ? 1 : dt / 140, lastAlpha = 1;
    for (k = 0; k < this._labActiveCount;) {
      i = active[k];
      var want = this._labWant[i];
      var a = this._labAlpha[i];
      a = want ? Math.min(1, a + step) : Math.max(0, a - step);
      this._labAlpha[i] = a;
      this._labWant[i] = 0;
      if (a <= 0 && !want) {
        this._labIn[i] = 0;
        active[k] = active[--this._labActiveCount];
        continue;
      }
      if (a < 1 || !want) more = true;
      if (this._labSlot[i]) {
        o = i * 4;
        sx = (d[o] + (d[o + 2] - d[o]) * t - cam.x) * z + W * 0.5;
        sy = (d[o + 1] + (d[o + 3] - d[o + 1]) * t - cam.y) * z + H * 0.5;
        r = radius[i] * rs;
        if (r < MIN_RADIUS_PX) r = MIN_RADIUS_PX;
        var w = this._slotW[i];
        var ga = a * (i === focus ? 1 : 0.8);
        if (ga !== lastAlpha) { ctx.globalAlpha = ga; lastAlpha = ga; }
        ctx.drawImage(this._atlas, this._slotX[i], this._slotY[i], w, row, Math.round(sx * dpr - w * 0.5), Math.round((sy + r + 1) * dpr), w, row);
      } else {
        more = true;
      }
      k++;
    }
    ctx.globalAlpha = 1;
    return more;
  };

  // ----- picking --------------------------------------------------------------------------------

  // Uniform grid over the current positions, rebuilt by counting sort only when a pointer needs it.
  P._buildGrid = function () {
    var n = this._n, d = this._posData, cells = this._gridN, start = this._gridStart, fill = this._gridFill;
    var cellOf = this._gridCell, items = this._gridItems, i, c;
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (i = 0; i < n; i++) {
      var x = d[i * 4 + 2], y = d[i * 4 + 3];
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
    var cell = Math.max(maxX - minX, maxY - minY, 1) / cells * 1.0001;
    start.fill(0);
    fill.fill(0);
    for (i = 0; i < n; i++) {
      var gx = Math.min(cells - 1, Math.floor((d[i * 4 + 2] - minX) / cell));
      var gy = Math.min(cells - 1, Math.floor((d[i * 4 + 3] - minY) / cell));
      c = gy * cells + gx;
      cellOf[i] = c;
      start[c + 1]++;
    }
    for (c = 0; c < cells * cells; c++) start[c + 1] += start[c];
    for (i = 0; i < n; i++) { c = cellOf[i]; items[start[c] + fill[c]++] = i; }
    this._gridBox.x = minX;
    this._gridBox.y = minY;
    this._gridBox.cell = cell;
    this._gridDirty = false;
  };

  P._pick = function (sx, sy) {
    if (!this._graph || this._n === 0) return -1;
    if (this._gridDirty) this._buildGrid();
    var cam = this._cam, z = cam.z, box = this._gridBox, cells = this._gridN, d = this._posData, st = this._stateData;
    var rs = Math.pow(z, RADIUS_ZOOM_POWER);
    var wx = cam.x + (sx - this._cssW * 0.5) / z, wy = cam.y + (sy - this._cssH * 0.5) / z;
    var reach = (Math.max(MIN_RADIUS_PX, this._maxRadius * rs) + 4) / z;
    var cx = Math.floor((wx - box.x) / box.cell), cy = Math.floor((wy - box.y) / box.cell);
    var span = Math.min(6, Math.ceil(reach / box.cell));
    var x0 = Math.max(0, cx - span), x1 = Math.min(cells - 1, cx + span);
    var y0 = Math.max(0, cy - span), y1 = Math.min(cells - 1, cy + span);
    var best = -1, bestOrder = -1, cut = this._timeCut + this._timeFade * 0.5;
    for (var gy = y0; gy <= y1; gy++) {
      for (var gx = x0; gx <= x1; gx++) {
        var c = gy * cells + gx;
        for (var k = this._gridStart[c]; k < this._gridStart[c + 1]; k++) {
          var i = this._gridItems[k];
          if (st[i * 4 + 1] === 0 || this._time[i] > cut) continue;
          var dx = (d[i * 4 + 2] - wx) * z, dy = (d[i * 4 + 3] - wy) * z;
          var r = Math.max(MIN_RADIUS_PX, this._radius[i] * rs) + 3;
          // Among overlapping discs the one drawn last is the one the user sees, so it wins.
          if (dx * dx + dy * dy <= r * r && this._drawOrder[i] > bestOrder) { best = i; bestOrder = this._drawOrder[i]; }
        }
      }
    }
    return best;
  };

  // ----- focus: hover, selection, path, marks ---------------------------------------------------

  P._hi = function (id, level) {
    var o = id * 4 + 2, st = this._stateData;
    if (st[o] === 0) this._hiList[this._hiCount++] = id;
    if (st[o] < level) st[o] = level;
  };

  P._ovNode = function (id, flags) {
    var c = this._ovNodeCount;
    if (c >= this._n + 4) return;
    this._ovNodeInst[c * 2] = id;
    this._ovNodeInst[c * 2 + 1] = flags;
    this._ovNodeCount = c + 1;
  };

  P._ovEdge = function (edge, path) {
    var c = this._ovEdgeCount;
    if (c >= this._m + 4) return;
    var src = this._edgeInst, dst = this._ovEdgeInst;
    dst[c * 3] = src[edge * 3];
    dst[c * 3 + 1] = src[edge * 3 + 1];
    dst[c * 3 + 2] = src[edge * 3 + 2] | (path ? EDGE_PATH_BIT : 0);
    this._ovEdgeCount = c + 1;
  };

  P._force = function (id) {
    if (this._forcedCount < this._forced.length) this._forced[this._forcedCount++] = id;
  };

  P._nodeFlags = function (id) {
    return (id === this._sel ? FLAG_SELECTED : FLAG_HOVER) | (id === this._ping ? FLAG_PING : 0);
  };

  // Rewrites the highlight byte of the affected nodes and the two small overlay buffers. Cost follows the
  // size of the neighbourhood, never the size of the graph (apart from one texture upload).
  P._rebuildFocus = function () {
    if (!this._graph) return;
    var st = this._stateData, adj = this._adj, k, a;
    // While a path is shown, the selection keeps its ring but not its fan of edges: the path must read alone.
    var focus = this._hover >= 0 ? this._hover : (this._pathLen > 0 ? -1 : this._sel);
    var strong = this._hover >= 0 || this._pathLen > 0 || this._markCount > 0;
    if (focus < 0 && !strong && this._sel < 0) {
      // Nothing to emphasise: leave the old highlight in place so it can fade out instead of popping.
      this._focusTarget = 0;
      this._forcedCount = 0;
      this._invalidate();
      return;
    }
    for (k = 0; k < this._hiCount; k++) st[this._hiList[k] * 4 + 2] = 0;
    this._hiCount = 0;
    this._ovNodeCount = 0;
    this._ovEdgeCount = 0;
    this._forcedCount = 0;
    if (focus >= 0) this._force(focus);
    for (k = 0; k < this._pathLen; k++) {
      this._hi(this._path[k], HI_FOCUS);
      this._ovNode(this._path[k], FLAG_HOVER);
      if (k < 14) this._force(this._path[k]);
      if (k < this._pathLen - 1) this._ovEdge(this._pathEdges[k], true);
    }
    for (k = 0; k < this._markCount; k++) {
      this._hi(this._marks[k], HI_FOCUS);
      this._ovNode(this._marks[k], FLAG_HOVER);
      if (k < 12) this._force(this._marks[k]);
    }
    if (focus >= 0) {
      this._hi(focus, HI_FOCUS);
      var base = this._forcedCount, forced = this._forced, rankOf = this._rankOf, room = Math.min(forced.length, base + 20);
      for (a = adj.start[focus]; a < adj.start[focus + 1]; a++) {
        var nb = adj.node[a];
        this._hi(nb, HI_NEIGHBOUR);
        this._ovEdge(adj.edge[a], false);
        this._ovNode(nb, 0);
        // Keep the most important neighbours for labels: insertion into a short ranked window.
        if (room <= base) continue;
        var pos = this._forcedCount;
        if (pos < room) this._forcedCount++;
        else if (rankOf[forced[pos - 1]] <= rankOf[nb]) continue;
        else pos--;
        while (pos > base && rankOf[forced[pos - 1]] > rankOf[nb]) { forced[pos] = forced[pos - 1]; pos--; }
        forced[pos] = nb;
      }
    }
    if (this._sel >= 0 && this._sel !== focus) {
      this._hi(this._sel, HI_FOCUS);
      this._ovNode(this._sel, this._nodeFlags(this._sel));
      this._force(this._sel);
    }
    if (focus >= 0) this._ovNode(focus, this._nodeFlags(focus));

    this._focusTarget = 1;
    // In a depth-filtered view everything left on screen already is the neighbourhood of the selection.
    var anchored = this._filter.depthFrom && this._filter.depthFrom.id === focus;
    this._dimTarget = strong ? DIM_HOVER : (anchored ? DIM_NEIGHBOURHOOD : DIM_SELECTION);
    if (this._focusMix === 0) this._dimAlpha = this._dimTarget;
    var gl = this._gl;
    if (!this._lost && this._texPos) {
      if (this._ovNodeCount > 0) {
        gl.bindBuffer(gl.ARRAY_BUFFER, this._ovNodeBuf);
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, this._ovNodeInst, 0, this._ovNodeCount * 2);
      }
      if (this._ovEdgeCount > 0) {
        gl.bindBuffer(gl.ARRAY_BUFFER, this._ovEdgeBuf);
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, this._ovEdgeInst, 0, this._ovEdgeCount * 3);
      }
      this._uploadState();
    }
    this._invalidate();
  };

  P._setHover = function (id) {
    if (id === this._hover) return;
    this._hover = id;
    if (this._gesture.mode === '') this.canvas.style.cursor = id >= 0 ? 'pointer' : 'grab';
    this._rebuildFocus();
    var p = this._hoverPayload;
    p.id = id;
    if (id >= 0) {
      p.label = this._graph.labels[id];
      p.kind = this._graph.kind[id];
      p.x = (this._posData[id * 4 + 2] - this._cam.x) * this._cam.z + this._cssW * 0.5;
      p.y = (this._posData[id * 4 + 3] - this._cam.y) * this._cam.z + this._cssH * 0.5;
    }
    this._emit('hover', p);
  };

  // ----- filters --------------------------------------------------------------------------------

  function lookup(list, size) {
    if (!list) return null;
    var out = new Uint8Array(size);
    for (var i = 0; i < list.length; i++) if (list[i] >= 0 && list[i] < size) out[list[i]] = 1;
    return out;
  }

  P._bfs = function (from, maxDepth) {
    var depth = this._bfsDepth, queue = this._bfsQueue, adj = this._adj, head = 0, tail = 0;
    depth.fill(255);
    depth[from] = 0;
    queue[tail++] = from;
    while (head < tail) {
      var u = queue[head++];
      if (depth[u] >= maxDepth) continue;
      for (var a = adj.start[u]; a < adj.start[u + 1]; a++) {
        var v = adj.node[a];
        if (depth[v] !== 255) continue;
        depth[v] = depth[u] + 1;
        queue[tail++] = v;
      }
    }
  };

  // Turns the filter into one target-alpha byte per node. The shader blends from the previous byte to the
  // new one, and edges inherit the weaker of their two ends, so nothing is rebuilt and nothing is laid out.
  P._applyFilter = function (animate) {
    var g = this._graph;
    if (!g) return;
    var f = this._filter, n = this._n, m = this._m, st = this._stateData, pass = this._pass, mark = this._mark;
    var mix = this._filterMix, i, k, a, b, o;
    for (i = 0; i < n; i++) {
      o = i * 4;
      st[o] = Math.round(st[o] + (st[o + 1] - st[o]) * mix);
    }
    var kindOn = lookup(f.kinds, 6), groupOn = lookup(f.groups, this._groupCount), ownerOn = lookup(f.owners, 256);
    var projectOn = g.project ? lookup(f.projects, 32768) : null;
    var tagBits = 0;
    if (f.tags) for (k = 0; k < f.tags.length; k++) tagBits = (tagBits | (1 << f.tags[k])) >>> 0;
    var from = f.dateFrom === undefined || f.dateFrom === null ? -Infinity : f.dateFrom;
    var to = f.dateTo === undefined || f.dateTo === null ? Infinity : f.dateTo;
    var time = this._time, kind = g.kind, owner = g.owner, tagMask = g.tagMask;
    var scoped = false;
    for (i = 0; i < n; i++) {
      var ok = 1, kd = kind[i];
      if (kindOn && !kindOn[kd]) ok = 0;
      else if (groupOn && !groupOn[this._group[i]]) ok = 0;
      else if (projectOn && (g.project[i] < 0 || !projectOn[g.project[i]])) ok = 0;
      else if (time[i] < from || time[i] > to) ok = 0;
      if (ok && ownerOn && owner) {
        if (owner[i] === NO_OWNER) ok = 2;
        else if (!ownerOn[owner[i]]) ok = 0;
      }
      if (ok && tagBits && tagMask) {
        if (kd === K_NOTE || kd === K_TAG) { if ((tagMask[i] & tagBits) === 0) ok = 0; } else ok = 2;
      }
      if (ok === 2) scoped = true;
      pass[i] = ok;
    }
    if (scoped) {
      // People, companies and topics have no owner or tag of their own: they stay when something that
      // passed the filter links to them.
      mark.fill(0);
      for (k = 0; k < m; k++) {
        a = g.edges[k * 2];
        b = g.edges[k * 2 + 1];
        if (pass[a] === 1 && pass[b] === 2) mark[b] = 1;
        else if (pass[b] === 1 && pass[a] === 2) mark[a] = 1;
      }
      for (i = 0; i < n; i++) if (pass[i] === 2) pass[i] = mark[i];
    }
    var df = f.depthFrom;
    if (df && df.id >= 0 && df.id < n) {
      this._bfs(df.id, df.depth === undefined ? 2 : df.depth);
      for (i = 0; i < n; i++) if (this._bfsDepth[i] === 255) pass[i] = 0;
    }
    var mask = 63;
    if (f.edgeKinds) {
      mask = 0;
      for (k = 0; k < f.edgeKinds.length; k++) mask |= 1 << f.edgeKinds[k];
    }
    var onlyBridges = f.bridges === 'only';
    if (f.bridges === false) mask &= ~(1 << E_BRIDGE);
    if (onlyBridges) {
      mask &= (1 << E_BRIDGE) | (1 << E_PROJECT);
      mark.fill(0);
      for (k = 0; k < m; k++) {
        if (!g.edgeKind || g.edgeKind[k] < E_PROJECT) continue;
        mark[g.edges[k * 2]] = 1;
        mark[g.edges[k * 2 + 1]] = 1;
      }
    }
    this._edgeMask = mask;
    this._minWeight = f.minWeight ? clamp(f.minWeight, 0, 1) : 0;
    var hidden = f.mode === 'dim' ? DIM_BYTE : 0;
    for (i = 0; i < n; i++) {
      st[i * 4 + 1] = pass[i] ? (onlyBridges && !mark[i] ? DIM_BYTE : 255) : hidden;
    }
    if (animate && !this._reduced) {
      this._filterMix = 0;
    } else {
      this._filterMix = 1;
      for (i = 0; i < n; i++) st[i * 4] = st[i * 4 + 1];
    }
    this._uploadState();
    this._countStats();
    if (this._sel >= 0 && this._hover < 0) this._rebuildFocus();
    this._emit('stats', this._stats);
    this._invalidate();
  };

  P._countStats = function () {
    var g = this._graph, s = this._stats, n = this._n, m = this._m, st = this._stateData, i, k;
    var cut = this._timeCut, time = this._time;
    s.nodes = n;
    s.edges = m;
    s.visibleNodes = 0;
    s.visibleEdges = 0;
    s.kinds.fill(0);
    s.visibleKinds.fill(0);
    for (i = 0; i < n; i++) {
      s.kinds[g.kind[i]]++;
      if (st[i * 4 + 1] === 255 && time[i] <= cut) { s.visibleNodes++; s.visibleKinds[g.kind[i]]++; }
    }
    var minW = this._minWeight * 255, mask = this._edgeMask;
    for (k = 0; k < m; k++) {
      var a = g.edges[k * 2], b = g.edges[k * 2 + 1];
      if (st[a * 4 + 1] !== 255 || st[b * 4 + 1] !== 255 || time[a] > cut || time[b] > cut) continue;
      if (g.edgeKind && !((mask >> g.edgeKind[k]) & 1)) continue;
      if (g.edgeWeight && g.edgeWeight[k] < minW) continue;
      s.visibleEdges++;
    }
    // Level of detail follows what is on screen: a filtered view with few lines draws all of them in full.
    var shown = Math.max(1, s.visibleEdges);
    this._lodBase = clamp(Math.log(shown / 3000) / Math.LN10 * 0.42, 0, 0.6);
    this._edgeFarAlpha = clamp(1.6 / Math.sqrt(shown / 3000), 0.3, 1);
  };

  // ----- input ----------------------------------------------------------------------------------

  P._writeNodePosition = function (id, wx, wy) {
    var d = this._posData, o = id * 4, gl = this._gl;
    d[o] = d[o + 2] = wx;
    d[o + 1] = d[o + 3] = wy;
    if (!this._lost && this._texPos) {
      gl.activeTexture(gl.TEXTURE0);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, id & (TEX_W - 1), Math.floor(id / TEX_W), 1, 1, gl.RGBA, gl.FLOAT, d, o);
    }
    this._gridDirty = true;
    this._layoutDirty = true;
  };

  P._setPinned = function (id, pinned) {
    var gl = this._gl, o = id * 4;
    this._pinned[id] = pinned ? 1 : 0;
    this._stateData[o + 3] = pinned ? 255 : 0;
    if (!this._lost && this._texPos) {
      gl.activeTexture(gl.TEXTURE2);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, id & (TEX_W - 1), Math.floor(id / TEX_W), 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, this._stateData, o);
    }
  };

  P._onPointerDown = function (e) {
    if (!this._graph || (e.pointerType === 'mouse' && e.button !== 0)) return;
    var ps = this._pointers, g = this._gesture, cam = this._cam, x = e.offsetX, y = e.offsetY;
    try {
      this.canvas.setPointerCapture(e.pointerId);
    } catch (err) {
      // The pointer can be gone before this handler runs; the gesture then simply ends at the canvas edge.
    }
    if (ps[0].id < 0) {
      ps[0].id = e.pointerId;
      ps[0].x = x;
      ps[0].y = y;
      g.downX = g.lastX = x;
      g.downY = g.lastY = y;
      g.lastT = e.timeStamp;
      g.moved = false;
      g.node = this._pick(x, y);
      g.mode = g.node >= 0 ? 'node' : 'pan';
      this._inertia.on = false;
      this._inertia.vx = this._inertia.vy = 0;
      this._fly.on = false;
    } else if (ps[1].id < 0 && ps[0].id !== e.pointerId) {
      ps[1].id = e.pointerId;
      ps[1].x = x;
      ps[1].y = y;
      if (g.mode === 'node' && g.moved && this._worker) this._worker.postMessage({ type: 'drop' });
      g.mode = 'pinch';
      g.moved = true;
      g.dist = Math.max(8, Math.hypot(ps[1].x - ps[0].x, ps[1].y - ps[0].y));
      g.zoom = cam.z;
      g.wx = cam.x + ((ps[0].x + ps[1].x) * 0.5 - this._cssW * 0.5) / cam.z;
      g.wy = cam.y + ((ps[0].y + ps[1].y) * 0.5 - this._cssH * 0.5) / cam.z;
      this._autoFit = false;
      this._follow.on = false;
      this._zoomAnim = false;
    }
  };

  P._onPointerMove = function (e) {
    if (!this._graph) return;
    var ps = this._pointers, g = this._gesture, cam = this._cam, x = e.offsetX, y = e.offsetY;
    if (ps[0].id < 0) {
      if (e.pointerType !== 'touch') this._setHover(this._pick(x, y));
      return;
    }
    var which = ps[0].id === e.pointerId ? 0 : (ps[1].id === e.pointerId ? 1 : -1);
    if (which < 0) return;
    ps[which].x = x;
    ps[which].y = y;
    if (g.mode === 'pinch') {
      if (ps[1].id < 0) return;
      var dist = Math.max(8, Math.hypot(ps[1].x - ps[0].x, ps[1].y - ps[0].y));
      cam.z = this._zoomTarget = clamp(g.zoom * dist / g.dist, this._zoomFit * 0.25, Math.max(6, this._zoomFit * 40));
      cam.x = g.wx - ((ps[0].x + ps[1].x) * 0.5 - this._cssW * 0.5) / cam.z;
      cam.y = g.wy - ((ps[0].y + ps[1].y) * 0.5 - this._cssH * 0.5) / cam.z;
      this._invalidate();
      return;
    }
    if (which !== 0) return;
    if (!g.moved) {
      if (Math.abs(x - g.downX) + Math.abs(y - g.downY) < 4) return;
      g.moved = true;
      if (g.mode === 'pan') {
        this._autoFit = false;
        this._follow.on = false;
        this._zoomAnim = false;
      } else {
        this._setPinned(g.node, true);
      }
      this.canvas.style.cursor = 'grabbing';
    }
    if (g.mode === 'pan') {
      var dx = x - g.lastX, dy = y - g.lastY;
      var span = Math.max(1, e.timeStamp - g.lastT);
      cam.x -= dx / cam.z;
      cam.y -= dy / cam.z;
      this._inertia.vx = this._inertia.vx * 0.6 + dx / span * 0.4;
      this._inertia.vy = this._inertia.vy * 0.6 + dy / span * 0.4;
    } else if (g.mode === 'node') {
      g.wx = cam.x + (x - this._cssW * 0.5) / cam.z;
      g.wy = cam.y + (y - this._cssH * 0.5) / cam.z;
      this._writeNodePosition(g.node, g.wx, g.wy);
      if (this._worker) this._worker.postMessage({ type: 'drag', id: g.node, x: g.wx, y: g.wy });
    }
    g.lastX = x;
    g.lastY = y;
    g.lastT = e.timeStamp;
    this._invalidate();
  };

  P._onPointerUp = function (e) {
    var ps = this._pointers, g = this._gesture;
    var which = ps[0].id === e.pointerId ? 0 : (ps[1].id === e.pointerId ? 1 : -1);
    if (which < 0) return;
    if (this.canvas.hasPointerCapture(e.pointerId)) this.canvas.releasePointerCapture(e.pointerId);
    if (g.mode === 'pinch') {
      // One finger stays down: carry on as a pan from where that finger is.
      if (which === 0) { ps[0].id = ps[1].id; ps[0].x = ps[1].x; ps[0].y = ps[1].y; }
      ps[1].id = -1;
      g.mode = 'pan';
      g.lastX = ps[0].x;
      g.lastY = ps[0].y;
      g.lastT = e.timeStamp;
      this._inertia.vx = this._inertia.vy = 0;
      return;
    }
    ps[0].id = -1;
    if (!g.moved) {
      if (e.type === 'pointerup') this.select(g.node);
    } else if (g.mode === 'pan') {
      var speed = Math.abs(this._inertia.vx) + Math.abs(this._inertia.vy);
      this._inertia.on = !this._reduced && e.timeStamp - g.lastT < 80 && speed > 0.08;
    } else if (g.mode === 'node') {
      if (this._worker) this._worker.postMessage({ type: 'drop' });
      this._emit('pin', { id: g.node, pinned: true });
    }
    g.mode = '';
    this.canvas.style.cursor = this._hover >= 0 ? 'pointer' : 'grab';
    this._invalidate();
  };

  P._onPointerLeave = function () {
    if (this._pointers[0].id < 0) this._setHover(-1);
  };

  P._onWheel = function (e) {
    if (!this._graph) return;
    e.preventDefault();
    var dy = e.deltaY;
    if (e.deltaMode === 1) dy *= 16; else if (e.deltaMode === 2) dy *= this._cssH;
    // A notched mouse wheel is eased; a trackpad already sends a fine stream that must follow the fingers.
    this._zoomAt(Math.exp(-dy * (e.ctrlKey ? 0.01 : 0.0016)), e.offsetX, e.offsetY, Math.abs(dy) >= 40);
  };

  P._onDoubleClick = function (e) {
    if (!this._graph) return;
    var id = this._pick(e.offsetX, e.offsetY);
    if (id < 0) { this._zoomAt(1.8, e.offsetX, e.offsetY, true); return; }
    if (this._pinned[id]) this.unpin(id);
    else this._emit('open', { id: id, label: this._graph.labels[id], kind: this._graph.kind[id], ref: this._graph.refs ? this._graph.refs[id] : undefined });
  };

  P._onKeyDown = function (e) {
    if (!this._graph || e.ctrlKey || e.metaKey || e.altKey) return;
    var cam = this._cam, step = 90 / cam.z;
    switch (e.key) {
      case 'ArrowLeft': this._autoFit = false; this._flyTo(cam.x - step, cam.y, cam.z, true, 140); break;
      case 'ArrowRight': this._autoFit = false; this._flyTo(cam.x + step, cam.y, cam.z, true, 140); break;
      case 'ArrowUp': this._autoFit = false; this._flyTo(cam.x, cam.y - step, cam.z, true, 140); break;
      case 'ArrowDown': this._autoFit = false; this._flyTo(cam.x, cam.y + step, cam.z, true, 140); break;
      case '+': case '=': this.zoomBy(1.35); break;
      case '-': case '_': this.zoomBy(1 / 1.35); break;
      case '0': this.fit(); break;
      case '/': this._emit('search', null); break;
      case 'Escape':
        // one layer per press: the path first, then marked nodes, then the selection
        if (this._pathLen > 0) this.clearPath(); else if (this._markCount > 0) this.mark(null); else this.select(-1);
        break;
      default: return;
    }
    e.preventDefault();
  };

  // ----- public API -----------------------------------------------------------------------------

  P.on = function (type, callback) {
    var self = this;
    (this._listeners[type] || (this._listeners[type] = [])).push(callback);
    return function () { self.off(type, callback); };
  };

  P.off = function (type, callback) {
    var list = this._listeners[type];
    if (!list) return;
    var at = list.indexOf(callback);
    if (at >= 0) list.splice(at, 1);
  };

  P.setFilter = function (filter) {
    if (!filter) {
      this._filter = {};
    } else {
      for (var key in filter) {
        if (!Object.prototype.hasOwnProperty.call(filter, key)) continue;
        if (filter[key] === null || filter[key] === undefined) delete this._filter[key]; else this._filter[key] = filter[key];
      }
    }
    this._applyFilter(true);
    return this;
  };

  P.getFilter = function () { return this._filter; };

  P.setColorBy = function (mode) {
    this._colorBy = mode;
    if (!this._graph) return this;
    this._fillColors();
    var gl = this._gl;
    if (!this._lost && this._texPos) {
      gl.activeTexture(gl.TEXTURE3);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, TEX_W, this._texH, gl.RGBA, gl.UNSIGNED_BYTE, this._colorData);
    }
    this._invalidate();
    return this;
  };

  // Colours of the current colouring mode with the number of nodes behind each, for a legend built by the
  // host page. `count` is over the whole graph; nodes without an owner or a project are not listed.
  P.legend = function () {
    var g = this._graph, t = this._theme, out = [], i, n = this._n;
    if (!g) return out;
    var mode = this._colorBy;
    var names = mode === 'group' ? g.groups : mode === 'owner' ? g.owners : mode === 'project' ? g.projects : null;
    if (!names) {
      for (i = 0; i < KINDS.length; i++) out.push({ id: i, name: KINDS[i], color: cssColor(t.kind[i], 1), count: this._stats.kinds[i] });
      return out;
    }
    var counts = new Uint32Array(names.length + 1);
    var key = mode === 'group' ? this._group : mode === 'owner' ? g.owner : g.project;
    if (key) for (i = 0; i < n; i++) if (key[i] >= 0 && key[i] < names.length) counts[key[i]]++;
    for (i = 0; i < names.length; i++) {
      out.push({ id: i, name: names[i].name, color: cssColor(t.palette[i % t.palette.length], 1), count: counts[i] });
    }
    return out;
  };

  P._searchIndex = function () {
    var g = this._graph, n = this._n;
    if (!this._norm) {
      var norm = this._norm = new Array(n);
      for (var i = 0; i < n; i++) norm[i] = fold(g.labels[i] || '');
    }
    return this._norm;
  };

  // Ranked label search: whole-label prefix, then word prefix, then substring, then in-order fuzzy match.
  P.search = function (text, options) {
    var g = this._graph, out = [];
    if (!g) return out;
    var q = fold(String(text || '').trim());
    if (!q) return out;
    var limit = (options && options.limit) || 12;
    var n = this._n, i, j, k;
    var norm = this._searchIndex();
    var ids = new Int32Array(limit), scores = new Float64Array(limit), count = 0;
    var qLen = q.length, q0 = q.charCodeAt(0), st = this._stateData, weight = this._weight;
    for (i = 0; i < n; i++) {
      var s = norm[i], score = 0;
      var at = s.indexOf(q);
      if (at === 0) {
        score = 1000;
      } else if (at > 0) {
        var before = s.charCodeAt(at - 1);
        score = (before === 32 || before === 35 || before === 45 || before === 47 || before === 58) ? 800 : 600;
      } else if (qLen >= 2) {
        var qi = 0, gaps = 0, last = -1, first = -1, code = q0;
        for (j = 0; j < s.length; j++) {
          if (s.charCodeAt(j) !== code) continue;
          if (last >= 0) gaps += j - last - 1; else first = j;
          last = j;
          if (++qi === qLen) break;
          code = q.charCodeAt(qi);
        }
        if (qi === qLen && gaps <= qLen * 2) score = 380 - gaps * 14 - first * 2;
      }
      if (score <= 0) continue;
      score += weight[i] * 140 - s.length * 0.4;
      if (st[i * 4 + 1] !== 255) score -= 450;
      if (count === limit && score <= scores[count - 1]) continue;
      k = count < limit ? count++ : limit - 1;
      while (k > 0 && scores[k - 1] < score) { scores[k] = scores[k - 1]; ids[k] = ids[k - 1]; k--; }
      scores[k] = score;
      ids[k] = i;
    }
    for (k = 0; k < count; k++) {
      i = ids[k];
      out.push({
        id: i, label: g.labels[i], kind: g.kind[i], group: this._group[i], score: scores[k],
        hidden: st[i * 4 + 1] !== 255, ranges: matchRanges(norm[i], q)
      });
    }
    return out;
  };

  function matchRanges(s, q) {
    var at = s.indexOf(q);
    if (at >= 0) return [[at, at + q.length]];
    var ranges = [], qi = 0;
    for (var j = 0; j < s.length && qi < q.length; j++) {
      if (s.charCodeAt(j) !== q.charCodeAt(qi)) continue;
      var lastRange = ranges[ranges.length - 1];
      if (lastRange && lastRange[1] === j) lastRange[1] = j + 1; else ranges.push([j, j + 1]);
      qi++;
    }
    return ranges;
  }

  P.select = function (id, options) {
    if (!this._graph) return this;
    if (id === undefined || id === null || id >= this._n) id = -1;
    if (id === this._sel) return this;
    this._sel = id;
    this._rebuildFocus();
    if (!options || !options.silent) this._emit('select', { id: id, node: id >= 0 ? this.node(id) : null });
    return this;
  };

  P.focusNode = function (id, options) {
    if (!this._graph || id < 0 || id >= this._n) return this;
    var o = options || {}, cam = this._cam;
    this._autoFit = false;
    // Close enough to read the neighbourhood, never further out than the user already is.
    var zoom = o.zoom || Math.max(cam.z, Math.min(1.4, this._zoomFit * 5));
    if (o.select !== false) {
      if (!this._reduced && o.animate !== false) { this._ping = id; this._pingT = 0; }
      if (this._sel === id) this._rebuildFocus(); else this.select(id);
    }
    zoom = clamp(zoom, this._zoomFit * 0.25, Math.max(6, this._zoomFit * 40));
    var pad = this._pad;
    this._flyTo(this._posData[id * 4 + 2] + (pad.right - pad.left) * 0.5 / zoom, this._posData[id * 4 + 3] + (pad.bottom - pad.top) * 0.5 / zoom, zoom, o.animate);
    return this;
  };

  // Shortest path by hop count over what is currently visible; drawn above everything else.
  P.highlightPath = function (from, to, options) {
    var g = this._graph;
    if (!g) return null;
    this._pathLen = 0;
    if (from === null || from === undefined || to === null || to === undefined || from < 0 || to < 0 || from >= this._n || to >= this._n) {
      this._rebuildFocus();
      return null;
    }
    var prev = this._bfsPrev, via = this._bfsEdge, queue = this._bfsQueue, adj = this._adj, st = this._stateData;
    var cut = this._timeCut, time = this._time, mask = this._edgeMask, minW = this._minWeight * 255;
    var head = 0, tail = 0, found = from === to;
    prev.fill(-2);
    prev[from] = -1;
    queue[tail++] = from;
    while (head < tail && !found) {
      var u = queue[head++];
      for (var a = adj.start[u]; a < adj.start[u + 1]; a++) {
        var v = adj.node[a], e = adj.edge[a];
        if (prev[v] !== -2 || st[v * 4 + 1] === 0 || time[v] > cut) continue;
        if (g.edgeKind && !((mask >> g.edgeKind[e]) & 1)) continue;
        if (g.edgeWeight && g.edgeWeight[e] < minW) continue;
        prev[v] = u;
        via[v] = e;
        if (v === to) { found = true; break; }
        queue[tail++] = v;
      }
    }
    if (!found) {
      this._rebuildFocus();
      return null;
    }
    var len = 0, node = to, out = [];
    while (node !== -1) { this._path[len] = node; this._pathEdges[len] = via[node]; len++; node = prev[node]; }
    this._pathLen = len;
    for (var k = len - 1; k >= 0; k--) out.push(this._path[k]);
    this._rebuildFocus();
    if (!options || options.fit !== false) {
      var d = this._posData, minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
      for (k = 0; k < len; k++) {
        var x = d[this._path[k] * 4 + 2], y = d[this._path[k] * 4 + 3];
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
      this._frameBox(minX, minY, maxX, maxY, 60, 1.6, this._fitTmp);
      this._autoFit = false;
      this._flyTo(this._fitTmp.x, this._fitTmp.y, this._fitTmp.z, options ? options.animate : true);
    }
    return out;
  };

  P.clearPath = function () {
    if (this._pathLen === 0) return this;
    this._pathLen = 0;
    this._rebuildFocus();
    return this;
  };

  // Emphasises a set of nodes (search hits, members of a tag) the same way hover does.
  P.mark = function (ids) {
    if (!this._graph) return this;
    var count = ids ? Math.min(ids.length, this._marks.length) : 0;
    if (count === 0 && this._markCount === 0) return this;
    for (var k = 0; k < count; k++) this._marks[k] = ids[k];
    this._markCount = count;
    this._rebuildFocus();
    return this;
  };

  P.fit = function (options) {
    if (!this._graph || this._cssW <= 0) return this;
    this._computeFit(this._fitTmp);
    this._autoFit = true;
    this._flyTo(this._fitTmp.x, this._fitTmp.y, this._fitTmp.z, options ? options.animate : true);
    return this;
  };

  P.zoomBy = function (factor) {
    this._zoomAt(factor, this._cssW * 0.5, this._cssH * 0.5, true);
    return this;
  };

  P.getView = function () { return { x: this._cam.x, y: this._cam.y, zoom: this._cam.z, fitZoom: this._zoomFit }; };

  P.setView = function (view, options) {
    this._autoFit = false;
    this._flyTo(view.x === undefined ? this._cam.x : view.x, view.y === undefined ? this._cam.y : view.y,
      view.zoom === undefined ? this._cam.z : view.zoom, !!(options && options.animate));
    return this;
  };

  P.pauseLayout = function () {
    this._paused = true;
    if (this._worker) this._worker.postMessage({ type: 'pause' });
    this._emitLayout(0, 0, 0);
    return this;
  };

  P.resumeLayout = function (reheat) {
    this._paused = false;
    if (this._worker) {
      this._layoutRunning = true;
      this._worker.postMessage({ type: 'resume', alpha: reheat || 0 });
    }
    this._emitLayout(reheat || 0, 0, 0);
    return this;
  };

  P.isLayoutRunning = function () { return this._layoutRunning && !this._paused; };

  // For a host that hides the canvas without destroying the view (another tab on screen): no frame is
  // requested and the layout worker stops ticking, while the camera, the selection, the filters and the
  // positions stay exactly as they are. resume() carries on from there, including an unfinished layout.
  P.suspend = function () {
    if (this._suspended) return this;
    this._suspended = true;
    if (this._raf) { cancelAnimationFrame(this._raf); this._raf = 0; }
    this._lastFrame = 0;
    if (this._worker && this._layoutRunning && !this._paused) {
      this._worker.postMessage({ type: 'pause' });
      this._suspendedLayout = true;
    }
    return this;
  };

  P.resume = function () {
    if (!this._suspended) return this;
    this._suspended = false;
    if (this._suspendedLayout) {
      this._suspendedLayout = false;
      if (this._worker && !this._paused) this._worker.postMessage({ type: 'resume', alpha: 0 });
    }
    this._invalidate();
    return this;
  };

  P.isSuspended = function () { return this._suspended; };

  // Timeline: nodes that appeared after day t fade out on the GPU; passing null shows everything.
  P.setTime = function (t) {
    this._timeCut = (t === null || t === undefined) ? 1e9 : t;
    if (!this._graph) return this;
    this._countStats();
    this._emit('stats', this._stats);
    this._invalidate();
    return this;
  };

  // Pins a node where it currently is, the same state a drag leaves behind.
  P.pin = function (id) {
    if (!this._graph || id < 0 || id >= this._n || this._pinned[id]) return this;
    this._setPinned(id, true);
    if (this._worker) {
      this._worker.postMessage({ type: 'drag', id: id, x: this._posData[id * 4 + 2], y: this._posData[id * 4 + 3] });
      this._worker.postMessage({ type: 'drop' });
    }
    this._emit('pin', { id: id, pinned: true });
    this._invalidate();
    return this;
  };

  P.unpin = function (id) {
    if (!this._graph || !this._pinned[id]) return this;
    this._setPinned(id, false);
    if (this._worker) this._worker.postMessage({ type: 'unpin', id: id });
    this._emit('pin', { id: id, pinned: false });
    this._invalidate();
    return this;
  };

  P.unpinAll = function () {
    for (var i = 0; i < this._n; i++) if (this._pinned[i]) this.unpin(i);
    return this;
  };

  P.node = function (id) {
    var g = this._graph;
    if (!g || id < 0 || id >= this._n) return null;
    return {
      id: id, label: g.labels[id], kind: g.kind[id], kindName: KINDS[g.kind[id]], group: this._group[id],
      owner: g.owner ? g.owner[id] : NO_OWNER, project: g.project ? g.project[id] : -1, time: this._time[id],
      degree: this._degree[id], weight: this._weight[id], pinned: !!this._pinned[id],
      visible: this._stateData[id * 4 + 1] === 255, ref: g.refs ? g.refs[id] : undefined
    };
  };

  // Connections of one node, strongest first: the list a detail panel shows.
  P.neighbors = function (id) {
    var g = this._graph, out = [];
    if (!g || id < 0 || id >= this._n) return out;
    var adj = this._adj;
    for (var a = adj.start[id]; a < adj.start[id + 1]; a++) {
      var v = adj.node[a], e = adj.edge[a];
      out.push({
        id: v, label: g.labels[v], kind: g.kind[v], edgeKind: g.edgeKind ? g.edgeKind[e] : 0,
        edgeKindName: EDGE_KINDS[g.edgeKind ? g.edgeKind[e] : 0], weight: g.edgeWeight ? g.edgeWeight[e] / 255 : 0.6,
        outgoing: g.edges[e * 2] === id, visible: this._stateData[v * 4 + 1] === 255
      });
    }
    out.sort(function (x, y) { return y.weight - x.weight || x.id - y.id; });
    return out;
  };

  // Ids that pass the current filter and timeline, most important first: the data behind an accessible list.
  P.visibleIds = function () {
    var n = this._n, st = this._stateData, rank = this._rank, cut = this._timeCut, count = 0, k;
    if (!this._graph) return new Int32Array(0);
    var out = new Int32Array(n);
    for (k = 0; k < n; k++) {
      var i = rank[k];
      if (st[i * 4 + 1] === 255 && this._time[i] <= cut) out[count++] = i;
    }
    return out.subarray(0, count);
  };

  // How many nodes sit exactly 0, 1, .. maxDepth hops away from a node.
  P.hopCounts = function (id, maxDepth) {
    var out = [];
    if (!this._graph || id < 0 || id >= this._n) return out;
    var depth = maxDepth || 3, i;
    this._bfs(id, depth);
    for (i = 0; i <= depth; i++) out.push(0);
    for (i = 0; i < this._n; i++) if (this._bfsDepth[i] <= depth) out[this._bfsDepth[i]]++;
    return out;
  };

  // Space, in css px, that floating controls take from each side; fit, path and fly-to keep clear of it.
  P.setPadding = function (padding) {
    this._readPadding(padding);
    if (this._graph && this._cssW > 0 && this._autoFit) {
      this._computeFit(this._follow);
      this._follow.on = true;
      this._invalidate();
    }
    return this;
  };

  P.isLayoutPaused = function () { return this._paused; };

  P.screenOf = function (id) {
    if (!this._graph || id < 0 || id >= this._n) return null;
    var cam = this._cam;
    return {
      x: (this._posData[id * 4 + 2] - cam.x) * cam.z + this._cssW * 0.5,
      y: (this._posData[id * 4 + 3] - cam.y) * cam.z + this._cssH * 0.5,
      r: Math.max(MIN_RADIUS_PX, this._radius[id] * Math.pow(cam.z, RADIUS_ZOOM_POWER))
    };
  };

  P.stats = function () { return this._stats; };

  P.getSelection = function () { return this._sel; };

  // Re-reads the CSS custom properties, for a host page that switches theme at runtime.
  P.refreshTheme = function () {
    this._readTheme();
    this._resetAtlas();
    if (this._graph) this.setColorBy(this._colorBy);
    return this;
  };

  P.destroy = function () {
    if (this._destroyed) return;
    this._persistLayout();
    this._destroyed = true;
    this._stopWorker();
    if (this._raf) cancelAnimationFrame(this._raf);
    var c = this.canvas, h = this._handlers;
    c.removeEventListener('webglcontextlost', h.lost);
    c.removeEventListener('webglcontextrestored', h.restored);
    c.removeEventListener('pointerdown', h.down);
    c.removeEventListener('pointermove', h.move);
    c.removeEventListener('pointerup', h.up);
    c.removeEventListener('pointercancel', h.up);
    c.removeEventListener('pointerleave', h.leave);
    c.removeEventListener('wheel', h.wheel);
    c.removeEventListener('dblclick', h.dbl);
    c.removeEventListener('keydown', h.key);
    window.removeEventListener('resize', h.windowResize);
    window.removeEventListener('pagehide', h.pageHide);
    if (this._motionQuery && this._motionQuery.removeEventListener) this._motionQuery.removeEventListener('change', h.motion);
    if (document.fonts && document.fonts.removeEventListener) document.fonts.removeEventListener('loadingdone', h.fonts);
    if (this._resizeObserver) this._resizeObserver.disconnect();
    if (this._labelCanvas && this._labelCanvas.parentElement) this._labelCanvas.parentElement.removeChild(this._labelCanvas);
    var gl = this._gl;
    if (gl) {
      this._freeGLData();
      // Browsers cap live WebGL contexts; mini-graphs come and go, so hand the slot back explicitly.
      var lose = gl.getExtension('WEBGL_lose_context');
      if (lose) lose.loseContext();
    }
    this._graph = null;
    this._listeners = {};
  };

  window.NtGraph = {
    KINDS: KINDS,
    EDGE_KINDS: EDGE_KINDS,
    generate: generate,
    fromNodeList: fromNodeList,
    subgraph: subgraph,
    mount: function (canvas, options) { return new Engine(canvas, options); },
    clearLayoutCache: clearLayoutCache,
    dayToIso: dayIso
  };
})();
