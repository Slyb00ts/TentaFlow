// ===== File: o01.js - O01 organisation structure: state, undo, draft, toolbar, side panel, context panel, search, presentation =====
(function () {
  'use strict';
  const PJ = window.PJ, O = window.ORG, C = window.O1C, W = window.O1W, V = window.O1V, esc = PJ.esc, icon = PJ.icon, pl = PJ.plural;
  const $ = (s, r) => (r || document).querySelector(s), $$ = (s, r) => Array.from((r || document).querySelectorAll(s));
  const sc = PJ.scene(), bar = $('.pj-toolbar'), body = $('.pj-body'), side = $('.pj-side');
  const tip = (t, k) => `data-tip="${esc(t)}" aria-label="${esc(t)}"${k ? ` data-kbd="${k}"` : ''}`;
  const VIEWS = { schemat: ['Schemat', 'sitemap'], lista: ['Osoby i stanowiska', 'users'], zastepstwa: ['Zastępstwa i nieobecności', 'calendar'], historia: ['Historia i plany zmian', 'history'], role: ['Role', 'tag'], typy: ['Typy jednostek', 'layers'] };
  const ADMIN_VIEWS = ['historia', 'role', 'typy'];
  if (sc.scene === 'pusta') { O.alone = true; O.save = () => {}; Object.assign(O.M, { snaps: [], plans: [], covers: [], away: [], drafts: {}, live: { units: {}, pos: {}, asg: {}, types: O.M.live.types, roles: O.M.live.roles } }); }
  if (sc.scene !== 'pracownik') PJ.setMe('hz'); else PJ.setMe('ew');

  const U = window.O1 = { view: 'schemat', mode: PJ.ui.get('mode', 'jednostki'), edit: false, draft: null, plan: null, preview: null, undo: [], redo: [], opts: Object.assign({ detail: 'auto', horiz: false, func: false, mini: true }, PJ.ui.get('opts', {})), collapsed: {}, expanded: {}, peek: {}, multi: {}, focus: null, closed: {}, sel: null, day: O.TODAY, hit: {}, path: [], changed: {}, inline: null };
  const admin = () => O.isAdmin();
  U.admin = admin;
  U.S = () => U.preview ? U.preview.state : U.edit ? U.draft : U.day === O.TODAY ? O.M.live : O.asOf(U.day);
  U.base = () => U.plan ? U.plan.base : U.from;

  // ----- Draft: every change is a copy, so undo is a list of states -----
  const mark = () => { U.changed = {}; const l = U.preview ? O.diff(U.preview.base, U.preview.state) : U.edit ? O.diff(U.base(), U.draft) : []; l.forEach(d => { U.changed[d.id] = 1; }); U.nChanges = l.length; };
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const keepDraft = () => { O.draft = U.edit && U.nChanges ? { state: U.draft, base: U.from, plan: U.plan && U.plan.id } : null; O.save(); };
  // The draft is kept per administrator. What somebody else saved in the meantime is merged in when the work is resumed.
  U.startEdit = function (plan) {
    if (!admin()) return;
    const d = O.draft, own = d && (!plan || d.plan === plan.id); U.preview = null; U.day = O.TODAY; U.undo = []; U.redo = []; U.multi = {};
    U.plan = plan || (d && d.plan ? O.M.plans.filter(p => p.id === d.plan)[0] || null : null); U.from = O.clone(O.M.live);
    U.draft = O.clone(own ? d.state : U.plan ? U.plan.after : O.M.live);
    if (own && !U.plan && !same(d.base, O.M.live)) { U.draft = O.merge(d.base, d.state, O.M.live).state; PJ.toast('Szkic uzupełniony o zmiany zapisane w międzyczasie.', { tone: 'info' }); }
    U.edit = true; roomy(true); U.go('schemat');
  };
  U.endEdit = function () { hush(); U.edit = false; U.draft = null; U.plan = null; U.undo = []; U.redo = []; U.inline = null; U.multi = {}; O.draft = null; O.save(); roomy(false); mark(); U.refresh(); };
  // editing needs the width: the platform menu folds for that time, the user's own setting is not touched
  const app = $('.app'); let navWas = null;
  function roomy(on) { if (on && navWas === null) { navWas = app.getAttribute('data-nt-nav'); app.setAttribute('data-nt-nav', 'collapsed'); } else if (!on && navWas !== null) { if (app.getAttribute('data-nt-nav') === 'collapsed') app.setAttribute('data-nt-nav', navWas); navWas = null; } }
  let last = null;
  U.change = function (label, fn, sel) {
    if (!U.edit) { if (!admin()) return; U.startEdit(); }
    const next = O.clone(U.draft); fn(next); O.fixMain(next);
    if (JSON.stringify(next) === JSON.stringify(U.draft)) { U.refresh(); return; }
    U.undo.push({ state: U.draft, label }); if (U.undo.length > 100) U.undo.shift(); U.redo = []; U.draft = next;
    if (sel) U.sel = sel;
    after(); if (last) last.close(); last = PJ.toast(label, { action: { label: 'Cofnij', run: () => { last = null; U.back(); } } });
  };
  function after() { mark(); keepDraft(); if (U.sel && !U.S()[U.sel.k === 'unit' ? 'units' : 'pos'][U.sel.id]) U.sel = null; U.refresh(); if (U.sel && U.view === 'schemat') C.reveal(node(U.sel)); }
  // the toast of an undone change must not offer to undo the change before it
  const hush = () => { if (last) last.close(); last = null; };
  U.back = () => { hush(); const u = U.undo.pop(); if (!u) return; U.redo.push({ state: U.draft, label: u.label }); U.draft = u.state; U.inline = null; after(); };
  U.fwd = () => { hush(); const r = U.redo.pop(); if (!r) return; U.undo.push({ state: U.draft, label: r.label }); U.draft = r.state; after(); };
  const snap = (state, title, source) => O.M.snaps.push({ id: O.uid('s'), date: O.TODAY, at: O.TODAY + ' 10:30', who: PJ.D.me, title, source, state: O.clone(state) });
  U.snap = snap;
  // takes one saved change back and leaves what was saved after it
  const takeBack = (s, prev) => { O.M.live = O.merge(s.state, prev, O.M.live).state; O.M.snaps = O.M.snaps.filter(x => x.id !== s.id); O.save(); U.refresh(); };
  U.saveNow = function () {
    const list = O.diff(O.M.live, U.draft), prev = O.M.live, n = list.length; O.M.live = O.clone(U.draft);
    snap(U.draft, n === 1 ? list[0].text : `${n} ${pl(n, 'zmiana', 'zmiany', 'zmian')} w strukturze`, 'edycja'); const s = O.M.snaps[O.M.snaps.length - 1];
    U.endEdit(); const hit = O.M.plans.filter(p => p.state === 'zatwierdzona' && p.date > O.TODAY && O.planMerge(p).open.length)[0];
    if (hit) PJ.toast(`Plan „${hit.name}” zamyka miejsce, w którym coś przybyło. Wskaż, dokąd to przenieść.`, { tone: 'warn', action: { label: 'Otwórz plan', run: () => { U.histSel = hit.id; U.go('historia'); } } });
    PJ.toast('Struktura zapisana, obowiązuje od teraz.', { undo: () => takeBack(s, prev) });
  };
  U.savePlan = function (v, state) {
    const p = U.plan || { id: O.uid('r'), author: PJ.D.me, base: O.clone(O.M.live), log: [] };
    Object.assign(p, { name: v.name, date: v.date, note: v.note || '', state, at: O.TODAY + ' 10:30', after: O.clone(U.draft), author: PJ.D.me }); p.log.push([O.TODAY + ' 10:30', PJ.D.me, state === 'szkic' ? 'zapisano szkic' : 'wysłano do zatwierdzenia']);
    if (O.M.plans.indexOf(p) < 0) O.M.plans.push(p);
    U.endEdit(); U.histSel = p.id; U.go('historia'); PJ.toast(state === 'szkic' ? 'Plan zapisany jako szkic.' : 'Plan czeka na zatwierdzenie przez drugiego administratora.');
  };
  // facts of a day (covers, absences, departures): no draft, they work at once
  // undo touches only the entries this change touched: whatever was entered after it stays
  U.fact = function (fn, msg) {
    const keep = ['covers', 'away', 'plans'], copy = () => { const c = {}; keep.forEach(k => { c[k] = {}; O.M[k].forEach(x => { c[k][x.id] = O.clone(x); }); }); return c; }, a = copy(); fn(); const b = copy(); O.save(); U.refresh();
    PJ.toast(msg, { undo: () => { keep.forEach(k => { const ids = Object.keys(Object.assign({}, a[k], b[k])).filter(id => !same(a[k][id], b[k][id])); O.M[k] = O.M[k].filter(x => ids.indexOf(x.id) < 0).concat(ids.filter(id => a[k][id]).map(id => a[k][id])); }); O.save(); U.refresh(); } });
  };
  // dictionaries: into the draft while one is open, else saved at once
  U.dict = function (label, fn) {
    if (U.edit) { U.change(label, fn); return; }
    const prev = O.M.live; O.M.live = O.clone(prev); fn(O.M.live); snap(O.M.live, label, 'ustawienia'); const s = O.M.snaps[O.M.snaps.length - 1]; O.save(); U.refresh();
    PJ.toast(label, { undo: () => takeBack(s, prev) });
  };

  // ----- Selection -----
  const node = s => { const S = U.S(); if (!s) return null; if (s.k === 'unit') return U.mode === 'jednostki' ? s.id : (S.units[s.id] || {}).head; return U.mode === 'osoby' ? s.id : (S.pos[s.id] || {}).unit; };
  U.select = function (s, o) { U.sel = s; U.path = (o && o.path) || []; ctx(o && o.tab, !(o && o.quiet)); if (U.view === 'schemat') { C.render(); if (s && PJ.isPhone() && !(o && o.quiet)) C.reveal(node(s)); } sideMarks(); dock(); };
  U.show = function (k, id, o) {
    const S = U.S(); if (k === 'person') { const p = O.mainPos(S, id); if (!p) { PJ.toast(O.pname(id) + ' nie ma stanowiska w tej strukturze.', { tone: 'info' }); return; } k = 'pos'; id = p; }
    if (!S[k === 'unit' ? 'units' : 'pos'][id]) { PJ.toast('Tego elementu nie ma już w strukturze.', { tone: 'info' }); return; }
    if (U.view !== 'schemat') U.go('schemat');
    const unit = k === 'unit' ? id : S.pos[id].unit; O.unitPath(S, unit).forEach(u => { if (u.id !== unit || U.mode === 'osoby') delete U.collapsed[u.id]; });
    if (k === 'pos') { U.expanded[unit] = 1; let m = O.managerPos(S, id), g = 0; while (m && g++ < 30) { delete U.collapsed[m]; m = O.managerPos(S, m); } }
    if (U.focus && O.subtree(S, U.focus).indexOf(unit) < 0) U.focus = null;
    if (k === 'pos' && U.mode === 'osoby') { let m = id, g = 0; while (m && g++ < 30) { U.peek[m] = 1; m = O.managerPos(S, m); } } else if (k === 'pos') U.peek[unit] = 1;
    U.select({ k, id }, { path: o && o.path ? pathOf(k, id) : [], tab: o && o.tab }); drawBar(); C.reveal(node(U.sel), true);
  };
  function pathOf(k, id) { const S = U.S(); if (U.mode === 'jednostki') return O.unitPath(S, k === 'unit' ? id : S.pos[id].unit).map(u => u.id); const out = []; let p = k === 'unit' ? S.units[id].head : id, g = 0; while (p && g++ < 30) { out.push(p); p = O.managerPos(S, p); } return out; }
  U.ask = a => { if (a[0] === 'replace') W.assign(a[1], a[2]); else W.pos(null, { unit: a[1], person: a[2] }); };

  // ----- Views -----
  U.go = function (v, o) {
    if (ADMIN_VIEWS.indexOf(v) >= 0 && !admin()) v = 'schemat';
    if (v !== 'schemat') { U.preview = null; U.inline = null; U.multi = {}; }
    U.view = v; mark(); PJ.setHomeTab({ title: v === 'schemat' ? 'Struktura organizacyjna' : VIEWS[v][0], icon: VIEWS[v][1] });
    if (v !== 'schemat' && !(o && o.keep)) { U.sel = null; }
    toolbar(); U.drawView(true); drawSide(); ctx();
  };
  U.refresh = function () { mark(); toolbar(); U.drawView(); drawSide(); ctx(); };
  U.drawView = function (fresh) {
    if (U.view === 'lista' && !fresh && V.listRefresh()) return;
    if (U.view !== 'schemat') { if (fresh || !body.querySelector('.o1-view')) body.innerHTML = '<div class="pj-body-scroll"><div class="o1-view"></div></div>'; const h = body.querySelector('.o1-view'), top = h.parentElement.scrollTop; h.className = 'o1-view is-' + U.view; h.innerHTML = ''; V[U.view](h); h.parentElement.scrollTop = top; return; }
    const S = U.S(); let mount = body.querySelector('.o1-canvas');
    if (!O.vals(S.units).length) { body.innerHTML = emptyHtml(); return; }
    if (!mount || fresh) { body.innerHTML = '<div class="o1-bar" data-bar hidden></div><div class="o1-canvas"></div>'; mount = body.querySelector('.o1-canvas'); drawBar(); C.mount(mount, U); requestAnimationFrame(firstFit); } else { drawBar(); C.render(); }
  };
  const firstFit = () => C.fit(null, { max: 1 });
  U.fitSoon = () => requestAnimationFrame(() => { if (U.view === 'schemat') C.fit(null, { smooth: true }); });
  function emptyHtml() {
    if (U.day !== O.TODAY) return `<div class="pj-empty o1-start">${icon('history')}<b>Dnia ${O.fmt(U.day)} nie było jeszcze struktury</b><button class="btn btn-primary" type="button" data-a="today">Wróć do dziś</button></div>`;
    if (!admin()) return `<div class="pj-empty o1-start">${icon('sitemap')}<b>Struktura nie jest jeszcze ułożona</b><span>Układa ją administrator organizacji.</span></div>`;
    const card = (a, ic, t, d) => `<button class="o1-way" type="button" data-a="${a}">${icon(ic)}<b>${t}</b><span>${d}</span></button>`;
    return `<div class="o1-start"><h3>Ułóż strukturę firmy</h3><div class="o1-ways">${card('template', 'layers', 'Zacznij od szablonu', 'Mała firma, działy albo piony. Potem podmieniasz nazwy.')}${card('paste', 'list', 'Wklej listę', 'Wcięcia tworzą drzewo, po dwukropku wpisujesz osobę.')}${card('import', 'upload', 'Wczytaj plik CSV', 'Na przykład z systemu kadrowego albo z Excela.')}${card('first', 'plus', 'Zacznij od zera', 'Jedna karta na start, resztę dodajesz plusami.')}</div></div>`;
  }
  function drawBar() {
    const b = body.querySelector('[data-bar]'); if (!b) return; let h = ''; const S = U.S(), many = Object.keys(U.multi).filter(x => S.pos[x]); if (U.focus && !S.units[U.focus]) U.focus = null;
    const branch = U.focus ? `<span class="o1-crumbs"><button class="pj-link" type="button" data-a="branch" data-v="">Cała firma</button>${O.unitPath(S, U.focus).slice(1).map((u, i, l) => icon('chevron-r') + (i === l.length - 1 ? `<b>${esc(u.name)}</b>` : `<button class="pj-link" type="button" data-a="branch" data-v="${u.id}">${esc(u.name)}</button>`)).join('')}</span>` : '';
    if (many.length) { b.hidden = false; b.setAttribute('data-kind', 'edit'); b.innerHTML = `${icon('check-square')}<span>Zaznaczone stanowiska: <b>${many.length}</b>. Przeciągnij je razem albo wybierz działanie.</span><button class="btn btn-sm" type="button" data-a="manymove" aria-haspopup="menu">${icon('move')}Przenieś do</button><button class="btn btn-sm" type="button" data-a="manyrole" aria-haspopup="menu">${icon('tag')}Zmień rolę</button><button class="btn btn-sm" type="button" data-a="manyclose">${icon('trash')}Zamknij stanowiska</button><button class="btn btn-sm btn-ghost" type="button" data-a="manyclear">Odznacz</button>`; return; }
    if (U.preview) { const p = U.preview.plan; h = `${icon('eye')}<span>Podgląd planu <b>${esc(p.name)}</b>, od ${O.fmt(p.date)}. Zmienione karty mają kropkę.</span><button class="btn btn-sm" type="button" data-a="plan" data-v="${p.id}">Szczegóły planu</button><button class="btn btn-sm" type="button" data-a="today">Zamknij podgląd</button>`; }
    else if (U.edit) h = `${icon('edit')}<span>${U.plan ? `Edytujesz plan <b>${esc(U.plan.name)}</b>, od ${O.fmt(U.plan.date)}.` : 'Edytujesz swój szkic, nikt go jeszcze nie widzi.'}</span>${branch}<span class="o1-keys"><kbd>Ctrl</kbd> klik zaznacza kilka <kbd>Enter</kbd> stanowisko <kbd>Tab</kbd> jednostka <kbd>F2</kbd> nazwa</span>`;
    else if (U.day !== O.TODAY) h = `${icon('history')}<span>Struktura z dnia <b>${O.fmt(U.day)}</b></span><button class="btn btn-sm" type="button" data-a="today">Wróć do dziś</button>`;
    else if (branch) h = icon('sitemap') + branch;
    b.hidden = !h; b.innerHTML = h; b.setAttribute('data-kind', U.edit ? 'edit' : 'info');
  }

  // ----- Toolbar -----
  const search = () => `<label class="search-box pj-search o1-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-search placeholder="Szukaj osoby, stanowiska, jednostki" aria-label="Szukaj w strukturze" autocomplete="off" spellcheck="false" value="${esc(U.q || '')}"></label>`;
  const shell = $('.pj-shell'), wide = () => app.getAttribute('data-nt-nav') === 'collapsed' && shell.getAttribute('data-side') !== 'open';
  function toolbar() {
    const key = U.view + U.edit; if (U.view === 'lista' && bar.getAttribute('data-key') === key) return; bar.setAttribute('data-key', key);
    const focus = document.activeElement && document.activeElement.matches('[data-search]'), n = O.vals(U.S().units).length, d = O.draft; let h = '';
    if (U.view !== 'schemat') h = (V.bar[U.view] ? V.bar[U.view]() : '<span class="pj-toolbar-spacer"></span>') + (U.edit ? `<button class="btn btn-secondary" type="button" data-a="view" data-v="schemat">${icon('edit')}Wróć do szkicu</button>` : '');
    else if (n) {
      h = `<div class="segmented" role="group" aria-label="Układ schematu"><button type="button" data-a="mode" data-v="jednostki" class="${U.mode === 'jednostki' ? 'active' : ''}">Jednostki</button><button type="button" data-a="mode" data-v="osoby" class="${U.mode === 'osoby' ? 'active' : ''}">Osoby</button></div>${search()}`;
      if (U.edit) { const w = O.warnings(U.S()).length;
        h += `<button class="pj-icon-btn" type="button" data-a="undo" ${tip(U.undo.length ? 'Cofnij: ' + U.undo[U.undo.length - 1].label : 'Nie ma czego cofnąć', 'Mod+Z')}${U.undo.length ? '' : ' disabled'}>${icon('undo')}</button><button class="pj-icon-btn" type="button" data-a="redo" ${tip(U.redo.length ? 'Ponów: ' + U.redo[U.redo.length - 1].label : 'Nie ma czego ponowić', 'Mod+Shift+Z')}${U.redo.length ? '' : ' disabled'}>${icon('redo')}</button><span class="pj-toolbar-spacer"></span>` +
          (w ? `<button class="btn btn-ghost o1-warnbtn" type="button" data-a="warnings" ${tip('Ostrzeżenia struktury')}>${icon('alert')}${w}</button>` : '') + `<button class="btn btn-ghost" type="button" data-a="changes" ${tip('Lista zmian w szkicu')}${U.nChanges ? '' : ' disabled'}>${icon('diff')}<span class="o1-bt">Zmiany</span> ${U.nChanges || 0}</button><button class="btn btn-secondary" type="button" data-a="addmenu" aria-haspopup="menu" ${tip('Dodaj jednostkę, stanowisko albo całą listę')}>${icon('plus')}<span class="o1-bt">Dodaj</span></button><button class="btn btn-ghost" type="button" data-a="discard" ${tip(U.nChanges ? 'Odrzuć szkic' : 'Zakończ edycję')}>${icon('x')}<span class="o1-bt">${U.nChanges ? 'Odrzuć' : 'Zakończ'}</span></button><button class="btn btn-primary" type="button" data-a="save"${U.nChanges ? '' : ' disabled'}>Zapisz…</button>`;
      } else h += `<span class="pj-toolbar-spacer"></span><button class="btn btn-ghost" type="button" data-a="me">${icon('user')}<span class="pj-btn-text">Moje miejsce</span></button><button class="btn btn-ghost" type="button" data-a="daymenu" aria-haspopup="menu">${icon('calendar')}${U.day === O.TODAY ? 'Dziś' : O.fmt(U.day)}</button><button class="pj-icon-btn" type="button" data-a="present" ${tip('Prezentacja na pełnym ekranie')}>${icon('monitor')}</button><button class="pj-icon-btn" type="button" data-a="optmenu" ${tip('Widok i eksport')} aria-haspopup="menu">${icon('sliders')}</button>` + (admin() ? `<button class="btn btn-primary" type="button" data-a="edit">${icon('edit')}${d ? 'Wróć do szkicu' : 'Edytuj'}</button>` : '');
      h += `<button class="pj-icon-btn" type="button" data-a="room" aria-pressed="${wide()}" ${tip(wide() ? 'Przywróć panele' : 'Więcej miejsca: schowaj panele')}>${icon('maximize')}</button>`;
    } else h = '<span class="pj-toolbar-spacer"></span>' + (U.edit ? '<button class="btn btn-ghost" type="button" data-a="discard">Odrzuć szkic</button>' : '');
    bar.innerHTML = h; dock(); if (focus) { const i = $('[data-search]', bar); if (i) { i.focus(); i.setSelectionRange(i.value.length, i.value.length); } }
  }

  // ----- Phone: the chart, the people and the details are tabs at the bottom -----
  function dock() {
    if (U.view !== 'schemat' || !O.vals(U.S().units).length) { PJ.dock(null); return; }
    const s = shell.getAttribute('data-side') === 'open', c = shell.getAttribute('data-ctx') === 'open';
    PJ.dock([{ id: 'chart', label: 'Schemat', icon: 'sitemap', on: !s && !c, run: () => { PJ.toggleSide(false); PJ.toggleCtx(false); } }, { id: 'side', label: U.edit ? 'Osoby' : 'Widoki', icon: U.edit ? 'users' : 'list', on: s, run: () => { PJ.toggleCtx(false); PJ.toggleSide(!s); } }, { id: 'ctx', label: U.edit ? 'Ustawienia' : 'Szczegóły', icon: U.edit ? 'sliders' : 'info', on: c, off: !U.sel, run: () => { PJ.toggleSide(false); PJ.toggleCtx(!c); if (!c) C.reveal(node(U.sel)); } }],
      U.edit ? [{ id: 'undo', label: 'Cofnij', icon: 'undo', off: !U.undo.length, run: () => U.back() }, { id: 'redo', label: 'Ponów', icon: 'redo', off: !U.redo.length, run: () => U.fwd() }] : []);
  }
  PJ.on('layout', dock);

  // ----- Search -----
  let res = [], at = 0, box = null;
  function find(q) {
    const S = U.S(), f = PJ.fold(q.trim()), out = []; if (!f) return out;
    O.vals(S.units).forEach(u => { const m = PJ.fuzzy(f, PJ.fold(u.name + ' ' + (u.short || '') + ' ' + u.code)); if (m) out.push({ k: 'unit', id: u.id, s: m.score, t: u.name, d: O.unitPath(S, u.id).slice(0, -1).map(x => x.short || x.name).join(' / ') || (S.types[u.type] || {}).name }); });
    O.vals(S.pos).forEach(p => { const h = O.holder(S, p.id), m = PJ.fuzzy(f, PJ.fold((h ? O.pname(h) : 'wakat') + ' ' + p.title)); if (m) out.push({ k: 'pos', id: p.id, s: m.score, t: h ? O.pname(h) : 'wakat', d: p.title + ', ' + S.units[p.unit].name, h }); });
    return out.sort((a, b) => b.s - a.s);
  }
  function searchRun(q) {
    U.q = q; res = find(q); at = 0; U.hit = {}; res.forEach(r => { U.hit[r.id] = 1; }); C.render(); drawRes();
  }
  function drawRes() {
    if (box) { box.remove(); box = null; } if (!U.q || !U.q.trim()) return;
    box = PJ.el(`<div class="o1-results" role="listbox">${res.slice(0, 8).map((r, i) => `<button type="button" role="option" aria-selected="${i === at}" data-res="${i}">${r.k === 'unit' ? `<span class="pj-av is-none">${icon('sitemap')}</span>` : C.av(r.h)}<span class="o1-who"><b>${esc(r.t)}</b><small>${esc(r.d)}</small></span></button>`).join('') || '<div class="pj-empty">Nic nie pasuje.</div>'}${res.length > 8 ? `<div class="o1-hint">i jeszcze ${res.length - 8}, zawęź wyszukiwanie</div>` : ''}</div>`);
    PJ.place(box, $('.o1-search', bar), { gap: 4 }); box.addEventListener('mousedown', e => { e.preventDefault(); const b = e.target.closest('[data-res]'); if (b) pick(+b.dataset.res); });
  }
  function pick(i) { const r = res[i]; if (!r) return; clearSearch(); U.show(r.k, r.id, { path: true }); }
  function clearSearch() { U.q = ''; U.hit = {}; res = []; if (box) { box.remove(); box = null; } const i = $('[data-search]', bar); if (i) { i.value = ''; i.blur(); } }
  bar.addEventListener('input', e => { if (e.target.matches('[data-search]')) searchRun(e.target.value); });
  bar.addEventListener('focusout', e => { if (e.target.matches('[data-search]') && box) setTimeout(() => { if (box) { box.remove(); box = null; } }, 80); });
  bar.addEventListener('keydown', e => { if (!e.target.matches('[data-search]')) return; if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); at = Math.max(0, Math.min(Math.min(res.length, 8) - 1, at + (e.key === 'ArrowDown' ? 1 : -1))); drawRes(); } if (e.key === 'Enter') { e.preventDefault(); pick(at); } if (e.key === 'Escape') { e.stopPropagation(); clearSearch(); C.render(); } });

  // ----- Side panel -----
  function drawSide() {
    const S = U.S(), st = O.stats(S), adm = admin(), waits = O.M.plans.filter(p => p.state === 'czeka').length, sq = $('[data-ppl-q]', side), q = sq ? sq.value : '', keepFocus = sq && document.activeElement === sq, top = $('.pj-side-scroll', side) ? $('.pj-side-scroll', side).scrollTop : 0;
    Array.from(side.children).forEach(c => { if (!c.classList.contains('pj-resize')) c.remove(); });
    const nav = (v, n, cls) => `<button class="pj-nav-item${U.view === v ? ' active' : ''}" type="button" data-a="view" data-v="${v}">${icon(VIEWS[v][1])}<span class="pj-nav-label">${VIEWS[v][0]}</span>${n ? `<span class="pj-nav-count${cls || ''}">${n}</span>` : ''}</button>`;
    const tree = (p, d) => O.kids(S, p).map(u => { const k = O.kids(S, u.id), cl = U.closed[u.id]; return `<div class="o1-tl" style="--d:${d};--c:var(--av-${u.color})">${k.length ? `<button class="pj-icon-btn is-sm" type="button" data-a="treefold" data-v="${u.id}" aria-expanded="${!cl}" aria-label="Zwiń albo rozwiń: ${esc(u.name)}">${icon('chevron-d')}</button>` : '<i></i>'}<button class="pj-nav-item" type="button" data-a="pickunit" data-v="${u.id}"${(u.short || u.name).length > 22 || u.short ? ` data-tip="${esc(u.name)}"` : ''}><em></em><span class="pj-nav-label">${esc(u.short || u.name)}</span><span class="pj-nav-count">${O.peopleIn(S, u.id, true).length || ''}</span></button></div>` + (cl ? '' : tree(u.id, d + 1)); }).join('');
    const sec = (t, inner, right) => `<section class="pj-sec" data-open="true"><div class="pj-sec-title o1-sec">${t}${right || ''}</div><div class="pj-sec-body">${inner}</div></section>`;
    side.insertAdjacentHTML('beforeend', `<header class="pj-side-head"><span class="pj-switch-ico">${icon('sitemap')}</span><span class="cell-2 o1-sh"><span class="pj-switch-name">Struktura</span><span class="pj-switch-sub">${st.people} ${pl(st.people, 'osoba', 'osoby', 'osób')}, ${st.units} ${pl(st.units, 'jednostka', 'jednostki', 'jednostek')}</span></span><div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń panel" data-tip="Zwiń panel" data-kbd="Mod+\\">${icon('panel-left')}</button></div></header><div class="pj-side-scroll">` +
      sec('Widoki', nav('schemat') + nav('lista', st.pos) + nav('zastepstwa') + (adm ? nav('historia', waits, ' is-alert') : '')) +
      (U.edit && U.view === 'schemat' ? sec('Osoby', `<label class="search-box pj-search o1-pplq"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-ppl-q placeholder="Kogo przeciągnąć na schemat" aria-label="Szukaj osoby do przeciągnięcia" autocomplete="off" value="${esc(q)}"></label><div data-ppl></div>`, `<span class="n">${O.free(S).length} bez stanowiska</span>`) : '') +
      (st.units ? sec('Jednostki', tree(null, 0)) : '') + (adm ? sec('Słowniki', nav('role', O.vals(S.roles).length) + nav('typy', O.vals(S.types).length)) : '') +
      `</div>${adm && st.units ? `<div class="pj-side-foot"><button class="pj-nav-item" type="button" data-a="warnings">${icon('alert')}<span class="pj-nav-label">Ostrzeżenia</span><span class="pj-nav-count${O.warnings(S).length ? ' is-alert' : ''}">${O.warnings(S).length || ''}</span></button></div>` : ''}`);
    drawPeople(); sideMarks(); $('.pj-side-scroll', side).scrollTop = top; if (keepFocus) { const i = $('[data-ppl-q]', side); if (i) { i.focus(); i.setSelectionRange(q.length, q.length); } }
  }
  function drawPeople() {
    const h = $('[data-ppl]', side); if (!h) return; const S = U.S(), f = PJ.fold($('[data-ppl-q]', side).value.trim());
    let l = PJ.D.people.map(p => ({ p, m: O.mainPos(S, p.id) })); l = f ? l.filter(x => PJ.fold(x.p.name).indexOf(f) >= 0) : l.filter(x => !x.m); l.sort((a, b) => !!a.m - !!b.m || a.p.name.localeCompare(b.p.name, 'pl'));
    h.innerHTML = l.slice(0, 8).map(x => `<div class="o1-pp" data-person="${x.p.id}" data-tip="Przeciągnij na stanowisko albo jednostkę"><i class="o1-grip">${icon('grip')}</i>${C.av(x.p.id)}<span class="o1-who"><b>${esc(x.p.name)}</b><small>${x.m ? esc(S.pos[x.m].title) : 'bez stanowiska'}</small></span><button class="pj-icon-btn is-sm" type="button" data-a="placeperson" data-v="${x.p.id}" aria-label="Przypisz: ${esc(x.p.name)}">${icon('plus')}</button></div>`).join('') || `<div class="o1-hint">${f ? 'Nikt nie pasuje.' : 'Wszyscy mają stanowisko.'}</div>`;
  }
  const sideMarks = () => $$('[data-a="pickunit"]', side).forEach(b => b.classList.toggle('active', !!U.sel && U.sel.k === 'unit' && U.sel.id === b.dataset.v && U.view === 'schemat'));
  side.addEventListener('input', e => { if (e.target.matches('[data-ppl-q]')) drawPeople(); });
  // on a phone the grip starts the drag, the rest of the row scrolls the list
  side.addEventListener('pointerdown', e => { const r = e.target.closest('[data-person]'); if (!r || e.target.closest('button') || e.button || e.pointerType === 'touch' && !e.target.closest('.o1-grip')) return; e.preventDefault(); const id = r.dataset.person; C.startDrag(e, ['person', id], `<b>${C.av(id, 'sm')}${esc(O.pname(id))}</b>`); });

  // ----- Context panel -----
  // dates of an absence belong to the person, the line above and the admins; everybody else sees only today's state
  U.seesDates = function (id) { const me = PJ.D.me; if (admin() || id === me) return true; const S = O.M.live; let p = O.mainPos(S, id), g = 0; while (p && g++ < 30) { p = O.managerPos(S, p); if (p && O.holder(S, p) === me) return true; } return false; };
  const props = r => `<dl class="pj-props">${r.filter(Boolean).map(x => `<dt>${x[0]}</dt><dd>${x[1]}</dd>`).join('')}</dl>`;
  const link = (k, id, t) => `<button class="pj-link" type="button" data-a="show" data-v="${k}:${id}">${esc(t)}</button>`;
  const pLink = (S, pid) => pid && S.pos[pid] ? `<button class="o1-plink" type="button" data-a="show" data-v="pos:${pid}">${C.av(O.holder(S, pid), 'sm')}<span>${esc(O.pname(O.holder(S, pid)))}</span></button>` : 'brak';
  const rowBtn = (S, pid) => { const h = O.holder(S, pid); return `<button class="o1-prow" type="button" data-a="show" data-v="pos:${pid}">${C.av(h)}<span class="o1-who"><b>${esc(O.pname(h))}</b><small>${esc(S.pos[pid].title)}</small></span></button>`; };
  const tabNow = () => { const t = $('.pj-ctx-tab.active'); return t && t.getAttribute('data-ctx-tab'); };
  // open: somebody asked for it. On a phone the panel covers half of the chart, so a redraw alone does not bring it up
  function ctx(tab, open) {
    const s = U.sel, S = U.S(); if (!s || !S[s.k === 'unit' ? 'units' : 'pos'][s.id]) { PJ.ctx(null); return; }
    const want = tab || tabNow(), v = s.k === 'unit' ? unitCtx(S, s.id) : posCtx(S, s.id), top = $('.pj-ctx-body') ? $('.pj-ctx-body').scrollTop : 0;
    PJ.ctx(v, { tab: v.tabs.some(t => t.id === want) ? want : v.tabs[0].id, open: open || !PJ.isPhone() }); if ($('.pj-ctx-body') && U.lastCtx === s.k + s.id) $('.pj-ctx-body').scrollTop = top; U.lastCtx = s.k + s.id;
  }
  const K = W.kit, fld = (f, html) => html.replace(/name="[^"]*"/, 'data-f="' + f + '"');
  function unitCtx(S, id) {
    const u = S.units[id], own = O.posOf(S, id), kids = O.kids(S, id), all = O.peopleIn(S, id, true).length, vac = O.vacIn(S, id, true).length;
    return { type: (S.types[u.type] || {}).name, icon: (S.types[u.type] || {}).icon, key: u.code, title: u.name, sub: esc(O.unitPath(S, id).slice(0, -1).map(x => x.name).join(' / ')), menu: () => menuFor('unit', id), tabs: [
      { id: 'szczegoly', label: 'Szczegóły', render: () => U.edit ? K.form([K.row('Nazwa', fld('u.name', K.inp('x', u.name))), K.row('Krótka nazwa', fld('u.short', K.inp('x', u.short || '', { ph: 'na małe karty i do listy' }))), K.row('Typ', fld('u.type', K.sel('x', K.typeOpts(S), u.type))), K.row('Pod', fld('u.parent', K.sel('x', [['', 'najwyższy poziom']].concat(K.unitOpts(S, O.subtree(S, id))), u.parent))), K.row('Kierownik', fld('u.head', K.sel('x', [['', 'brak kierownika']].concat(own.map(p => [p.id, O.pname(O.holder(S, p.id)) + ' · ' + p.title])), u.head))), K.row('Zastępcy', esc(u.deputies.map(d => O.pname(O.holder(S, d))).join(', ') || 'brak'))], 'is-ctx') + `<div class="pj-actions"><button class="btn btn-sm" type="button" data-a="editunit" data-v="${id}">${icon('sliders')}Kod, kolor, zastępcy</button><button class="btn btn-sm" type="button" data-a="newposin" data-v="${id}">${icon('plus')}Stanowisko</button><button class="btn btn-sm" type="button" data-a="addchild" data-v="${id}">${icon('plus')}Jednostka</button><button class="btn btn-sm btn-ghost" type="button" data-a="delunit" data-v="${id}">${icon('trash')}Usuń</button></div>`
        : props([['Kierownik', u.head ? pLink(S, u.head) : '<span class="o1-warn">brak kierownika</span>'], u.deputies.length && ['Zastępcy', u.deputies.map(d => pLink(S, d)).join('')], ['Osoby', `${all}${vac ? `, ${vac} ${pl(vac, 'wakat', 'wakaty', 'wakatów')}` : ''}`], u.parent && ['Pod', link('unit', u.parent, S.units[u.parent].name)], kids.length && ['Jednostki', kids.map(k => link('unit', k.id, k.name)).join('')]]) },
      { id: 'osoby', label: 'Osoby', n: own.length, render: () => `<div>${C.rowsOf(S, u).map(r => rowBtn(S, r.p.id)).join('') || '<div class="o1-hint">Nie ma jeszcze stanowisk.</div>'}</div>` + (U.edit ? `<button class="btn btn-sm" type="button" data-a="newposin" data-v="${id}">${icon('plus')}Dodaj stanowisko</button>` : '') }
    ] };
  }
  function posCtx(S, id) {
    const p = S.pos[id], h = O.holder(S, id), a = O.asgOf(S, id)[0], P = O.person(h), u = S.units[p.unit], rep = O.reportsOf(S, id), m = O.managerPos(S, id), day = U.day, off = h && O.isAway(h, day), sees = h && U.seesDates(h), aw = h && O.M.away.filter(x => x.person === h && x.to > O.TODAY).sort((x, y) => x.from < y.from ? -1 : 1), cv = h && O.coverList().filter(x => x.person === h && x.to > O.TODAY), others = h ? O.asgsOfPerson(S, h).filter(x => x.pos !== id) : [], leaving = h && O.leaveOf(h);
    const self = h === PJ.D.me, may = self || admin(), acc = P && P.kind !== 'ext';
    const tabs = [{ id: 'szczegoly', label: 'Szczegóły', render: () => (h ? `<div class="o1-face">${C.av(h, 'xl')}<span class="o1-who"><b>${esc(P.name)}</b><small>${esc(P.email || 'bez adresu e-mail')}</small></span>${may && acc ? `<button class="pj-icon-btn" type="button" data-a="photo" data-v="${h}" ${tip(O.M.photos[h] ? 'Zmień albo usuń zdjęcie' : 'Dodaj zdjęcie')}>${icon('image')}</button>` : ''}</div>` : '') +
      (U.edit ? K.form([K.row('Osoba', `<button class="btn btn-sm" type="button" data-a="assign" data-v="${id}">${icon('user-plus')}${h ? 'Zmień osobę' : 'Przypisz osobę'}</button>${h ? ` <button class="btn btn-sm btn-ghost" type="button" data-a="unassign" data-v="${id}">Zwolnij</button>` : ''}`), K.row('Stanowisko', fld('p.title', K.inp('x', p.title))), K.row('Rola', fld('p.role', K.sel('x', K.roleOpts(S), p.role))), K.row('Jednostka', fld('p.unit', K.sel('x', K.unitOpts(S), p.unit))), K.row('Raportuje do', fld('p.reports', K.sel('x', [['', 'kierownik jednostki']].concat(K.posOpts(S, [id].concat(O.below(S, id)))), p.reports))),
        a ? K.row('Rodzaj', fld('a.type', K.sel('x', [['stale', 'stałe'], ['po', 'p.o.'], ['kontraktor', 'kontraktor']], a.type))) : '', a ? K.row('Część etatu', fld('a.share', K.inp('x', a.share, { type: 'number', min: .05, max: 1, step: .05 }))) : '', others.length && a ? K.row('Główne', `<button class="o1-tog" type="button" role="switch" aria-checked="${a.main}" data-a="setmain" data-v="${id}"><span class="toggle${a.main ? ' on' : ''}"></span>${a.main ? 'tak' : 'nie'}</button>`) : '',
        K.row('Współpraca', p.functional.map(t => `<span class="o1-chip">${esc(O.pname(O.holder(S, t)))}<button type="button" data-a="delfunc" data-v="${id}:${t}" aria-label="Usuń linię funkcjonalną">${icon('x')}</button></span>`).join('') + fld('p.func', K.sel('x', [['', 'Dodaj linię funkcjonalną…']].concat(K.posOpts(S, [id].concat(p.functional))), '')), 'Linia funkcjonalna pokazuje, z kim pracuje na co dzień. Nie zmienia przełożonego.')], 'is-ctx') + `<div class="pj-actions"><button class="btn btn-sm" type="button" data-a="editpos" data-v="${id}">${icon('sliders')}Wszystkie pola</button><button class="btn btn-sm btn-ghost" type="button" data-a="delpos" data-v="${id}">${icon('trash')}Zamknij stanowisko</button></div>`
        : props([['Stanowisko', esc(p.title)], ['Rola', esc((S.roles[p.role] || {}).name || 'brak')], ['Jednostka', link('unit', u.id, u.name)], ['Przełożony', p.staff && !m ? 'poza linią' : pLink(S, m)], p.functional.length && ['Współpraca', p.functional.map(x => pLink(S, x)).join('')], a && (a.type !== 'stale' || a.share !== 1) && ['Umowa', `${O.TYPE_A[a.type]}, ${O.share(a.share)}`], others.length && ['Także', others.map(x => link('pos', x.pos, S.pos[x.pos].title + ', ' + S.units[S.pos[x.pos].unit].name)).join('')], P && P.firm && ['Firma', esc(P.firm)], leaving && ['Odejście', 'ostatni dzień: ' + O.fmt(leaving.date)]]) +
          (h && acc ? `<div><div class="pj-sec-title">${icon('calendar')}Nieobecność i zastępstwo</div>` + (sees ? (aw.length || cv.length ? aw.map(x => `<div class="o1-prow is-flat">${icon('calendar')}<span class="o1-who"><b>${O.fmtS(x.from)} - ${O.fmt(O.lastDay(x.to))}</b><small>nieobecność</small></span></div>`).join('') + cv.map(x => `<div class="o1-prow is-flat">${C.av(x.by)}<span class="o1-who"><b>${esc(O.pname(x.by))}</b><small>zastępuje: ${W.SCOPE[x.scope]}, ${O.fmtS(x.from)} - ${O.fmtS(O.lastDay(x.to))}</small></span></div>`).join('') : '<div class="o1-hint">Nic nie wpisano.</div>') : `<div class="o1-hint">${off ? 'Dziś ma nieobecność.' : 'Dziś dostępna osoba.'}</div>`) + (may ? `<div class="pj-actions"><button class="btn btn-sm" type="button" data-a="newaway" data-v="${h}">${icon('plus')}Nieobecność</button><button class="btn btn-sm" type="button" data-a="newcover" data-v="${h}">${icon('plus')}Zastępstwo</button>${admin() && !leaving ? `<button class="btn btn-sm btn-ghost" type="button" data-a="leave" data-v="${h}">Odejście z firmy</button>` : ''}</div>` : '') + '</div>' : '')) }];
    if (rep.length) tabs.push({ id: 'podwladni', label: 'Podwładni', n: rep.length, render: () => `<div>${rep.map(r => rowBtn(S, r.id)).join('')}</div>` });
    if (m) tabs.push({ id: 'przelozeni', label: 'Przełożeni', render: () => { const out = []; let x = m, g = 0; while (x && g++ < 30) { out.push(x); x = O.managerPos(S, x); } return `<ol class="o1-chain">${out.map(q => { const w = O.holder(S, q), gone = !w || O.isAway(w, day); return `<li>${rowBtn(S, q)}${gone ? `<div class="o1-sub">${w ? 'nieobecność' : 'wakat'}, ${esc(O.standText(S, q, day))}</div>` : ''}</li>`; }).join('')}</ol>`; } });
    return { type: h ? 'Osoba' : 'Wakat', icon: h ? 'user' : 'user-plus', title: h ? P.name : p.title, sub: esc(p.title + ', ' + u.name) + (off ? PJ.st('warn', day === O.TODAY ? 'dziś nieobecność' : 'nieobecność') : '') + (a && a.type === 'po' ? PJ.st('info', 'p.o.') : '') + (h && P.kind === 'ext' ? PJ.st('muted', 'osoba zewnętrzna') : ''), menu: () => menuFor('pos', id), tabs };
  }
  // quick fields of the panel write straight into the draft
  document.addEventListener('change', e => {
    const f = e.target.getAttribute && e.target.getAttribute('data-f'); if (!f || !U.sel) return; const id = U.sel.id, v = e.target.value.trim(), S = U.S(), lbl = U.sel.k === 'unit' ? S.units[id].name : O.posLabel(S, id);
    const run = { 'u.name': s => { s.units[id].name = v; }, 'u.short': s => { s.units[id].short = v; }, 'u.type': s => { s.units[id].type = v; }, 'u.parent': s => { s.units[id].parent = v || null; }, 'u.head': s => { s.units[id].head = v || null; s.units[id].deputies = s.units[id].deputies.filter(d => d !== v); }, 'p.title': s => { s.pos[id].title = v; }, 'p.role': s => { s.pos[id].role = v; }, 'p.unit': s => O.movePos(s, id, v), 'p.reports': s => { if (v) O.setManager(s, id, v); else s.pos[id].reports = null; }, 'p.func': s => { if (v) s.pos[id].functional.push(v); }, 'a.type': s => { O.asgOf(s, id)[0].type = v; }, 'a.share': s => { O.asgOf(s, id)[0].share = +v; } }[f];
    if ((f === 'u.name' || f === 'p.title') && !v) { PJ.toast('Nazwa nie może być pusta.', { tone: 'warn' }); ctx(); return; }
    if (f === 'a.share' && !(+v >= .05 && +v <= 1)) { PJ.toast('Część etatu to liczba od 0,05 do 1.', { tone: 'warn' }); ctx(); return; }
    U.change('Zmienione: ' + lbl, run);
  });

  // ----- Menus -----
  function unitTargets(S, id, run) { return O.vals(S.units).filter(u => !O.cantMoveUnit(S, id, u.id)).map(u => ({ label: u.name, html: `<i class="o1-dot" style="--c:var(--av-${u.color})"></i>`, run: () => run(u.id) })); }
  function menuFor(k, id) {
    const S = U.S(), it = [];
    if (k === 'unit') {
      const u = S.units[id], sib = O.kids(S, u.parent), i = sib.findIndex(x => x.id === id), swap = d => U.change('Zmieniona kolejność: ' + u.name, s => { const l = O.kids(s, u.parent), a = l.splice(i, 1)[0]; l.splice(i + d, 0, a); l.forEach((x, j) => { x.order = j + 1; }); });
      if (U.edit) it.push({ label: 'Edytuj…', icon: 'edit', run: () => W.unit(id) }, { label: 'Zmień nazwę', icon: 'type', kbd: 'F2', run: () => { if (U.mode !== 'jednostki') W.unit(id); else { U.inline = { k: 'unit', id }; C.render(); } } }, { sep: true }, { label: 'Dodaj stanowisko', icon: 'user-plus', run: () => W.pos(null, { unit: id }) }, { label: 'Dodaj jednostkę pod spodem', icon: 'plus', run: () => U.act('addchild', id) }, { label: 'Przenieś pod', icon: 'move', items: [{ header: 'Nowa jednostka nadrzędna' }].concat(u.parent ? [{ label: 'Najwyższy poziom', icon: 'arrow-up', run: () => U.change(u.name + ' na najwyższym poziomie', s => { s.units[id].parent = null; }) }] : [], unitTargets(S, id, t => U.change(`${u.name} pod: ${S.units[t].name}`, s => { s.units[id].parent = t; s.units[id].order = O.uid('n').slice(2) * 1; }))) }, i > 0 && { label: 'Przesuń wcześniej', icon: 'arrow-l', run: () => swap(-1) }, i < sib.length - 1 && { label: 'Przesuń dalej', icon: 'arrow-r', run: () => swap(1) }, { label: 'Powiel z wakatami', icon: 'copy', run: () => dup(id) }, { sep: true });
      else it.push({ label: 'Szczegóły', icon: 'info', run: () => { U.show('unit', id); PJ.toggleCtx(true); } }, admin() && !U.preview && U.day === O.TODAY && { label: 'Edytuj…', icon: 'edit', run: () => { U.startEdit(); W.unit(id); } });
      it.push(u.parent && U.focus !== id && { label: 'Pokaż tylko tę gałąź', icon: 'focus', run: () => U.act('branch', id) }, { label: 'Osoby jako lista', icon: 'table', run: () => { U.listUnit = id; U.go('lista'); } }, { label: 'Eksportuj gałąź…', icon: 'download', run: () => W.export(id) });
      if (U.edit) it.push({ sep: true }, { label: 'Usuń…', icon: 'trash', danger: true, kbd: 'Del', run: () => W.delUnit(id) });
      return it.filter(Boolean);
    }
    const p = S.pos[id], h = O.holder(S, id), u = S.units[p.unit], head = u.head === id, dep = u.deputies.indexOf(id) >= 0, acc = h && O.person(h).kind !== 'ext';
    if (U.edit) it.push({ label: 'Zaznacz kilka', icon: 'check-square', checked: !!U.multi[id], run: () => { if (U.multi[id]) delete U.multi[id]; else U.multi[id] = 1; U.sel = null; U.refresh(); } }, { label: h ? 'Zmień osobę…' : 'Przypisz osobę…', icon: 'user-plus', run: () => W.assign(id) }, h && { label: 'Zwolnij stanowisko', icon: 'user', run: () => U.act('unassign', id) }, { label: 'Edytuj…', icon: 'edit', run: () => W.pos(id) }, { sep: true }, !head && { label: 'Ustaw jako kierownika', icon: 'crown', run: () => U.change('Kierownik: ' + O.posLabel(S, id), s => { const x = s.units[p.unit]; x.head = id; x.deputies = x.deputies.filter(d => d !== id); s.pos[id].staff = false; }) }, !head && { label: 'Zastępca kierownika', icon: 'users', checked: dep, run: () => U.change((dep ? 'Już nie zastępca: ' : 'Zastępca: ') + O.posLabel(S, id), s => { const x = s.units[p.unit]; if (dep) x.deputies = x.deputies.filter(d => d !== id); else x.deputies.push(id); }) }, !head && { label: 'Sztabowe, poza linią', icon: 'share', checked: p.staff, run: () => U.change('Sztabowe: ' + O.posLabel(S, id), s => { s.pos[id].staff = !p.staff; }) }, { label: 'Przenieś do', icon: 'move', items: [{ header: 'Nowa jednostka' }].concat(O.vals(S.units).filter(x => x.id !== p.unit).map(x => ({ label: x.name, html: `<i class="o1-dot" style="--c:var(--av-${x.color})"></i>`, run: () => U.change(`${O.posLabel(S, id)} do: ${x.name}`, s => O.movePos(s, id, x.id)) }))) }, { label: 'Powiel jako wakat', icon: 'copy', run: () => { const n = O.uid('p'); U.change('Nowe stanowisko: ' + p.title, s => { s.pos[n] = Object.assign(O.clone(p), { id: n, order: p.order + .1 }); }, { k: 'pos', id: n }); } }, { sep: true });
    else it.push({ label: 'Szczegóły', icon: 'info', run: () => { U.show('pos', id); PJ.toggleCtx(true); } });
    it.push({ label: 'Pokaż przełożonych', icon: 'arrow-up', run: () => U.show('pos', id, { path: true }) });
    if (acc && (admin() || h === PJ.D.me)) it.push({ label: 'Nieobecność…', icon: 'calendar', run: () => W.away(null, h) }, { label: 'Zastępstwo…', icon: 'users', run: () => W.cover(null, h) });
    if (acc && admin() && !U.edit) it.push({ label: 'Odejście z firmy…', icon: 'move', run: () => W.leave(h) });
    if (U.edit) it.push({ sep: true }, { label: 'Zamknij stanowisko…', icon: 'trash', danger: true, kbd: 'Del', run: () => W.delPos(id) });
    return it.filter(Boolean);
  }
  U.cardMenu = (anchor, k, id) => PJ.menu(anchor, menuFor(k, id)); U.menuFor = menuFor;
  function dup(id) { const S = U.S(), m = {}, root = O.uid('u'); m[id] = root; O.subtree(S, id).forEach(x => { m[x] = m[x] || O.uid('u'); }); U.change('Powielona jednostka: ' + S.units[id].name, s => { const pm = {}; O.subtree(S, id).forEach(x => { O.posOf(S, x).forEach(p => { const n = O.uid('p'); pm[p.id] = n; }); }); O.subtree(S, id).forEach(x => { const o = S.units[x], c = W.codeOf(s, o.name); s.units[m[x]] = Object.assign(O.clone(o), { id: m[x], code: c, name: x === id ? o.name + ' (kopia)' : o.name, parent: m[o.parent] || o.parent, head: pm[o.head] || null, deputies: o.deputies.map(d => pm[d]), order: x === id ? o.order + .1 : o.order }); O.posOf(S, x).forEach(p => { s.pos[pm[p.id]] = Object.assign(O.clone(p), { id: pm[p.id], unit: m[x], reports: pm[p.reports] || null, functional: [] }); }); }); }, { k: 'unit', id: root }); }

  // ----- Presentation -----
  let pres = null;
  function present() {
    const S = U.S(), root = O.kids(S, null)[0]; if (!root) return; if (U.mode !== 'jednostki') { U.mode = 'jednostki'; } U.collapsed = {}; U.focus = null; U.sel = null; U.path = [];
    pres = { i: 0, steps: [null].concat(O.kids(S, root.id).map(u => u.id)) }; ctx(); document.body.classList.add('o1-present'); body.insertAdjacentHTML('beforeend', '<div class="o1-pres"></div>'); const fs = document.documentElement.requestFullscreen; if (fs) document.documentElement.requestFullscreen().catch(() => { /* the presentation works inside the page as well */ });
    C.render(); setTimeout(step, 80);
  }
  function step() { if (!pres) return; const S = U.S(), id = pres.steps[pres.i], u = id && S.units[id]; $('.o1-pres', body).innerHTML = `<button class="pj-icon-btn" type="button" data-a="presprev" ${tip('Wstecz')}${pres.i ? '' : ' disabled'}>${icon('arrow-l')}</button><span><b>${esc(u ? u.name : PJ.D.org.name)}</b><small>${pres.i + 1} z ${pres.steps.length}${u && u.head ? ' · ' + esc(O.pname(O.holder(S, u.head))) : ''}</small></span><button class="pj-icon-btn" type="button" data-a="presnext" ${tip('Dalej')}${pres.i < pres.steps.length - 1 ? '' : ' disabled'}>${icon('arrow-r')}</button><button class="btn btn-sm" type="button" data-a="presend">Zakończ</button>`; U.path = id ? O.subtree(S, id) : []; C.render(); C.fit(id ? O.subtree(S, id) : null, { smooth: true, max: 1.5, pad: 60 }); }
  function presEnd() { if (!pres) return; pres = null; U.path = []; document.body.classList.remove('o1-present'); const p = $('.o1-pres', body); if (p) p.remove(); if (document.fullscreenElement) document.exitFullscreen(); toolbar(); C.render(); setTimeout(firstFit, 60); }
  document.addEventListener('fullscreenchange', () => { if (pres && !document.fullscreenElement) presEnd(); else if (pres) setTimeout(step, 120); });

  // ----- Actions -----
  const opt = k => { U.opts[k] = !U.opts[k]; PJ.ui.set('opts', U.opts); C.render(); if (k === 'horiz') U.fitSoon(); };
  const detail = v => ({ label: { auto: 'Dobierz do powiększenia', 0: 'Tylko nazwy jednostek', 1: 'Kierownik i twarze zespołu', 2: 'Wszystkie osoby' }[v], checked: String(U.opts.detail) === v, run: () => { U.opts.detail = v; PJ.ui.set('opts', U.opts); C.setLevel(); } });
  // folds everything below a level of the structure: 1 is the top
  function openTo(n) { const S = U.S(); U.collapsed = {}; if (U.mode === 'jednostki') O.vals(S.units).forEach(u => { if (O.unitPath(S, u.id).length >= n && O.kids(S, u.id).length) U.collapsed[u.id] = 1; }); else O.vals(S.pos).forEach(p => { let d = 1, m = O.managerPos(S, p.id); while (m && d < 30) { d++; m = O.managerPos(S, m); } if (d >= n && O.reportsOf(S, p.id).length) U.collapsed[p.id] = 1; }); C.render(); U.fitSoon(); }
  function quit() { const go = () => { const keep = O.clone(U.draft), p = U.plan, n = U.nChanges, from = U.from; U.endEdit(); if (n) PJ.toast('Szkic odrzucony.', { undo: () => { O.draft = { state: keep, base: from, plan: p && p.id }; U.startEdit(p); } }); }; if (!U.nChanges) { go(); return; } W.open({ title: 'Odrzucić szkic?', icon: 'alert', size: 'sm', ok: 'Odrzuć', danger: true, left: '<button class="btn btn-ghost" type="button" data-later>Zostaw na później</button>', body: `<p>Zmiany w szkicu: ${U.nChanges}. Obowiązująca struktura się nie zmieni.</p>`, onOpen: el => el.querySelector('[data-later]').addEventListener('click', () => { const d = O.draft; PJ.closeWindow(); U.endEdit(); O.draft = d; O.save(); U.refresh(); PJ.toast('Szkic czeka pod przyciskiem „Wróć do szkicu”.'); }), onOk: go }); }
  function photo(id) { const pickFile = () => { const i = document.createElement('input'); i.type = 'file'; i.accept = 'image/png,image/jpeg,image/webp'; i.addEventListener('change', () => { const f = i.files[0]; if (!f) return; if (!/^image\/(png|jpeg|webp)$/.test(f.type)) { PJ.toast('Wybierz zdjęcie PNG, JPG albo WebP.', { tone: 'warn' }); return; } const im = new Image(), url = URL.createObjectURL(f); im.onload = () => { const c = document.createElement('canvas'), m = Math.min(im.width, im.height); c.width = c.height = 128; c.getContext('2d').drawImage(im, (im.width - m) / 2, (im.height - m) / 2, m, m, 0, 0, 128, 128); O.M.photos[id] = c.toDataURL('image/jpeg', .85); O.save(); URL.revokeObjectURL(url); U.refresh(); PJ.toast('Zdjęcie zapisane.'); }; im.onerror = () => PJ.toast('Nie udało się odczytać zdjęcia.', { tone: 'warn' }); im.src = url; }); i.click(); }; if (!O.M.photos[id]) { pickFile(); return; } return [{ label: 'Wybierz inne zdjęcie…', icon: 'image', run: pickFile }, { label: 'Usuń zdjęcie', icon: 'trash', danger: true, run: () => { delete O.M.photos[id]; O.save(); U.refresh(); } }]; }
  function dayMenu() {
    const it = [{ label: 'Dziś, ' + O.fmt(O.TODAY), icon: 'calendar', run: () => setDay(O.TODAY) }], past = O.M.snaps.filter(s => s.date < O.TODAY).slice(-4).reverse(), next = O.M.plans.filter(p => p.state === 'zatwierdzona' && p.date > O.TODAY);
    if (next.length) it.push({ header: 'Zatwierdzone plany' }, ...next.map(p => ({ label: `${O.fmt(p.date)}: ${p.name}`, icon: 'forward', run: () => setDay(p.date) }))); if (past.length) it.push({ header: 'Wcześniej' }, ...past.map(s => ({ label: `${O.fmt(s.date)}: ${s.title}`, icon: 'history', run: () => setDay(s.date) })));
    it.push({ sep: true }, { label: 'Inny dzień…', icon: 'search', run: () => W.open({ title: 'Struktura na dzień', icon: 'calendar', size: 'sm', ok: 'Pokaż', body: K.form([K.row('Dzień', K.inp('day', U.day, { type: 'date', focus: true }))]), onOk: v => { if (!v.day) return 'Podaj dzień.'; setDay(v.day); } }) }); return it;
  }
  function setDay(d) { U.day = d; U.preview = null; U.sel = null; U.path = []; U.focus = null; if (U.view !== 'schemat') U.go('schemat'); else { mark(); toolbar(); U.drawView(true); drawSide(); ctx(); } }
  U.setDay = setDay;
  U.previewPlan = function (id) { const p = O.M.plans.filter(x => x.id === id)[0], base = O.clone(O.asOf(p.date)), m = O.planMerge(p); U.sel = null; U.path = []; U.focus = null; U.view = 'schemat'; U.preview = { plan: p, base: p.state === 'zatwierdzona' ? p.base : base, state: p.state === 'zatwierdzona' ? base : m.state }; mark(); PJ.setHomeTab({ title: 'Struktura organizacyjna', icon: 'sitemap' }); toolbar(); U.drawView(true); drawSide(); ctx(); };
  const many = (b, head, list, fn, label) => PJ.menu(b, [{ header: head }].concat(list.map(x => ({ label: x[1], run: () => { const l = Object.keys(U.multi).filter(p => U.S().pos[p]); U.multi = {}; U.change(`${label}: ${l.length}`, s => l.forEach(id => fn(s, id, x[0]))); } }))));
  const newUnit = parent => { const n = O.uid('u'), S = U.S(), p = S.units[parent], t = p ? { firma: 'dzial', pion: 'zespol', dzial: 'zespol' }[p.type] || 'zespol' : 'firma', ty = S.types[t] ? t : Object.keys(S.types)[0]; if (U.mode !== 'jednostki') { W.unit(null, { parent, type: ty }); return; } delete U.collapsed[parent]; U.inline = null; U.change('Nowa jednostka', s => { s.units[n] = { id: n, name: 'Nowa jednostka', code: W.codeOf(s, 'NOWA'), type: ty, parent: parent || null, color: p && p.parent ? p.color : 1 + O.vals(s.units).length % 8, head: null, deputies: [], order: O.uid('n').slice(2) * 1 }; }, { k: 'unit', id: n }); U.inline = { k: 'unit', id: n }; C.render(); };
  const ACT = {
    view: v => U.go(v), mode: v => { if (U.mode === v) return; U.mode = v; PJ.ui.set('mode', v); U.collapsed = {}; U.path = []; U.inline = null; toolbar(); U.drawView(true); if (U.sel) requestAnimationFrame(() => C.reveal(node(U.sel))); },
    edit: () => U.startEdit(), save: () => W.save(), discard: quit, undo: () => U.back(), redo: () => U.fwd(), warnings: () => W.warnings(), today: () => setDay(O.TODAY),
    changes: () => { const w = PJ.window({ title: 'Zmiany w szkicu', icon: 'diff', size: 'lg', body: W.diffHtml(O.diff(U.base(), U.draft), { show: true }), onOpen: el => el.classList.add('o1-win') }); return w; },
    showdiff: v => { const [k, id, unit] = v.split(':'); PJ.closeWindow(); const S = U.S(); if (k === 'unit' && S.units[id]) U.show('unit', id); else if (S.pos[id]) U.show('pos', id); else U.show('unit', unit); },
    addmenu: (v, b) => PJ.menu(b, [{ label: 'Jednostka…', icon: 'sitemap', run: () => W.unit(null, U.sel ? { parent: U.sel.k === 'unit' ? U.sel.id : U.S().pos[U.sel.id].unit } : null) }, { label: 'Stanowisko…', icon: 'briefcase', run: () => W.pos(null, U.sel ? { unit: U.sel.k === 'unit' ? U.sel.id : U.S().pos[U.sel.id].unit } : { unit: O.kids(U.S(), null)[0].id }) }, { sep: true }, { label: 'Wklej listę…', icon: 'list', run: W.paste }, { label: 'Import z pliku CSV…', icon: 'upload', run: W.import }, { label: 'Szablon…', icon: 'layers', run: W.template }], { align: 'end' }),
    template: () => W.template(), paste: () => W.paste(), import: () => W.import(), first: () => newUnit(null),
    optmenu: (v, b) => PJ.menu(b, [{ header: 'Widok' }, { label: 'Szczegóły na kartach', icon: 'layout-rows', items: ['auto', '0', '1', '2'].map(detail) }, { label: 'Układ poziomy', icon: 'layout-columns', checked: U.opts.horiz, keepOpen: true, run: () => opt('horiz') }, { label: 'Linie funkcjonalne', icon: 'link', checked: U.opts.func, keepOpen: true, run: () => opt('func') }, { label: 'Rozwiń do poziomu', icon: 'layers', items: [{ label: '1: sama góra', run: () => openTo(1) }, { label: '2: piony i działy', run: () => openTo(2) }, { label: '3: zespoły', run: () => openTo(3) }, { label: 'Wszystko', run: () => { U.collapsed = {}; O.vals(U.S().units).forEach(u => { U.expanded[u.id] = 1; }); C.render(); U.fitSoon(); } }] }, { sep: true }, { label: 'Eksport…', icon: 'download', run: () => W.export() }], { align: 'end' }),
    daymenu: (v, b) => PJ.menu(b, dayMenu(), { align: 'end' }), me: () => { U.show('person', PJ.D.me, { path: true }); }, present, presprev: () => { pres.i--; step(); }, presnext: () => { pres.i++; step(); }, presend: presEnd,
    branch: v => { const id = v && U.S().units[v] && U.S().units[v].parent ? v : null; if (U.view !== 'schemat') U.go('schemat'); U.focus = id; U.path = []; if (id) delete U.collapsed[id]; drawBar(); C.fit(null, { smooth: true }); },
    room: () => { const w = !wide(); navWas = null; app.setAttribute('data-nt-nav', w ? 'collapsed' : 'expanded'); PJ.toggleSide(!w); toolbar(); U.fitSoon(); },
    manyclear: () => { U.multi = {}; U.refresh(); }, manymove: (v, b) => many(b, 'Do jednostki', K.unitOpts(U.S()).map(x => [x[0], x[1].replace(/\u00a0/g, '')]), (s, id, to) => { if (s.pos[id].unit !== to) O.movePos(s, id, to); }, 'Przeniesione stanowiska'),
    manyrole: (v, b) => many(b, 'Nowa rola', K.roleOpts(U.S()), (s, id, to) => { s.pos[id].role = to; }, 'Zmieniona rola, stanowiska'),
    manyclose: () => { const S = U.S(), l = Object.keys(U.multi).filter(x => S.pos[x]), n = l.filter(x => O.holder(S, x)).length; W.open({ title: 'Zamknij stanowiska: ' + l.length, icon: 'trash', size: 'sm', ok: 'Zamknij stanowiska', danger: true, body: `<ul class="o1-list">${l.map(x => `<li>${esc(O.posLabel(S, x))}</li>`).join('')}</ul><div class="o1-hint">${n ? `Osoby, które stracą to stanowisko: ${n}. ` : ''}Podwładni przejdą pod kierownika jednostki albo poziom wyżej.</div>`, onOk: () => { U.multi = {}; U.change('Zamknięte stanowiska: ' + l.length, s => l.forEach(x => O.removePos(s, x))); } }); },
    show: v => { const [k, id] = v.split(/:(.+)/); U.show(k, id); }, pickunit: v => U.show('unit', v), treefold: v => { U.closed[v] = !U.closed[v]; drawSide(); },
    rowmenu: (v, b) => { U.select({ k: 'pos', id: v }); U.cardMenu($(`[data-a="rowmenu"][data-v="${v}"]`) || b, 'pos', v); }, unitmenu: (v, b) => { U.select({ k: 'unit', id: v }); U.cardMenu($(`[data-a="unitmenu"][data-v="${v}"]`) || b, 'unit', v); },
    addhead: (v, b) => { const S = U.S(), own = O.posOf(S, v); if (!own.length) { C.inlineNew('newpos', { unit: v, head: true }); return; } PJ.menu(b, own.map(p => ({ label: O.posLabel(S, p.id), html: C.av(O.holder(S, p.id), 'sm'), run: () => U.change('Kierownik: ' + O.posLabel(S, p.id), s => { s.units[v].head = p.id; s.units[v].deputies = s.units[v].deputies.filter(d => d !== p.id); }) })).concat(own.length ? [{ sep: true }] : [], [{ label: 'Nowe stanowisko kierownika…', icon: 'plus', run: () => W.pos(null, { unit: v, title: 'Kierownik', role: S.roles.kierownik ? 'kierownik' : undefined, place: 'head' }) }])); },
    lessrows: v => { delete U.expanded[v]; C.render(); }, morerows: v => { U.expanded[v] = 1; C.render(); }, inlinepos: v => { U.expanded[v] = 1; C.inlineNew('newpos', { unit: v }); }, peek: v => { U.peek[v] = 1; C.render(); }, fold: v => { if (U.collapsed[v]) delete U.collapsed[v]; else U.collapsed[v] = 1; C.render(); },
    addchild: v => { if (U.view !== 'schemat') U.go('schemat'); newUnit(v); }, addsibling: v => newUnit(U.S().units[v].parent), addreport: v => { const S = U.S(), p = S.pos[v]; W.pos(null, { unit: p.unit, reports: S.units[p.unit].head === v ? null : v }); },
    zoomin: () => C.zoom(1.2), zoomout: () => C.zoom(1 / 1.2), zoom100: () => C.zoom(1 / C.view.z), fit: () => C.fit(null, { smooth: true }), mini: () => opt('mini'),
    editunit: v => W.unit(v), editpos: v => W.pos(v), newposin: v => W.pos(null, { unit: v }), delunit: v => W.delUnit(v), delpos: v => W.delPos(v), assign: v => W.assign(v), unassign: v => { const S = U.S(); U.change(O.pname(O.holder(S, v)) + ' schodzi ze stanowiska: ' + S.pos[v].title, s => O.assign(s, v, null)); },
    setmain: v => U.change('Stanowisko główne: ' + O.posLabel(U.S(), v), s => { const a = O.asgOf(s, v)[0], on = !a.main; O.asgsOfPerson(s, a.person).forEach(x => { x.main = false; }); (on ? a : O.asgsOfPerson(s, a.person).filter(x => x.id !== a.id)[0]).main = true; }), delfunc: v => { const [p, t] = v.split(':'); U.change('Usunięta linia funkcjonalna', s => { s.pos[p].functional = s.pos[p].functional.filter(x => x !== t); }); },
    placeperson: (v, b) => { const S = U.S(), vac = O.vals(S.pos).filter(p => !O.holder(S, p.id)); PJ.menu(b, [{ header: 'Wakaty' }].concat(vac.length ? vac.slice(0, 12).map(p => ({ label: p.title + ', ' + S.units[p.unit].name, icon: 'briefcase', run: () => W.assign(p.id, v) })) : [{ note: 'Nie ma wakatów.' }], [{ sep: true }, { label: 'Nowe stanowisko…', icon: 'plus', run: () => W.pos(null, { unit: U.sel && U.sel.k === 'unit' ? U.sel.id : O.kids(S, null)[0].id, person: v }) }])); },
    photo: (v, b) => { const m = photo(v); if (m) PJ.menu(b, m, { align: 'end' }); }, newaway: v => W.away(null, v), newcover: v => W.cover(null, v), leave: v => W.leave(v),
    plan: v => { U.histSel = v; U.go('historia'); }, export: v => W.export(v)
  };
  Object.assign(ACT, V.actions || {});
  U.act = (name, v, b, e) => { if (!ACT[name]) throw new Error('O01: no action ' + name); ACT[name](v, b, e); };
  document.addEventListener('click', e => { const b = e.target.closest && e.target.closest('[data-a]'); if (!b || b.disabled || b.getAttribute('aria-disabled') === 'true') return; U.act(b.dataset.a, b.dataset.v, b, e); });
  document.addEventListener('keydown', e => {
    const mod = e.ctrlKey || e.metaKey, typing = e.target.matches && e.target.matches('input,textarea,select');
    if (pres) { if (e.key === 'ArrowRight' && pres.i < pres.steps.length - 1) { e.preventDefault(); ACT.presnext(); } else if (e.key === 'ArrowLeft' && pres.i) { e.preventDefault(); ACT.presprev(); } else if (e.key === 'Escape') presEnd(); return; }
    if ($('.window-backdrop:not([hidden])')) return;
    if (mod && !typing && U.edit) { const k = e.key.toLowerCase(); if (k === 'z') { e.preventDefault(); if (e.shiftKey) U.fwd(); else U.back(); } else if (k === 'y') { e.preventDefault(); U.fwd(); } else if (k === 's') { e.preventDefault(); if (U.nChanges) W.save(); } }
    if (!mod && !typing && e.key === '/' && U.view === 'schemat') { const i = $('[data-search]', bar); if (i) { e.preventDefault(); i.focus(); } }
  }, true);
  addEventListener('beforeunload', () => { if (U.edit) keepDraft(); });
  PJ.command('org.export', { title: 'Struktura: eksport', icon: 'download', run: () => W.export() });
  PJ.command('org.me', { title: 'Struktura: moje miejsce', icon: 'user', run: () => ACT.me() });
  if (admin()) PJ.command('org.edit', { title: 'Struktura: edytuj', icon: 'edit', run: () => { if (!U.edit) U.startEdit(); } });
  PJ.on('me', () => { if (U.edit) { U.edit = false; U.draft = null; U.plan = null; U.undo = []; U.redo = []; U.multi = {}; U.inline = null; roomy(false); } U.go(U.view); });

  O.onOther(was => {
    if (same(was, O.M.live)) { if (!U.edit) U.refresh(); return; }
    if (U.edit && !U.plan) { U.draft = O.merge(U.from, U.draft, O.M.live).state; U.from = O.clone(O.M.live); U.undo = []; U.redo = []; keepDraft(); }
    U.refresh(); PJ.toast('Ktoś zapisał zmiany w strukturze. Widzisz już aktualny stan.', { tone: 'info' });
  });

  // ----- Start: scenes -----
  C.use(U); W.init(U); V.init(U);
  const start = { edycja: () => U.startEdit(), osoby: () => { U.mode = 'osoby'; U.go('schemat'); }, lista: () => U.go('lista'), zastepstwa: () => U.go('zastepstwa'), historia: () => U.go('historia'), role: () => U.go('role'), typy: () => U.go('typy'), pracownik: () => { U.go('schemat'); requestAnimationFrame(() => ACT.me()); } }[sc.scene];
  if (sc.scene === 'schemat' || sc.scene === 'pusta') U.go('schemat'); else (start || (() => U.go('schemat')))();
  if (sc.scene === 'schemat' && U.mode === 'osoby') { U.mode = 'jednostki'; U.go('schemat'); }
})();
