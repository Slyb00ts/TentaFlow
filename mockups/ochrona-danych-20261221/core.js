// =============================================================================
// File: core.js - State, derived views over the sample data, routing with a way
// back, the application shell and the small rendering helpers every screen uses.
// =============================================================================
(() => {
  const OD = window.OD;
  const loadedAt = Date.now();
  // The sample day keeps moving from 13:05, so entries added now sort last.
  OD.now = () => OD.START + (Date.now() - loadedAt);

  // ----- Text helpers -------------------------------------------------------
  const esc = (v) => String(v ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const ic = (name, cls = '') => `<svg class="ic ${cls}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
  const plural = (n, one, few, many) => {
    const d = n % 10; const h = n % 100;
    return n === 1 ? one : d >= 2 && d <= 4 && (h < 12 || h > 14) ? few : many;
  };
  const count = (n, one, few, many) => `${n} ${plural(n, one, few, many)}`;
  const two = (n) => String(n).padStart(2, '0');
  const num = (n, digits) => n.toLocaleString('pl-PL', { minimumFractionDigits: digits, maximumFractionDigits: digits });
  const fmtDur = (ms) => {
    if (ms === null || ms === undefined) return 'nieznany';
    if (ms < 1000) return `${Math.round(ms)} ms`;
    if (ms < 60000) return `${num(ms / 1000, 1)} s`;
    if (ms < 3600000) { const m = Math.floor(ms / 60000); const s = Math.round((ms % 60000) / 1000); return s ? `${m} min ${s} s` : `${m} min`; }
    return `${Math.floor(ms / 3600000)} godz. ${Math.round((ms % 3600000) / 60000)} min`;
  };
  const clock = (ms, sec = true) => { const d = new Date(ms); return `${two(d.getHours())}:${two(d.getMinutes())}${sec ? `:${two(d.getSeconds())}` : ''}`; };
  const date = (ms) => { const d = new Date(ms); return `${two(d.getDate())}.${two(d.getMonth() + 1)}.${d.getFullYear()}`; };
  const isoDay = (ms) => { const d = new Date(ms); return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`; };
  const dayName = (ms) => (isoDay(ms) === isoDay(OD.START) ? 'dziś' : date(ms));
  const isoTime = (ms) => { const off = -new Date(ms).getTimezoneOffset(); return `${isoDay(ms)}T${clock(ms)}${off < 0 ? '-' : '+'}${two(Math.floor(Math.abs(off) / 60))}:${two(Math.abs(off) % 60)}`; };
  const dayFromIso = (iso) => (iso ? date(new Date(`${iso.slice(0, 10)}T12:00:00`).getTime()) : '');
  const cap = (s) => (s ? s[0].toUpperCase() + s.slice(1) : s);
  Object.assign(OD, { esc, ic, plural, count, fmtDur, clock, date, isoDay, dayName, isoTime, dayFromIso, cap });

  // ----- Derived run model --------------------------------------------------
  OD.modelLabel = (key) => { const m = OD.MODELS[key]; return `${m.name} ${m.ver}`; };
  // Rebuilt whole when a run is added or moves on, so no screen keeps an old index.
  const index = () => {
    OD.calls = {}; OD.attempts = {}; OD.runs = {}; OD.convs = {};
    const byConv = {};
    OD.RUNS.forEach((run) => {
      OD.runs[run.id] = run;
      const no = run.id.split('-')[1];
      let calls = 0; let attempts = 0;
      run.allCalls = []; run.allAttempts = [];
      const visit = (call, parent) => {
        calls += 1;
        call.id = `W-${no}-${two(calls)}`; call.run = run; call.parent = parent; call.status = call.status || 'ok';
        OD.calls[call.id] = call; run.allCalls.push(call);
        call.reads?.forEach(OD.linkInputs);
        (call.attempts || []).forEach((a, i) => {
          attempts += 1;
          a.id = `P-${no}-${two(attempts)}`; a.no = i + 1; a.call = call; a.run = run; a.status = a.status || 'ok'; a.node = a.node || run.node;
          OD.attempts[a.id] = a; run.allAttempts.push(a);
          a.inputs.forEach(OD.linkInputs);
        });
        (call.kids || []).forEach((kid) => visit(kid, call));
      };
      run.calls.forEach((call) => visit(call, null));
      if (run.conv) (byConv[run.conv] = byConv[run.conv] || []).push(run);
    });
    OD.CONVERSATIONS.forEach((conv) => {
      OD.convs[conv.id] = conv;
      conv.runs = (byConv[conv.id] || []).sort((x, y) => x.start - y.start);
      conv.runs.forEach((run, i) => { run.no = i + 1; run.origin = conv.origin; });
      if (conv.runs.length) { conv.start = conv.runs[0].start; conv.last = conv.runs[conv.runs.length - 1].start; }
    });
    OD.buildNodes?.();
  };
  OD.ORIGINS = {
    chat: { label: 'Czat', icon: 'chat' }, api: { label: 'API', icon: 'link' }, project: { label: 'ML Studio', icon: 'brain' },
    camera: { label: 'Kamera', icon: 'cameras' }, sched: { label: 'Harmonogram', icon: 'clock' }, dashboard: { label: 'Panel', icon: 'dashboard' },
  };
  OD.runTitle = (run) => {
    if (!run.classifier) return run.title || run.type;
    const input = run.allAttempts[0]?.inputs[0];
    const ref = input?.files[0];
    if (!ref) return run.type;
    const doc = OD.inputDocument(input, ref);
    return `Klasyfikacja · ${doc ? doc.name : ref.id} · w. ${ref.version}`;
  };
  OD.attemptModels = (a) => [a.model, ...(a.also || []).map((x) => x.model)];
  OD.inputLabel = (i) => (i.asset ? `${OD.ASSETS[i.asset].name}, wersja\u00a0${i.v}` : `${i.once}, wejście jednorazowe`);
  OD.inputId = (i, run) => i.asset || `WEJ-${run.id.split('-')[1]}-1`;
  OD.runInputs = (run) => {
    const seen = new Map();
    for (const input of run.allAttempts.flatMap((a) => a.inputs)) {
      const key = `${input.asset || input.once}@${input.v}`;
      const previous = seen.get(key);
      if (!previous) seen.set(key, input);
      else {
        const merged = { ...input, personal: OD.personalOf([previous.personal, input.personal]) };
        if (input.files || previous.files) {
          merged.files = [...new Map([...(previous.files || []), ...(input.files || [])].map((f) =>
            [`${f.id}@${f.version}#${f.decision}`, f])).values()];
        }
        seen.set(key, merged);
      }
    }
    return [...seen.values()];
  };
  const autoPersonal = (run) => {
    const inputs = OD.runInputs(run);
    const value = OD.personalOf(inputs.map((i) => i.personal));
    const files = inputs.flatMap((i) => i.files || []);
    const found = files.find((f) => f.personal === value);
    if (found) {
      const from = value === 'tak' ? `plik ${found.id}, wersja ${found.version} · ${found.source}`
        : value === 'nie' ? 'w użytych plikach nie wykryto danych osobowych'
          : `plik ${found.id}, wersja ${found.version} wymaga sprawdzenia`;
      return { value, from };
    }
    const input = inputs.find((i) => i.personal === value);
    return { value, from: input ? `z metadanych wejścia · ${OD.inputLabel(input)}`
      : run.status === 'live' ? 'trwa ustalanie wejść' : 'zadanie bez zbiorów wejściowych' };
  };
  OD.PERSONAL = { tak: 'Tak', nie: 'Nie', brak: 'Nie określono' };

  // ----- Worlds: the external-register view keeps its own copy of the state ---
  const makeJob = (run, world) => {
    const auto = autoPersonal(run);
    const job = {
      id: run.id, run, auto, personal: { ...auto, manual: false },
      purpose: run.purpose ? { ...run.purpose } : null,
      ref: OD.sampleReference(run.ref, world.external), log: [],
    };
    if (run.classifier) OD.assignOperation(world, job, ['scan']);
    else if (run.fresh && run.conv) OD.inheritForChat(world, job, run.sourceAsset);
    return job;
  };
  OD.makeWorld = (external) => {
    const world = {
      external, rules: OD.sampleRules(external), documents: OD.sampleDocuments(),
      activities: structuredClone(OD.ACTIVITIES), breaches: structuredClone(OD.BREACHES),
      metadata: Object.fromEntries(Object.values(OD.ASSETS).map((a) => [a.id, { value: a.personal, log: [] }])),
    };
    world.jobs = Object.fromEntries(OD.RUNS.filter((run) => !run.noAi).map((run) => [run.id, makeJob(run, world)]));
    return world;
  };
  // A run writes its record before the model starts and completes it afterwards.
  // An answer a person has already given by hand is never overwritten.
  OD.putRun = (run) => {
    if (!OD.RUNS.includes(run)) OD.RUNS.push(run);
    index();
    for (const world of Object.values(OD.worlds)) {
      const job = world.jobs[run.id];
      if (!job) world.jobs[run.id] = makeJob(run, world);
      else {
        job.auto = autoPersonal(run);
        if (!job.personal.manual) job.personal = { ...job.auto, manual: false };
      }
    }
  };
  OD.freshUi = () => ({
    ev: { open: new Set(['ROZ-7F21', 'ZAD-20489', 'W-20489-06']), sel: 'W-20489-06', range: '30d', origins: new Set(Object.keys(OD.ORIGINS)), who: '', only: '', q: '', showAll: new Set(), timeline: window.innerHeight >= 820 && window.innerWidth > 1020, inspector: window.innerWidth > 1020, at: null, scroll: 0 },
    jobs: { from: '', to: '', who: '', asset: '', model: '', personal: '', page: 1 },
    gaps: { kind: '' },
    act: { q: '', status: '', owner: '' }, brk: { q: '', status: '', owner: '' }, cat: { q: '', kind: '' }, files: { q: '', state: '', asset: '' },
    docs: { q: '', revoked: false }, scroll: {},
  });
  OD.clearNotices = () => document.querySelectorAll('tf-toast').forEach((el) => el.remove());
  OD.reset = () => {
    OD.clearNotices();
    OD.guideSearch = '';
    OD.resetFiles();
    OD.exercise = null;
    OD.RUNS = OD.RUNS.filter((run) => !run.fresh); OD.CONVERSATIONS = OD.CONVERSATIONS.filter((conv) => !conv.fresh);
    index();
    OD.worlds = { own: OD.makeWorld(false), out: OD.makeWorld(true) }; OD.ui = OD.freshUi(); OD.stack = [];
    OD.recording = true; // false = the AI job record cannot be written, so no job may start
    OD.resetChat?.();
  };
  OD.view = 'pelny';
  OD.reset();
  OD.me = () => OD.VIEWS[OD.view];
  OD.world = () => OD.exercise?.sample || (OD.me().external ? OD.worlds.out : OD.worlds.own);
  OD.partial = () => OD.exercise?.action === 'partial';
  const canListJob = (job) => {
    if (OD.partial() && job.run.start >= OD.START - 26 * 60000) return false;
    return OD.me().jobs === 'all' || (OD.me().jobs === 'own' && OD.isMine(job.run));
  };
  OD.job = (id) => {
    const job = OD.world().jobs[id];
    return job && canListJob(job) ? job : undefined;
  };
  OD.entry = (type, id) => OD.world()[type === 'act' ? 'activities' : 'breaches'].find((e) => e.id === id);

  // ----- Rights: one place decides, every screen, counter and export asks it --
  OD.isMine = (run) => run.who === OD.me().who;
  OD.runVisible = (run) => OD.me().events === 'all' || OD.isMine(run);
  OD.assetVisible = (id) => { const a = OD.ASSETS[id]; return OD.me().catalog === 'all' || a.owner === OD.me().who || (a.shared || []).includes(OD.me().who); };
  OD.jobList = () => (OD.me().jobs ? Object.values(OD.world().jobs).filter(canListJob).sort((a, b) => b.run.start - a.run.start) : []);
  OD.missing = (job) => {
    if (job.personal.value !== 'tak') return '';
    const purpose = !(job.purpose && job.purpose.text.trim()); const ref = !(job.ref && job.ref.id.trim());
    return purpose && ref ? 'both' : purpose ? 'purpose' : ref ? 'ref' : '';
  };
  OD.gaps = () => OD.jobList().filter((job) => OD.missing(job));

  // ----- Small visual pieces --------------------------------------------------
  const initials = (name) => name.split(' ').map((w) => w[0]).slice(0, 2).join('').toUpperCase();
  OD.avatar = (id, size = 'xs') => { const p = OD.who(id); return OD.PEOPLE[id] ? `<tf-avatar initials="${esc(initials(p.name))}" size="${size}" color="${p.color}"></tf-avatar>` : `<span class="svc">${ic('key')}</span>`; };
  OD.chip = (label, tone, icon) => `<tf-chip variant="outline" status="${tone}"${icon ? ` icon="${icon}"` : ''} label="${esc(label)}"></tf-chip>`;
  OD.STATUS = { ok: ['Gotowe', 'ok', 'check'], err: ['Błąd', 'err', 'x'], unknown: ['Wynik nieznany', 'warn', 'question'], live: ['W toku', 'info', 'clock'] };
  OD.statusChip = (s) => OD.chip(OD.STATUS[s][0], OD.STATUS[s][1]);
  OD.personalChip = (v) => OD.chip(OD.PERSONAL[v], { tak: 'accent', nie: 'neutral', brak: 'warn' }[v]);
  OD.ENTRY_TONE = { robocza: 'neutral', aktywna: 'ok', wycofana: 'neutral', otwarte: 'err', 'w analizie': 'warn', zgłoszone: 'info', zamknięte: 'neutral' };
  OD.entryChip = (s) => OD.chip(cap(s), OD.ENTRY_TONE[s]);
  OD.severityChip = (s) => OD.chip(cap(s), { niska: 'neutral', średnia: 'warn', wysoka: 'err' }[s]);
  OD.assetLink = (id, v) => {
    const a = OD.ASSETS[id];
    if (!OD.assetVisible(id)) return `<span class="mono">${id}</span>`;
    return `<a class="lnk" href="#/katalog/${id}${v ? `?v=${encodeURIComponent(v)}` : ''}">${esc(a.name)}</a>`;
  };
  OD.recordLink = (path, id, label, icon = '') => `<a class="record-link" href="#/${path}/${id}">${icon ? ic(icon) : ''}<span>${esc(label)}<span class="c2 mono">${esc(id)}</span></span>${ic('chevron-right')}</a>`;
  OD.jobLink = (run) => OD.recordLink('ochrona/zadania', run.id, run.conv ? run.type : OD.runTitle(run));
  OD.readOnly = (text) => `<span class="ro">${ic('lock')}${text}</span>`;
  OD.toast = (title, message, tone = 'success', subject = '') => {
    // A second save supersedes the first result for the same record.
    if (subject) {
      document.querySelectorAll('tf-toast[data-subject]').forEach((toast) => {
        if (toast.dataset.subject === subject) toast.remove();
      });
    }
    const toast = customElements.get('tf-toast').show({ tone, title, message, duration: 4500 });
    if (subject) toast.dataset.subject = subject;
  };

  // ----- Windows --------------------------------------------------------------
  OD.window = ({ title, subtitle, icon, width = 560, body, foot, mount, action }) => {
    // A previous confirmation would cover the next sheet's Save action.
    OD.clearNotices();
    const win = document.createElement('tf-window');
    const set = { title, subtitle, icon, width, buttons: 'close', draggable: '', modal: '', sheet: '' };
    Object.entries(set).forEach(([k, v]) => { if (v !== undefined) win.setAttribute(k, v); });
    win.innerHTML = `<div slot="body" class="win-body">${body}</div><div slot="footer">${foot}</div>`;
    document.body.appendChild(win);
    win.addEventListener('action', (e) => {
      if (e.detail.action === 'cancel') win.close(true);
      else if (e.detail.source === 'footer') action?.(e.detail.action, win);
    });
    mount?.(win);
    return win;
  };

  // ----- Routing ----------------------------------------------------------------
  const parse = (hash) => {
    const [path, query = ''] = String(hash || '').replace(/^#\/?/, '').split('?');
    const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
    return { parts, query: new URLSearchParams(query), hash: `#/${path}${query ? `?${query}` : ''}` };
  };
  OD.route = parse('#/zdarzenia');
  const setHash = (hash, replace) => {
    try { if (replace) history.replaceState(null, '', hash); else if (location.hash !== hash) location.hash = hash; } catch { /* an embedded copy may forbid addresses, the screen itself still changes */ }
  };
  const scroller = () => document.querySelector('.ev-rows') || document.querySelector('.main');
  const leave = () => { const el = scroller(); if (el) OD.ui.scroll[OD.route.hash.split('?')[0]] = el.scrollTop; };
  const show = (hash, { back = false } = {}) => {
    OD.route = parse(hash);
    OD.renderShell(); OD.renderMain();
    const el = scroller();
    if (el) el.scrollTop = back ? OD.ui.scroll[OD.route.hash.split('?')[0]] || 0 : 0;
    if (!back && navigator.userActivation.hasBeenActive) document.querySelector('.main h1')?.focus({ preventScroll: true });
    else if (back && navigator.userActivation.hasBeenActive) document.querySelector('.ev-row[data-sel]')?.focus({ preventScroll: true });
  };
  // `from` names the place we leave; the next screen offers the way back to it.
  OD.go = (hash, { from = '', replace = false } = {}) => {
    leave();
    if (from) OD.stack.push({ hash: OD.route.hash, label: from });
    else if (!replace) OD.stack = [];
    setHash(hash, replace); show(hash);
  };
  OD.back = () => {
    const prev = OD.stack.pop();
    if (!prev) return;
    setHash(prev.hash, true); show(prev.hash, { back: true });
  };
  OD.replaceHash = (hash) => { OD.route = parse(hash); setHash(hash, true); };
  OD.backLink = () => { const top = OD.stack[OD.stack.length - 1]; return top ? `<tf-button class="back" variant="ghost" size="sm" icon="arrow-left" data-do="back">Wróć do: ${esc(top.label)}</tf-button>` : ''; };
  OD.crumbs = (items) => `<div class="crumbs">${OD.backLink()}<tf-breadcrumb>${items.map(([text, href]) => `<tf-breadcrumb-item ${href ? `href="${href}"` : 'current'}>${esc(text)}</tf-breadcrumb-item>`).join('')}</tf-breadcrumb></div>`;
  OD.head = ({ icon, title, chips = '', sub = '', actions = '' }) => `<header class="card obj"><span class="obj-ic">${ic(icon)}</span><div class="obj-t"><div class="obj-l1"><h1 tabindex="-1">${esc(title)}</h1>${chips}</div><div class="obj-sub">${sub}</div></div><div class="obj-a">${actions}</div></header>`;
  OD.denied = () => `<div class="page"><tf-empty-state icon="lock" title="Brak dostępu" message="To konto nie może otworzyć tej strony."><tf-button variant="secondary" data-go="#/zdarzenia">Przejdź do Zdarzeń</tf-button> <tf-button variant="ghost" data-do="views">Zmień widok</tf-button></tf-empty-state></div>`;

  // Where we are, in words, for the way back.
  OD.placeName = () => {
    const [a, b, c] = OD.route.parts;
    if (a === 'scenariusze') return 'Scenariusze';
    if (a === 'projekt') return 'Projekt Umowy';
    if (a === 'czat') return 'Czat';
    if (a === 'zdarzenia') { const run = OD.selectedRun?.(); return run ? `Zdarzenia, ${run.no ? `pytanie ${run.no}` : OD.runTitle(run).toLowerCase()}` : 'Zdarzenia'; }
    if (a === 'katalog') return b ? OD.ASSETS[b]?.name || 'Katalog danych' : 'Katalog danych';
    if (c) return c;
    return { zadania: 'Zadania AI', braki: 'Do uzupełnienia', czynnosci: 'Czynności', naruszenia: 'Naruszenia', dokumenty: 'Dokumenty RODO' }[b] || 'Ochrona danych';
  };

  // ----- Shell ------------------------------------------------------------------
  const NAV = [
    { id: 'czat', label: 'Czat', icon: 'chat', href: '#/czat' },
    { id: 'zdarzenia', label: 'Zdarzenia', icon: 'activity', href: '#/zdarzenia' },
    { id: 'ochrona', label: 'Ochrona danych', icon: 'shield', href: '#/ochrona/zadania', if: () => OD.me().jobs || OD.me().act || OD.me().brk },
    { id: 'katalog', label: 'Katalog danych', icon: 'catalog', href: '#/katalog' },
  ];
  OD.renderShell = () => {
    if (!['ochrona', 'katalog'].includes(OD.route.parts[0])) OD.exercise = null;
    document.querySelector('.org').textContent = OD.ORG;
    const me = OD.me(); const here = OD.route.parts[0] || 'zdarzenia'; const gaps = OD.gaps().length;
    const items = NAV.filter((n) => !n.if || n.if()); const active = items.some((n) => n.id === here) ? 'nav-' + here : '';
    document.querySelector('.side-nav').innerHTML = items.map((n) => `<a class="nav-item${n.id === here ? ' active' : ''}" href="${n.href}" title="${n.label}"${n.id === here ? ' aria-current="page"' : ''}>${ic(n.icon)}<span>${n.label.replace(' danych', '')}${n.label.endsWith(' danych') ? '<span class="nav-long"> danych</span>' : ''}</span>${n.id === 'ochrona' && gaps ? `<b class="nav-count" title="${count(gaps, 'zadanie', 'zadania', 'zadań')} do uzupełnienia">${gaps}</b>` : ''}</a>`).join('');
    document.querySelectorAll('.me').forEach((el) => {
      el.innerHTML = `<tf-button variant="ghost" full-width data-do="views" aria-haspopup="dialog" title="Zmień osobę i uprawnienia">${OD.avatar(me.who, 'sm')}<span class="me-t"><b>${esc(me.role)}</b><small>${esc(me.label)}</small></span>${ic('settings', 'me-i')}</tf-button>`;
    });
    const bar = document.querySelector('.phone-nav');
    const sig = items.map((n) => n.id).join() + gaps;
    if (bar.dataset.sig !== sig) {
      bar.dataset.sig = sig;
      bar.innerHTML = `<tf-tabs variant="bar" layout="stacked" indicator="top" safe-area value="${active}">${items.map((n) => `<tf-tab id="nav-${n.id}" icon="${n.icon}"${n.id === 'ochrona' && gaps ? ` count="${gaps}"` : ''}>${n.label.replace(' danych', '')}</tf-tab>`).join('')}</tf-tabs>`;
      bar.firstChild.addEventListener('change', (e) => { if (e.target === bar.firstChild) OD.go(NAV.find((n) => 'nav-' + n.id === e.detail.value).href); });
    } else if (bar.firstChild.value !== active) bar.firstChild.value = active;
  };
  OD.renderMain = () => {
    const main = document.querySelector('.main'); const [a = 'zdarzenia', b, c] = OD.route.parts; const me = OD.me();
    main.classList.toggle('flush', a === 'zdarzenia' || a === 'czat');
    const screen = a === 'scenariusze' ? OD.guideScreen : a === 'zdarzenia' ? OD.eventsScreen : a === 'czat' ? OD.chatScreen
      : a === 'projekt' && b === 'umowy' && OD.sourceAllowed() ? OD.projectScreen
      : a === 'katalog' ? (b ? (OD.ASSETS[b] && OD.assetVisible(b) ? OD.assetScreen : null) : OD.catalogScreen)
        : a === 'ochrona' && b === 'dokumenty' && OD.canSeeDocuments() ? OD.documentsScreen
        : a === 'ochrona' ? (b === 'zadania' && me.jobs ? (c ? (OD.job(c) ? OD.jobScreen : null) : OD.jobsScreen)
          : b === 'braki' && me.jobs ? OD.gapsScreen
            : b === 'czynnosci' && me.act ? (c ? (OD.entry('act', c) ? () => OD.entryScreen('act', c) : null) : () => OD.registerScreen('act'))
              : b === 'naruszenia' && me.brk ? (c ? (OD.entry('brk', c) ? () => OD.entryScreen('brk', c) : null) : () => OD.registerScreen('brk')) : null)
          : null;
    const out = screen ? screen(b, c) : { html: OD.denied() };
    main.innerHTML = out.html;
    // On a phone a row becomes a card, and a card has room for every column.
    if (window.innerWidth <= 720) main.querySelectorAll('tf-column').forEach((col) => col.removeAttribute('hide-below'));
    out.mount?.(main);
    if (OD.exercise) OD.mountExercise(main);
  };
  OD.refresh = () => { const el = scroller(); const top = el ? el.scrollTop : 0; OD.renderShell(); OD.renderMain(); const now = scroller(); if (now) now.scrollTop = top; };

  OD.setView = (id) => {
    OD.clearNotices();
    if (OD.view !== id) {
      const { ev } = OD.ui;
      OD.ui = OD.freshUi();
      OD.ui.ev = ev;
      OD.resetChat();
    }
    OD.exercise = null;
    OD.view = id;
    OD.stack = [];
    OD.fixEvents();
    OD.refresh();
  };
  OD.canSeeDocuments = () => OD.me().act && OD.me().brk;
  OD.openViews = () => {
    let view = OD.view; let on = OD.recording;
    OD.window({
      title: 'Widok i przykładowe dane', subtitle: 'Sprawdź, co widzi osoba z innymi uprawnieniami', icon: 'eye', width: 760,
      body: `<tf-choice-group columns="2" value="${view}" aria-label="Kto ogląda">${Object.entries(OD.VIEWS).map(([id, v]) => `<tf-choice-card value="${id}" icon="${v.icon}" heading="${esc(v.role)}" description="${esc(v.hint)}" pill="${esc(v.label)}" pill-tone="neutral"></tf-choice-card>`).join('')}</tf-choice-group><tf-segmented size="md" label="Zapis ewidencji zadań AI" value="${on ? 'on' : 'off'}"><option value="on">Działa</option><option value="off">Nie działa</option></tf-segmented>`,
      foot: '<div class="wfoot"><tf-button variant="ghost" icon="restore" data-action="reset">Przywróć dane</tf-button><span class="grow"></span><tf-button variant="ghost" data-action="cancel">Anuluj</tf-button><tf-button variant="primary" data-action="save">Pokaż ten widok</tf-button></div>',
      mount: (win) => {
        win.querySelector('tf-choice-group').addEventListener('change', (e) => { if (e.detail?.value in OD.VIEWS) view = e.detail.value; });
        win.querySelector('tf-segmented').addEventListener('change', (e) => { e.stopPropagation(); on = e.detail.value === 'on'; });
      },
      action: (act, win) => {
        win.close(true);
        if (act === 'reset') { OD.view = 'pelny'; OD.reset(); OD.go('#/zdarzenia'); OD.toast('Przywrócono dane', 'Wszystkie zmiany zostały cofnięte.', 'info'); return; }
        OD.recording = on; OD.setView(view);
        OD.toast(`Widok: ${OD.me().role}`, on ? OD.me().label : `${OD.me().label}. Zapis ewidencji nie działa.`, 'info');
      },
    });
  };

  OD.start = () => {
    // Capture phase: an address inside a table cell must win over the row click.
    document.addEventListener('click', (e) => {
      const link = e.composedPath().find((n) => n.nodeType === 1 && n.tagName === 'A' && (n.getAttribute('href') || '').startsWith('#/'));
      if (link) {
        e.preventDefault(); e.stopPropagation();
        const hash = link.getAttribute('href');
        const chrome = link.closest('.side-nav, tf-breadcrumb');
        if (hash.startsWith('#/zdarzenia/') && OD.route.parts[0] === 'zdarzenia') OD.selectEvent(hash.split('/')[2], { reveal: true });
        else if (hash !== OD.route.hash) OD.go(hash, { from: chrome ? '' : OD.placeName() });
        return;
      }
      const el = e.composedPath().find((n) => n.nodeType === 1 && n.dataset && (n.dataset.go || n.dataset.do));
      if (!el) return;
      if (el.dataset.go) OD.go(el.dataset.go, { from: el.hasAttribute('data-keep') ? OD.placeName() : '' });
      else if (el.dataset.do === 'back') OD.back();
      else if (el.dataset.do === 'views') OD.openViews();
    }, true);
    window.addEventListener('hashchange', () => {
      if (parse(location.hash).hash === OD.route.hash || !location.hash) return;
      leave();
      const top = OD.stack[OD.stack.length - 1];
      const back = top && top.hash === parse(location.hash).hash;
      if (back) OD.stack.pop(); else OD.stack = [];
      show(location.hash, { back });
    });
    let width = window.innerWidth;
    window.addEventListener('resize', () => {
      const crossed = [720, 1020].some((w) => (width > w) !== (window.innerWidth > w));
      width = window.innerWidth;
      if (crossed) OD.refresh();
    });
    const first = parse(location.hash);
    OD.route = first.parts.length ? first : parse('#/zdarzenia');
    show(OD.route.hash);
  };
})();
