// ===== File: o01-windows.js - O01 windows: unit, position, person, save with a date, paste, import, template, export, covers, absences, departure, roles, types =====
(function () {
  'use strict';
  const PJ = window.PJ, O = window.ORG, esc = PJ.esc, icon = PJ.icon, C = window.O1C;
  const W = window.O1W = {};
  let U = null; W.init = ui => { U = ui; };

  // ----- Small form kit -----
  // The indent of a tree list belongs to the open list; the chosen name in the closed field lines up with other fields.
  const opt = (list, v) => list.map(x => { const on = String(x[0]) === String(v === null || v === undefined ? '' : v); return `<option value="${esc(x[0])}"${on ? ' selected' : ''}>${esc(on ? String(x[1]).trim() : x[1])}</option>`; }).join('');
  const sel = (n, list, v, o) => `<select class="select" name="${n}" aria-label="${esc((o && o.label) || n)}">${opt(list, v)}</select>`;
  const inp = (n, v, o) => { o = o || {}; return `<input class="input" name="${n}" type="${o.type || 'text'}" value="${esc(v === undefined || v === null ? '' : v)}"${o.ph ? ` placeholder="${esc(o.ph)}"` : ''}${o.min !== undefined ? ` min="${o.min}"` : ''}${o.max !== undefined ? ` max="${o.max}"` : ''}${o.step ? ` step="${o.step}"` : ''} aria-label="${esc(o.label || n)}" autocomplete="off"${o.focus ? ' autofocus' : ''}${o.lock ? ' readonly' : ''}>`; };
  const row = (label, html, hint) => `<label>${label}</label><div>${html}</div>${hint ? `<div class="pj-form-hint">${hint}</div>` : ''}`;
  const tog = (n, on, label) => `<button class="o1-tog" type="button" role="switch" aria-checked="${!!on}" data-tog="${n}"><span class="toggle${on ? ' on' : ''}"></span>${esc(label)}</button>`;
  const form = (rows, cls) => `<div class="pj-form${cls ? ' ' + cls : ''}">${rows.join('')}</div><div class="o1-err" role="alert" hidden></div>`;
  const foot = (label, o) => { o = o || {}; return (o.left || '') + '<span class="pj-spacer"></span><button class="btn btn-secondary" type="button" data-window-close>Anuluj</button>' + `<button class="btn ${o.danger ? 'btn-danger' : 'btn-primary'}" type="button" data-ok${o.off ? ' disabled' : ''}>${esc(label)}</button>`; };
  W.kit = { opt, sel, inp, row, tog, form, foot };
  // open a form window; onOk(values, el) returns an error text or nothing when done
  W.open = function (o) {
    const w = PJ.window({ title: o.title, icon: o.icon, size: o.size, body: o.body, foot: o.foot === undefined ? foot(o.ok || 'Zapisz', o) : o.foot, onOpen: el => {
      el.classList.add('o1-win');
      const vals = () => { const v = {}; el.querySelectorAll('[name]').forEach(i => { if (i.type === 'radio') { if (i.checked) v[i.name] = i.value; } else v[i.name] = i.type === 'checkbox' ? i.checked : i.value.trim(); }); el.querySelectorAll('[data-tog]').forEach(t => { v[t.getAttribute('data-tog')] = t.getAttribute('aria-checked') === 'true'; }); return v; };
      el._vals = vals;
      const fail = t => { const b = el.querySelector('.o1-err'); if (b) { b.innerHTML = t ? icon('alert') + `<span>${esc(t)}</span>` : ''; b.hidden = !t; } else if (t) PJ.toast(t, { tone: 'warn' }); };
      const go = () => { const r = o.onOk(vals(), el); if (r) { fail(r); return; } if (r !== false) w.close(); };
      el.addEventListener('click', e => {
        const t = e.target.closest('[data-tog]');
        if (t) { const on = t.getAttribute('aria-checked') !== 'true'; t.setAttribute('aria-checked', on); t.querySelector('.toggle').classList.toggle('on', on); if (o.onChange) o.onChange(vals(), el, t.getAttribute('data-tog')); }
        if (e.target.closest('[data-ok]')) { fail(''); go(); }
      });
      el.addEventListener('input', e => { fail(''); if (o.onChange && e.target.name) o.onChange(vals(), el, e.target.name); });
      el.addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.matches('input:not([data-q])') && el.querySelector('[data-ok]') && !el.querySelector('[data-ok]').disabled) { e.preventDefault(); fail(''); go(); } });
      if (o.onOpen) o.onOpen(el, vals);
    } });
    return w;
  };
  // a searchable list of people; value kept in a hidden input
  W.people = function (el, name, o) {
    o = o || {}; const host = el.querySelector(`[data-people="${name}"]`), S = U.S(); let cur = o.value || '';
    const state = id => { const l = O.asgsOfPerson(S, id); return l.length ? l.map(a => S.pos[a.pos].title + ', ' + S.units[S.pos[a.pos].unit].name).join(' + ') : 'bez stanowiska'; };
    host.classList.add('o1-people');
    host.innerHTML = `<input type="hidden" name="${name}" value="${esc(cur)}"><label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input data-q type="text" placeholder="Imię, nazwisko, stanowisko" aria-label="Szukaj osoby" autocomplete="off"${o.focus ? ' autofocus' : ''}></label><div class="o1-plist" role="listbox"></div>`;
    const q = host.querySelector('[data-q]'), list = host.querySelector('.o1-plist'), hid = host.querySelector('[type=hidden]');
    const all = () => (o.none ? [{ id: '', name: o.none }] : []).concat(PJ.D.people.filter(p => !O.gone(p.id, O.TODAY)), o.ext ? O.M.ext.map(x => O.person(x.id)) : []).filter(p => (o.skip || []).indexOf(p.id) < 0 && (!o.only || o.only.indexOf(p.id) >= 0));
    const draw = () => {
      const f = PJ.fold(q.value.trim()); let l = all().filter(p => !f || (p.id && PJ.fold(p.name + ' ' + state(p.id)).indexOf(f) >= 0));
      l.sort((a, b) => (b.id === cur) - (a.id === cur) || (!a.id ? -1 : !b.id ? 1 : 0) || (o.freeFirst ? O.asgsOfPerson(S, a.id).length - O.asgsOfPerson(S, b.id).length : 0) || a.name.localeCompare(b.name, 'pl'));
      list.innerHTML = l.map(p => `<button type="button" role="option" aria-selected="${p.id === cur}" data-pick="${esc(p.id)}">${p.id ? C.av(p.id) : `<span class="pj-av is-none">${icon('x')}</span>`}<span class="o1-who"><b>${esc(p.name)}</b><small>${p.id ? esc(state(p.id)) : ''}</small></span>${icon('check')}</button>`).join('') || '<div class="pj-empty">Nikt nie pasuje.</div>';
    };
    host.addEventListener('click', e => { const b = e.target.closest('[data-pick]'); if (!b) return; cur = b.getAttribute('data-pick'); hid.value = cur; list.querySelectorAll('[data-pick]').forEach(x => x.setAttribute('aria-selected', x === b)); if (o.onPick) o.onPick(cur); });
    q.addEventListener('input', draw);
    q.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); const b = list.querySelector('[data-pick]'); if (b) b.click(); } });
    draw(); return { set: id => { cur = id; hid.value = id; draw(); } };
  };
  const peopleBox = n => `<div data-people="${n}"></div>`;
  const unitOpts = (S, skip) => { const out = [], walk = (p, d) => O.kids(S, p).forEach(u => { if ((skip || []).indexOf(u.id) < 0) out.push([u.id, '\u00a0\u00a0'.repeat(d) + u.name]); walk(u.id, d + 1); }); walk(null, 0); return out; };
  const typeOpts = S => O.vals(S.types).sort((a, b) => a.rank - b.rank).map(t => [t.id, t.name]);
  const roleOpts = S => O.vals(S.roles).filter(r => r.active).sort((a, b) => a.name.localeCompare(b.name, 'pl')).map(r => [r.id, r.name]);
  const posOpts = (S, skip) => O.vals(S.pos).filter(p => (skip || []).indexOf(p.id) < 0 && !p.staff).map(p => [p.id, O.pname(O.holder(S, p.id)) + ' · ' + p.title + ', ' + S.units[p.unit].name]).sort((a, b) => a[1].localeCompare(b[1], 'pl'));
  Object.assign(W.kit, { unitOpts, typeOpts, roleOpts, posOpts, peopleBox });
  const codeOf = (S, name) => { const base = PJ.fold(name).replace(/^(pion|dzial|zespol|biuro)\s+/, '').replace(/[^a-z0-9]/g, '').slice(0, 4).toUpperCase() || 'J'; let c = base, i = 2; while (O.vals(S.units).some(u => u.code === c)) c = base + i++; return c; };
  W.codeOf = codeOf;
  const dots = (n, v) => `<div class="o1-colors" role="radiogroup" aria-label="Kolor">${[1, 2, 3, 4, 5, 6, 7, 8].map(i => `<label style="--c:var(--av-${i})"><input type="radio" name="${n}" value="${i}"${+v === i ? ' checked' : ''}><span></span></label>`).join('')}</div>`;

  // ----- Unit -----
  W.unit = function (id, preset) {
    const S = U.S(), u = id ? S.units[id] : Object.assign({ name: '', type: 'zespol', color: 1, parent: O.kids(S, null)[0] ? O.kids(S, null)[0].id : '', code: '', deputies: [], head: null }, preset || {});
    if (!id && u.parent && S.units[u.parent]) u.color = S.units[u.parent].color;
    let deps = u.deputies.slice(), auto = !id;
    const own = id ? O.posOf(S, id).map(p => [p.id, O.pname(O.holder(S, p.id)) + ' · ' + p.title]) : [];
    const depHtml = () => deps.map((d, i) => `<div class="o1-dep"><b>${i + 1}.</b><span>${esc(O.posLabel(S, d))}</span><button class="pj-icon-btn is-sm" type="button" data-up="${i}" aria-label="Wyżej"${i ? '' : ' disabled'}>${icon('chevron-u')}</button><button class="pj-icon-btn is-sm" type="button" data-rm="${i}" aria-label="Usuń zastępcę">${icon('x')}</button></div>`).join('') + (own.length ? `<select class="select" data-adddep aria-label="Dodaj zastępcę"><option value="">Dodaj zastępcę…</option>${opt(own.filter(x => deps.indexOf(x[0]) < 0 && x[0] !== u.head), '')}</select>` : '');
    W.open({ title: id ? 'Jednostka: ' + u.name : 'Nowa jednostka', icon: 'sitemap', ok: id ? 'Zapisz' : 'Dodaj jednostkę',
      body: form([row('Nazwa', inp('name', u.name, { ph: 'np. Pion Systemów Medycznych', focus: true })), row('Krótka nazwa', inp('short', u.short || '', { ph: 'np. Wdrożenia medyczne' }), 'Na małe karty i do listy jednostek. Puste pole pokazuje pełną nazwę.'), row('Typ', sel('type', typeOpts(S), u.type)), row('Pod jednostką', sel('parent', [['', 'najwyższy poziom']].concat(unitOpts(S, id ? O.subtree(S, id) : [])), u.parent)), row('Kod', inp('code', u.code), 'Skrót do importu i raportów, niepowtarzalny.'), row('Kolor', dots('color', u.color)),
        row('Kierownik', id ? sel('head', [['', 'brak kierownika']].concat(own, [['+', 'nowe stanowisko kierownika']]), u.head) : sel('head', [['+', 'utwórz stanowisko kierownika'], ['', 'na razie bez kierownika']], '+')), id ? row('Zastępcy', '<div data-deps></div>', 'Zastępują kierownika pod jego nieobecność, w tej kolejności.') : '']),
      onOpen: el => { const h = el.querySelector('[data-deps]'); if (!h) return; const draw = () => { h.innerHTML = depHtml(); }; draw();
        h.addEventListener('click', e => { const a = e.target.closest('[data-up]'), b = e.target.closest('[data-rm]'); if (a) { const i = +a.dataset.up; deps.splice(i - 1, 0, deps.splice(i, 1)[0]); draw(); } if (b) { deps.splice(+b.dataset.rm, 1); draw(); } });
        h.addEventListener('change', e => { if (e.target.matches('[data-adddep]') && e.target.value) { deps.push(e.target.value); draw(); } }); },
      onChange: (v, el, n) => { if (n === 'code') auto = false; if (n === 'name' && auto) el.querySelector('[name=code]').value = v.name ? codeOf(S, v.name) : ''; },
      onOk: v => {
        if (!v.name) return 'Podaj nazwę jednostki.';
        if (!v.code) return 'Podaj kod jednostki.';
        if (O.vals(S.units).some(x => x.id !== id && x.code.toUpperCase() === v.code.toUpperCase())) return `Kod ${v.code} ma już inna jednostka.`;
        const nid = id || O.uid('u');
        U.change((id ? 'Zmieniona: ' : 'Nowa jednostka: ') + v.name, s => {
          const x = s.units[nid] || (s.units[nid] = { id: nid, deputies: [], head: null, order: O.uid('n').slice(2) * 1 });
          Object.assign(x, { name: v.name, short: v.short, type: v.type, parent: v.parent || null, code: v.code.toUpperCase(), color: +v.color });
          if (v.head === '+') { const p = O.uid('p'); s.pos[p] = { id: p, unit: nid, title: 'Kierownik', role: 'kierownik', staff: false, reports: null, functional: [], order: O.uid('n').slice(2) * 1 }; x.head = p; } else x.head = v.head || null;
          x.deputies = deps.filter(d => d !== x.head);
        }, { k: 'unit', id: nid });
      } });
  };
  // ----- Position -----
  W.pos = function (id, preset) {
    const S = U.S(), p = id ? S.pos[id] : Object.assign({ title: '', role: 'specjalista', unit: O.vals(S.units)[0] && O.vals(S.units)[0].id, staff: false, reports: null, functional: [] }, preset || {});
    if (!p.unit) { PJ.toast('Najpierw dodaj jednostkę.', { tone: 'warn' }); return; }
    const u = S.units[p.unit], head = id && u.head === id, dep = id && u.deputies.indexOf(id) >= 0; let role = !!id;
    W.open({ title: id ? 'Stanowisko: ' + p.title : 'Nowe stanowisko', icon: 'briefcase', ok: id ? 'Zapisz' : 'Dodaj',
      body: form([row('Nazwa', inp('title', p.title, { ph: 'np. Architekt rozwiązań', focus: true })), row('Rola', sel('role', roleOpts(S), p.role), 'Rola z katalogu. Procesy mogą wskazywać „architekt w pionie prowadzącym”.'), row('Jednostka', sel('unit', unitOpts(S), p.unit)),
        row('Miejsce', sel('place', [['', 'członek jednostki'], ['head', 'kierownik jednostki'], ['deputy', 'zastępca kierownika'], ['staff', 'sztabowe, poza linią']], head ? 'head' : dep ? 'deputy' : p.staff ? 'staff' : p.place || '')), row('Raportuje do', sel('reports', [['', 'kierownik jednostki (domyślnie)']].concat(posOpts(S, id ? [id].concat(O.below(S, id)) : [])), p.reports)),
        id ? '' : row('Ile takich', inp('count', 1, { type: 'number', min: 1, max: 30 })), id ? '' : row('Osoba', peopleBox('person'))]),
      onOpen: el => { if (!id) W.people(el, 'person', { none: 'Zostaw wakat', value: p.person || '', freeFirst: true, ext: true }); },
      onChange: (v, el, n) => { if (n === 'role') role = true; if (n === 'title' && !role) el.querySelector('[name=role]').value = C.roleFor(S, v.title); },
      onOk: v => {
        if (!v.title) return 'Podaj nazwę stanowiska.';
        const count = id ? 1 : Math.max(1, Math.min(30, +v.count || 1));
        if (count > 1 && v.person) return 'Osobę można wskazać dla jednego stanowiska. Ustaw liczbę 1 albo zostaw wakaty.';
        if (count > 1 && v.place === 'head') return 'Jednostka ma jednego kierownika.';
        const first = id || O.uid('p');
        U.change(id ? 'Zmienione: ' + v.title : count > 1 ? `Nowe stanowiska: ${count} × ${v.title}` : 'Nowe stanowisko: ' + v.title, s => {
          for (let i = 0; i < count; i++) {
            const pid = i ? O.uid('p') : first;
            if (s.pos[pid] && s.pos[pid].unit !== v.unit) O.movePos(s, pid, v.unit);
            const x = s.pos[pid] || (s.pos[pid] = { id: pid, functional: [], order: O.uid('n').slice(2) * 1 }), un = s.units[v.unit];
            Object.assign(x, { title: v.title, role: v.role, unit: v.unit, staff: v.place === 'staff', reports: v.reports || null });
            if (un.head === pid && v.place !== 'head') un.head = null;
            un.deputies = un.deputies.filter(d => d !== pid);
            if (v.place === 'head') un.head = pid; if (v.place === 'deputy') un.deputies.push(pid);
            if (v.person) O.assign(s, pid, v.person, { share: Math.max(0, Math.round((1 - O.load(s, v.person, pid)) * 100) / 100) || 1 });
          }
        }, { k: 'pos', id: first });
      } });
  };
  // ----- Person on a position -----
  W.assign = function (pid, person) {
    const S = U.S(), p = S.pos[pid], a = O.asgOf(S, pid)[0];
    const rest = id => Math.max(0, Math.round((1 - O.load(S, id, pid)) * 100) / 100), first = a ? a.share : person && rest(person) > 0 ? rest(person) : 1;
    const sum = (el, v) => { const h = el.querySelector('[data-sum]'), n = v.person ? Math.round((O.load(S, v.person, pid) + (+String(v.share).replace(',', '.') || 0)) * 100) / 100 : 0; h.innerHTML = v.person && n > 1 ? `<div class="o1-note is-warn">${icon('alert')}<span>${esc(O.pname(v.person))} będzie mieć razem ${O.share(n)}. Zmniejsz część etatu albo zostaw, jeśli tak ma być.</span></div>` : ''; };
    W.open({ title: a ? 'Zmień osobę: ' + p.title : 'Przypisz osobę: ' + p.title, icon: 'user-plus', ok: a ? 'Zmień osobę' : 'Przypisz', left: '<button class="btn btn-ghost" type="button" data-newext>' + icon('plus') + 'Osoba spoza kont</button>',
      body: (a ? `<div class="o1-note">${icon('info')}<span><b>${esc(O.pname(a.person))}</b> przestaje pełnić to stanowisko, nowa osoba zaczyna tego samego dnia.</span></div>` : '') + form([row('Osoba', peopleBox('person')), row('Rodzaj', sel('type', [['stale', 'stałe'], ['po', 'pełni obowiązki (p.o.)'], ['kontraktor', 'kontraktor']], 'stale')), row('Część etatu', inp('share', first, { type: 'number', min: 0.05, max: 1, step: 0.05 })), row('', tog('main', !person || !O.asgsOfPerson(S, person).length, 'Stanowisko główne tej osoby'), 'Z głównego wynikają dział i przełożony.')]) + '<div data-sum></div>',
      onChange: (v, el) => sum(el, v),
      onOpen: el => { const pk = W.people(el, 'person', { value: person || '', ext: true, freeFirst: true, focus: true, skip: a ? [a.person] : [], onPick: id => { const t = el.querySelector('[data-tog=main]'), on = !O.asgsOfPerson(S, id).some(x => x.main); t.setAttribute('aria-checked', on); t.querySelector('.toggle').classList.toggle('on', on); if (!a) el.querySelector('[name=share]').value = rest(id) || 1; sum(el, el._vals()); } }); sum(el, el._vals());
        el.querySelector('[data-newext]').addEventListener('click', () => W.ext(id => { pk.set(id); el.querySelector('[name=type]').value = 'kontraktor'; })); },
      onOk: v => { if (!v.person) return 'Wybierz osobę z listy.'; const sh = +String(v.share).replace(',', '.'); if (!(sh >= .05 && sh <= 1)) return 'Część etatu to liczba od 0,05 do 1.'; U.change(`${O.pname(v.person)}: ${p.title}`, s => O.assign(s, pid, v.person, { type: v.type, share: sh, main: v.main || !O.asgsOfPerson(s, v.person).some(x => x.pos !== pid) }), { k: 'pos', id: pid }); } });
  };
  W.ext = function (done) {
    W.open({ title: 'Osoba spoza kont', icon: 'contact', size: 'sm', ok: 'Dodaj', body: form([row('Imię i nazwisko', inp('name', '', { focus: true })), row('E-mail', inp('email', '', { type: 'email' })), row('Firma', inp('firm', ''))]) + '<div class="o1-hint">Taka osoba jest widoczna w strukturze, ale nie loguje się i nie zatwierdza spraw.</div>',
      onOk: v => { if (v.name.split(/\s+/).length < 2) return 'Podaj imię i nazwisko.'; if (v.email && !/^\S+@\S+\.\S+$/.test(v.email)) return 'Sprawdź adres e-mail.'; const id = O.uid('x'); O.M.ext.push({ id, name: v.name, email: v.email, firm: v.firm }); O.save(); done(id); } });
  };
  // ----- Remove -----
  W.delUnit = function (id) {
    const S = U.S(), u = S.units[id], sub = O.subtree(S, id).length - 1, ppl = O.peopleIn(S, id, true), pos = O.vals(S.pos).filter(p => O.subtree(S, id).indexOf(p.unit) >= 0).length;
    if (!sub && !pos) { U.change('Usunięta jednostka: ' + u.name, s => O.removeUnit(s, id, 'all')); return; }
    W.open({ title: 'Usuń jednostkę: ' + u.name, icon: 'trash', ok: 'Usuń jednostkę', danger: true, body: `<p>W tej gałęzi jest ${sub} ${PJ.plural(sub, 'jednostka', 'jednostki', 'jednostek')}, ${pos} ${PJ.plural(pos, 'stanowisko', 'stanowiska', 'stanowisk')} i ${ppl.length} ${PJ.plural(ppl.length, 'osoba', 'osoby', 'osób')}. Co z nimi zrobić?</p><div class="o1-choice">` +
      (u.parent ? `<label><input type="radio" name="mode" value="up" checked><span><b>Przenieś poziom wyżej</b><small>Podległe jednostki i stanowiska trafią do: ${esc(S.units[u.parent].name)}.</small></span></label>` : '') + `<label><input type="radio" name="mode" value="all"${u.parent ? '' : ' checked'}><span><b>Usuń całą gałąź</b><small>${ppl.length ? 'Te osoby zostaną bez stanowiska, ich konta się nie zmienią.' : 'Nikt nie traci stanowiska.'}</small></span></label></div>`,
      onOk: v => { U.change('Usunięta jednostka: ' + u.name, s => { O.removeUnit(s, id, v.mode); }); } });
  };
  W.delPos = function (id) {
    const S = U.S(), p = S.pos[id], h = O.holder(S, id), n = O.reportsOf(S, id).length;
    const run = () => U.change('Zamknięte stanowisko: ' + p.title, s => O.removePos(s, id));
    if (!h && !n) { run(); return; }
    W.open({ title: 'Zamknij stanowisko: ' + p.title, icon: 'trash', size: 'sm', ok: 'Zamknij stanowisko', danger: true, body: `<ul class="o1-list">${h ? `<li>${esc(O.pname(h))} zostanie bez tego stanowiska${O.asgsOfPerson(S, h).length > 1 ? ' (ma jeszcze inne)' : ''}.</li>` : ''}${n ? `<li>${n} ${PJ.plural(n, 'podwładny przejdzie', 'podwładnych przejdzie', 'podwładnych przejdzie')} pod kierownika jednostki albo poziom wyżej.</li>` : ''}</ul>`, onOk: run });
  };

  // ----- Differences, saving with a date -----
  const OP = { '+': ['ok', 'plus'], '~': ['info', 'edit'], '-': ['bad', 'minus'] };
  W.diffHtml = (list, o) => list.length ? `<div class="o1-diff">${list.map((d, i) => `<div class="o1-d" data-op="${d.op}"><span class="o1-dop">${icon(OP[d.op][1])}</span><span class="o1-who"><b>${esc(d.text)}</b><small>${d.op === '+' ? esc(d.now) : d.op === '-' ? 'było: ' + esc(d.was || '') : `<s>${esc(d.was || 'brak')}</s> ${icon('arrow-r')} ${esc(d.now || 'brak')}`}</small></span>${o && o.show && d.unit ? `<button class="btn btn-ghost btn-sm" type="button" data-a="showdiff" data-v="${d.kind}:${d.id}:${d.unit}">Pokaż</button>` : ''}</div>`).join('')}</div>` : `<div class="pj-empty">${icon('check-circle')}<b>Bez zmian</b></div>`;
  W.save = function () {
    const base = U.base(), list = O.diff(base, U.draft), warn = O.warnings(U.draft), other = O.ADMINS.filter(a => a !== PJ.D.me)[0];
    if (!list.length) { PJ.toast('Nie ma zmian do zapisania.', { tone: 'info' }); return; }
    const plan = U.plan, tomorrow = O.addDays(O.TODAY, 1);
    W.open({ title: plan ? 'Zapisz plan: ' + plan.name : 'Zapisz zmiany', icon: 'check-circle', size: 'lg', ok: plan ? 'Wyślij do zatwierdzenia' : 'Zapisz teraz', left: plan ? '<button class="btn btn-ghost" type="button" data-draftonly>Zapisz jako szkic</button>' : '',
      body: `<div class="o1-save"><div><div class="pj-sec-title">${icon('diff')}Co się zmieni<span class="n">${list.length}</span></div>${W.diffHtml(list)}</div><div>` +
        `<div class="pj-sec-title">${icon('calendar')}Od kiedy</div><div class="o1-choice">${plan ? '' : `<label><input type="radio" name="when" value="now" checked><span><b>Od dziś, ${O.fmt(O.TODAY)}</b><small>Zmiany wchodzą od razu.</small></span></label>`}<label><input type="radio" name="when" value="later"${plan ? ' checked' : ''}><span><b>Od wybranego dnia</b><small>Powstaje plan, który zatwierdza drugi administrator: ${esc(O.pname(other))}.</small></span></label></div>` +
        `<div class="o1-later"${plan ? '' : ' hidden'}>${form([row('Dzień', inp('date', plan ? plan.date : '2027-01-01', { type: 'date', min: tomorrow })), row('Nazwa planu', inp('name', plan ? plan.name : '', { ph: 'np. Reorganizacja od stycznia' })), row('Uzasadnienie', `<textarea class="textarea" name="note" rows="3" aria-label="Uzasadnienie">${esc(plan ? plan.note : '')}</textarea>`)])}</div>` +
        `<div class="pj-sec-title o1-mt">${icon('alert')}Ostrzeżenia<span class="n">${warn.length}</span></div>${warn.length ? `<ul class="o1-list">${warn.map(w => `<li>${esc(w.text)}<small>${esc(w.why)}</small></li>`).join('')}</ul><div class="o1-hint">Ostrzeżenia nie blokują zapisu.</div>` : '<div class="o1-hint">Brak.</div>'}</div></div>`,
      onOpen: (el, vals) => { const d = el.querySelector('[data-draftonly]'); if (d) d.addEventListener('click', () => { const v = vals(); if (!v.name || !v.date) { PJ.toast('Podaj dzień i nazwę planu.', { tone: 'warn' }); return; } U.savePlan(v, 'szkic'); PJ.closeWindow(); }); },
      onChange: (v, el, n) => { if (n === 'when') { el.querySelector('.o1-later').hidden = v.when !== 'later'; el.querySelector('[data-ok]').textContent = v.when === 'later' ? 'Wyślij do zatwierdzenia' : 'Zapisz teraz'; } },
      onOk: v => { if (v.when === 'now') { U.saveNow(); return; } if (!v.date || v.date <= O.TODAY) return 'Wybierz dzień późniejszy niż dziś.'; if (!v.name) return 'Nazwij plan, żeby łatwo go znaleźć.'; U.savePlan(v, 'czeka'); } });
  };
  W.warnings = function () {
    const l = O.warnings(U.S());
    const w = PJ.window({ title: 'Ostrzeżenia struktury', icon: 'alert', body: l.length ? `<div class="o1-diff">${l.map((x, i) => `<div class="o1-d" data-op="~"><span class="o1-dop">${icon('alert')}</span><span class="o1-who"><b>${esc(x.text)}</b><small>${esc(x.why)}</small></span><button class="btn btn-sm" type="button" data-w="${i}">${esc(U.edit ? x.fix : 'Pokaż')}</button></div>`).join('')}</div>` : `<div class="pj-empty">${icon('check-circle')}<b>Brak ostrzeżeń</b></div>`, onOpen: el => { el.classList.add('o1-win'); el.addEventListener('click', e => { const b = e.target.closest('[data-w]'); if (!b) return; const x = l[+b.dataset.w]; w.close(); U.go('schemat'); U.show(x.kind, x.id); if (U.edit && x.fix === 'Przypisz osobę') W.assign(x.id); if (U.edit && x.fix === 'Wskaż kierownika') W.unit(x.id); }); } });
  };

  // ----- Paste a list: indents make the tree -----
  const SAMPLE = 'Pion Systemów Medycznych\n  Dyrektor pionu: Marta Lipska\n  Zespół Wdrożeń Szpitalnych\n    Kierownik zespołu: Iga Sobczak\n    Wdrożeniowiec\n    Wdrożeniowiec\n  Zespół Wsparcia\n    Kierownik zespołu\n    Specjalista: Rafał Kowal';
  function parseOutline(text) {
    const S = U.S(), lines = text.split('\n').filter(l => l.trim()), types = O.vals(S.types), out = [], stack = [];
    const ind = l => { const m = l.match(/^[\t ]*/)[0]; return m.replace(/\t/g, '  ').length; };
    const typeOf = t => types.filter(x => PJ.fold(t).indexOf(PJ.fold(x.name)) === 0)[0];
    lines.forEach((l, i) => {
      const d = ind(l), t = l.trim().replace(/^[-*•]\s*/, ''), next = lines[i + 1]; while (stack.length && stack[stack.length - 1].d >= d) stack.pop();
      const parent = stack.length ? stack[stack.length - 1] : null, ty = typeOf(t), isUnit = !!ty || (next !== undefined && ind(next) > d);
      if (isUnit) { const n = { k: 'unit', d, name: t.replace(/:$/, ''), type: ty ? ty.id : parent ? 'zespol' : 'dzial', depth: stack.length, parent, pos: [] }; out.push(n); stack.push(n); }
      else { const p = C.parsePos(t); out.push({ k: 'pos', d, depth: stack.length, parent, title: p.title, who: p.who, person: p.person, many: p.person ? [] : p.list, head: !!parent && !parent.pos.length, bad: !parent ? 'brak jednostki nad stanowiskiem' : !p.title ? 'brak nazwy stanowiska przed dwukropkiem' : '' }); if (parent) parent.pos.push(out[out.length - 1]); }
    });
    return out;
  }
  W.paste = function () {
    const S = U.S(); let list = [];
    W.open({ title: 'Wklej listę', icon: 'list', size: 'lg', ok: 'Dodaj do struktury', off: true, left: '<button class="btn btn-ghost" type="button" data-sample>Wstaw przykład</button>',
      body: `<div class="o1-paste"><div><div class="o1-hint">Każda linia to jednostka albo stanowisko, wcięcie oznacza podległość. Po dwukropku wpisz osobę. Pierwsze stanowisko w jednostce to kierownik.</div><textarea class="textarea" name="text" aria-label="Lista" spellcheck="false" autofocus placeholder="Pion Systemów Medycznych&#10;  Dyrektor pionu: Marta Lipska&#10;  Zespół Wsparcia&#10;    Kierownik zespołu"></textarea>${form([row('Dodaj pod', sel('under', [['', 'najwyższy poziom']].concat(unitOpts(S)), O.kids(S, null)[0] ? O.kids(S, null)[0].id : ''))])}</div><div><div class="pj-sec-title">${icon('eye')}Podgląd</div><div class="o1-prev" data-prev></div></div></div>`,
      onOpen: (el) => { const ta = el.querySelector('textarea'); const draw = () => {
          list = parseOutline(ta.value); const u = list.filter(x => x.k === 'unit').length, p = list.filter(x => x.k === 'pos').length, bad = list.filter(x => x.bad).length;
          el.querySelector('[data-prev]').innerHTML = list.length ? list.map(x => `<div class="o1-pl${x.bad ? ' is-bad' : ''}" style="padding-left:${x.depth * 18}px">${icon(x.k === 'unit' ? 'sitemap' : x.head ? 'crown' : 'user')}<span>${esc(x.k === 'unit' ? x.name : x.title)}</span>${x.head ? '<i class="o1-tag">kierownik</i>' : ''}${x.k === 'unit' ? `<i class="o1-tag">${esc(S.types[x.type].name)}</i>` : x.person ? `<i class="o1-tag is-me">${esc(O.pname(x.person))}</i>` : x.who ? `<i class="o1-tag is-away" data-tip="${x.many.length ? esc('Pasuje kilka osób: ' + x.many.slice(0, 4).map(m => m.name).join(', ') + '. Wpisz całe nazwisko, inaczej zostanie wakat') : 'Nie ma takiego konta, zostanie wakat'}">${esc(x.who)}?</i>` : '<i class="o1-tag">wakat</i>'}${x.bad ? `<small>${x.bad}</small>` : ''}</div>`).join('') + `<div class="o1-hint">${u} ${PJ.plural(u, 'jednostka', 'jednostki', 'jednostek')}, ${p} ${PJ.plural(p, 'stanowisko', 'stanowiska', 'stanowisk')}${bad ? `, do poprawy: ${bad}` : ''}</div>` : `<div class="pj-empty">${icon('list')}<span>Tu zobaczysz drzewo.</span></div>`;
          el.querySelector('[data-ok]').disabled = !u || bad > 0;
        }; ta.addEventListener('input', draw); el.querySelector('[data-sample]').addEventListener('click', () => { ta.value = SAMPLE; draw(); }); draw(); },
      onOk: v => { const units = list.filter(x => x.k === 'unit'); units.forEach(x => { x.id = O.uid('u'); });
        U.change('Dodane z listy: ' + units.length + ' ' + PJ.plural(units.length, 'jednostka', 'jednostki', 'jednostek'), s => { units.forEach((x, i) => { const par = x.parent ? x.parent.id : v.under || null; s.units[x.id] = { id: x.id, name: x.name, code: codeOf(s, x.name), type: x.type, parent: par, color: x.parent ? s.units[par].color : 1 + (O.vals(s.units).length % 8), head: null, deputies: [], order: O.uid('n').slice(2) * 1 };
          x.pos.forEach((p, j) => { const pid = O.uid('p'); s.pos[pid] = { id: pid, unit: x.id, title: p.title, role: C.roleFor(s, p.title), staff: false, reports: null, functional: [], order: O.uid('n').slice(2) * 1 }; if (!j) s.units[x.id].head = pid; if (p.person) O.assign(s, pid, p.person); }); }); }, { k: 'unit', id: units[0].id }); } });
  };

  // ----- Templates -----
  const T = [
    { id: 'mala', name: 'Mała firma', about: 'Właściciel i dwa zespoły.', text: 'Firma\n  Właściciel\n  Zespół Sprzedaży\n    Kierownik zespołu\n    Handlowiec\n  Zespół Realizacji\n    Kierownik zespołu\n    Specjalista\n    Specjalista' },
    { id: 'dzialy', name: 'Firma z działami', about: 'Zarząd i działy, w działach zespoły.', text: 'Firma\n  Prezes zarządu\n  Dział Sprzedaży\n    Dyrektor handlowy\n    Handlowiec\n    Handlowiec\n  Dział Realizacji\n    Dyrektor realizacji\n    Kierownik projektu\n    Inżynier\n  Dział Finansów\n    Dyrektor finansowy\n    Księgowa' },
    { id: 'piony', name: 'Piony biznesowe i Q&R&D', about: 'Pion Q&R&D kwalifikuje, piony linii biznesowych wytwarzają.', text: 'Firma\n  Prezes zarządu\n  Dział Sprzedaży\n    Dyrektor handlowy\n    Handlowiec\n    Handlowiec\n  Pion Q&R&D\n    Dyrektor pionu\n    Zespół Architektury\n      Główny architekt\n      Architekt\n      Analityk rynku i dostawców\n    Zespół Rozwoju\n      Kierownik zespołu\n      Developer\n      Tester\n  Pion Linii Biznesowej A\n    Dyrektor pionu\n    Zastępca dyrektora\n    Zespół Wytwarzania\n      Kierownik zespołu\n      Inżynier\n  Pion Linii Biznesowej B\n    Dyrektor pionu\n    Zespół Wytwarzania\n      Kierownik zespołu\n      Inżynier\n  Dział Finansów\n    Dyrektor finansowy\n    Księgowa' }
  ];
  W.template = function () {
    const S = U.S(), empty = !O.vals(S.units).length; let cur = T[2];
    const tree = t => parseOutline(t.text).map(x => `<div class="o1-pl" style="padding-left:${x.depth * 18}px">${icon(x.k === 'unit' ? 'sitemap' : 'user')}<span>${esc(x.k === 'unit' ? x.name : x.title)}</span></div>`).join('');
    W.open({ title: 'Zacznij od szablonu', icon: 'layers', size: 'lg', ok: 'Wczytaj szablon', body: `<div class="o1-paste"><div><div class="o1-choice" data-tpl>${T.map(t => `<label><input type="radio" name="tpl" value="${t.id}"${t === cur ? ' checked' : ''}><span><b>${t.name}</b><small>${t.about}</small></span></label>`).join('')}</div>${empty ? '' : `<div class="pj-sec-title o1-mt">Obecna struktura</div><div class="o1-choice"><label><input type="radio" name="mode" value="add" checked><span><b>Dołóż obok</b><small>Szablon stanie na najwyższym poziomie, przeciągniesz go gdzie trzeba.</small></span></label><label><input type="radio" name="mode" value="replace"><span><b>Zastąp wszystko</b><small>Obecne jednostki znikną ze szkicu. Zapis nastąpi dopiero po Twoim kliknięciu.</small></span></label></div>`}<div class="o1-hint">Szablon tworzy jednostki i wakaty, bez osób.</div></div><div><div class="pj-sec-title">${icon('eye')}Podgląd</div><div class="o1-prev" data-prev>${tree(cur)}</div></div></div>`,
      onChange: (v, el, n) => { if (n === 'tpl') { cur = T.filter(t => t.id === v.tpl)[0]; el.querySelector('[data-prev]').innerHTML = tree(cur); } },
      onOk: v => { const units = parseOutline(cur.text).filter(x => x.k === 'unit'); units.forEach(x => { x.id = O.uid('u'); });
        U.change('Szablon: ' + cur.name, s => { if (v.mode === 'replace') { s.units = {}; s.pos = {}; s.asg = {}; } let c = 0; units.forEach(x => { if (x.depth === 1) c++; const deputy = [];
          s.units[x.id] = { id: x.id, name: x.depth ? x.name : PJ.D.org.short, code: codeOf(s, x.name), type: x.depth ? x.type : 'firma', parent: x.parent ? x.parent.id : null, color: x.depth === 0 ? 1 : x.depth === 1 ? 1 + c % 8 : s.units[x.parent.id].color, head: null, deputies: deputy, order: O.uid('n').slice(2) * 1 };
          x.pos.forEach((p, j) => { const pid = O.uid('p'); s.pos[pid] = { id: pid, unit: x.id, title: p.title, role: C.roleFor(s, p.title), staff: false, reports: null, functional: [], order: O.uid('n').slice(2) * 1 }; if (!j) s.units[x.id].head = pid; else if (/^Zastępca/.test(p.title)) deputy.push(pid); }); }); }, { k: 'unit', id: units[0].id }); U.fitSoon(); } });
  };

  // ----- CSV: the same columns out and in -----
  const COLS = ['jednostka_kod', 'jednostka', 'typ', 'nadrzedna_kod', 'stanowisko', 'rola', 'miejsce', 'osoba', 'email', 'etat', 'krotka_nazwa'];
  W.csv = function (S) {
    const q = v => /[;"\n]/.test(v) ? '"' + String(v).replace(/"/g, '""') + '"' : v, lines = [COLS.join(';')];
    const walk = p => O.kids(S, p).forEach(u => { const rows = C.rowsOf(S, u), base = [u.code, u.name, S.types[u.type].name, u.parent ? S.units[u.parent].code : ''];
      if (!rows.length) lines.push(base.concat(['', '', '', '', '', '', u.short || '']).map(q).join(';'));
      rows.forEach(r => { const a = O.asgOf(S, r.p.id)[0], pr = a && O.person(a.person); lines.push(base.concat([r.p.title, S.roles[r.p.role] ? S.roles[r.p.role].name : '', { head: 'kierownik', deputy: 'zastepca', staff: 'sztab' }[r.tag] || '', pr ? pr.name : '', pr ? pr.email || '' : '', a ? String(a.share).replace('.', ',') : '', u.short || '']).map(q).join(';')); }); walk(u.id); }); walk(null);
    return '\ufeff' + lines.join('\r\n');
  };
  function parseCsv(text) {
    const rows = []; let f = '', r = [], q = false; text = text.replace(/^\ufeff/, ''); const sep = text.split('\n')[0].indexOf(';') >= 0 ? ';' : ',';
    for (let i = 0; i < text.length; i++) { const c = text[i]; if (q) { if (c === '"') { if (text[i + 1] === '"') { f += '"'; i++; } else q = false; } else f += c; } else if (c === '"') q = true; else if (c === sep) { r.push(f); f = ''; } else if (c === '\n') { r.push(f.replace(/\r$/, '')); rows.push(r); r = []; f = ''; } else f += c; }
    if (f || r.length) { r.push(f); rows.push(r); }
    const head = (rows.shift() || []).map(h => PJ.fold(h.trim())); return { head, rows: rows.filter(x => x.some(c => c.trim())).map((x, i) => { const o = { n: i + 2 }; head.forEach((h, j) => { o[h] = (x[j] || '').trim(); }); return o; }) };
  }
  // builds the structure the file describes; problems stop the save until each one has a decision
  function dryRun(S, rows, mode, fix) {
    const out = O.clone(S), errs = [], codes = {}, near = m => { const l = PJ.D.people.map(p => [p, PJ.fuzzy(PJ.fold(m.split('@')[0]).replace(/[^a-z]/g, ''), PJ.fold(p.name).replace(/[^a-z]/g, ''))]).filter(x => x[1]); const direct = PJ.D.people.filter(p => PJ.fold(p.name) === PJ.fold(m))[0]; return direct || (l.sort((a, b) => b[1].score - a[1].score)[0] || [null])[0]; };
    O.vals(out.units).forEach(u => { codes[u.code] = u.id; });
    if (mode === 'replace') { out.pos = {}; out.asg = {}; O.vals(out.units).forEach(u => { u.parent = null; }); }
    const seenU = {}, used = {};
    const act = r => fix[r.n];
    rows.forEach(r => { if (act(r) === 'skip') return; const code = (r.jednostka_kod || '').toUpperCase(); if (!code) { errs.push({ r, text: 'Brak kodu jednostki', acts: [['skip', 'Pomiń wiersz']] }); return; }
      const t = O.vals(out.types).filter(x => PJ.fold(x.name) === PJ.fold(r.typ || ''))[0]; if (!codes[code] && r.typ && !t && act(r) !== 'type') { errs.push({ r, text: `Nieznany typ jednostki „${r.typ}”`, acts: [['type', 'Użyj: Zespół'], ['skip', 'Pomiń wiersz']] }); return; }
      if (!codes[code]) { const id = O.uid('u'); codes[code] = id; out.units[id] = { id, name: r.jednostka || code, code, type: t ? t.id : 'zespol', parent: null, color: 1 + Object.keys(codes).length % 8, head: null, deputies: [], order: O.uid('n').slice(2) * 1 }; } else if (!seenU[code] && r.jednostka) { out.units[codes[code]].name = r.jednostka; if (t) out.units[codes[code]].type = t.id; }
      if (!seenU[code] && mode === 'replace') { out.units[codes[code]].head = null; out.units[codes[code]].deputies = []; } if (!seenU[code] && r.krotka_nazwa !== undefined) out.units[codes[code]].short = r.krotka_nazwa; seenU[code] = 1; });
    rows.forEach(r => { if (act(r) === 'skip') return; const id = codes[(r.jednostka_kod || '').toUpperCase()], pc = (r.nadrzedna_kod || '').toUpperCase(); if (!id) return;
      if (pc) { if (!codes[pc]) { if (act(r) !== 'top') errs.push({ r, text: `Nie ma jednostki nadrzędnej ${pc}`, acts: [['top', 'Ustaw na najwyższym poziomie'], ['skip', 'Pomiń wiersz']] }); } else if (O.subtree(out, id).indexOf(codes[pc]) >= 0) { if (act(r) !== 'keep') errs.push({ r, text: 'Pętla: jednostka byłaby pod samą sobą', acts: [['keep', mode === 'replace' ? 'Ustaw na najwyższym poziomie' : 'Zostaw obecne miejsce'], ['skip', 'Pomiń wiersz']] }); } else { out.units[id].parent = codes[pc]; out.units[id].color = out.units[codes[pc]].parent ? out.units[codes[pc]].color : out.units[id].color; } }
      if (!r.stanowisko) { if (r.osoba || r.email) errs.push({ r, text: `Brak nazwy stanowiska, osoba: ${r.osoba || r.email}`, acts: [['skip', 'Pomiń wiersz']] }); return; }
      const pers = r.email ? PJ.D.people.filter(p => p.email.toLowerCase() === r.email.toLowerCase())[0] || O.M.ext.filter(x => (x.email || '').toLowerCase() === r.email.toLowerCase())[0] : r.osoba ? PJ.D.people.filter(p => PJ.fold(p.name) === PJ.fold(r.osoba))[0] : null; let who = pers ? pers.id : null;
      if (!who && (r.email || r.osoba) && act(r) !== 'vac') { const g = near(r.osoba || r.email); if (act(r) === 'near' && g) who = g.id; else errs.push({ r, text: `Nie ma konta ${r.email || r.osoba}`, acts: (g ? [['near', 'Użyj: ' + g.name]] : []).concat([['vac', 'Zostaw wakat'], ['skip', 'Pomiń wiersz']]) }); }
      const share = +(r.etat || '1').replace(',', '.'); if (!(share > 0 && share <= 1) && act(r) !== 'full') { errs.push({ r, text: `Błędna część etatu „${r.etat}”`, acts: [['full', 'Ustaw 1,0'], ['skip', 'Pomiń wiersz']] }); return; }
      let pos = mode === 'replace' ? null : O.posOf(out, id).filter(p => p.title === r.stanowisko && !used[p.id]).sort((a, b) => (O.holder(out, b.id) === who) - (O.holder(out, a.id) === who))[0];
      // the same position of the current structure keeps its identity, so the comparison shows real changes only
      if (mode === 'replace') { const old = O.posOf(S, id).filter(p => p.title === r.stanowisko && !used[p.id]).sort((a, b) => (O.holder(S, b.id) === who) - (O.holder(S, a.id) === who))[0]; if (old) { pos = out.pos[old.id] = O.clone(old); } }
      if (!pos) { const pid = O.uid('p'); pos = out.pos[pid] = { id: pid, unit: id, title: r.stanowisko, role: C.roleFor(out, r.stanowisko), staff: false, reports: null, functional: [], order: O.uid('n').slice(2) * 1 }; } used[pos.id] = 1;
      const rl = O.vals(out.roles).filter(x => PJ.fold(x.name) === PJ.fold(r.rola || ''))[0]; if (rl) pos.role = rl.id; pos.staff = r.miejsce === 'sztab';
      if (r.miejsce === 'kierownik') out.units[id].head = pos.id; if (r.miejsce === 'zastepca' && out.units[id].deputies.indexOf(pos.id) < 0) out.units[id].deputies.push(pos.id);
      const oldA = (mode === 'replace' ? O.asgOf(S, pos.id) : O.asgOf(out, pos.id))[0];
      if (oldA && oldA.person === who) { out.asg[oldA.id] = O.clone(oldA); out.asg[oldA.id].share = act(r) === 'full' ? 1 : share; } else if (who || r.osoba || r.email || mode === 'replace') { if (who) O.assign(out, pos.id, who, { share: act(r) === 'full' ? 1 : share }); else O.asgOf(out, pos.id).forEach(a => { delete out.asg[a.id]; }); } });
    if (mode === 'replace') O.vals(out.units).forEach(u => { if (!seenU[u.code]) delete out.units[u.id]; });
    O.vals(out.units).forEach(u => { if (u.parent && !out.units[u.parent]) u.parent = null; if (u.head && !out.pos[u.head]) u.head = null; u.deputies = u.deputies.filter(d => out.pos[d]); });
    O.vals(out.pos).forEach(p => { if (p.reports && !out.pos[p.reports]) p.reports = null; p.functional = p.functional.filter(x => out.pos[x]); }); O.fixMain(out);
    return { state: out, errs, diff: O.diff(S, out) };
  }
  const SAMPLE_CSV = COLS.join(';') + '\n' + ['SYM;Pion Systemów Medycznych;Pion;SOL;Dyrektor pionu;Dyrektor;kierownik;Marta Lipska;ml@solutio.pl;1', 'SYM-W;Zespół Wdrożeń Szpitalnych;Zespół;SYM;Kierownik zespołu;Kierownik zespołu;kierownik;;;1', 'SYM-W;Zespół Wdrożeń Szpitalnych;Zespół;SYM;Wdrożeniowiec;Inżynier;;Iga Sobczak;iga.sobczk@solutio.pl;1', 'SYM-W;Zespół Wdrożeń Szpitalnych;Zespół;SYM;Wdrożeniowiec;Inżynier;;Rafał Kowal;ro@solutio.pl;10', 'SYM-H;Hotline medyczny;Sekcja;SYM;Specjalista;Specjalista;;;;1'].join('\n');
  W.import = function () {
    const S = U.S(); let file = null, res = null, fix = {}, tab = 'err';
    const w = W.open({ title: 'Import z pliku', icon: 'upload', size: 'lg', ok: 'Wczytaj do szkicu', off: true, left: '<button class="btn btn-ghost" type="button" data-tpl>' + icon('download') + 'Pobierz wzór</button><button class="btn btn-ghost" type="button" data-sample>Wczytaj przykład z błędami</button>',
      body: `<div class="o1-drop" data-dropfile tabindex="0" role="button">${icon('upload')}<b data-fname>Upuść plik CSV albo kliknij</b><small>Eksport struktury można poprawić w Excelu, zapisać jako CSV i wczytać z powrotem.</small><input type="file" accept=".csv,text/csv" hidden></div><div class="segmented" role="group" aria-label="Tryb"><button type="button" class="active" data-mode="add">Uzupełnij i zmień</button><button type="button" data-mode="replace">Plik zastępuje wszystko</button></div><div data-res></div>`,
      onOpen: el => { let mode = 'add'; const input = el.querySelector('[type=file]'), dz = el.querySelector('[data-dropfile]'), box = el.querySelector('[data-res]');
        const draw = () => { if (!file) return; res = dryRun(S, file.rows, mode, fix); const add = res.diff.filter(d => d.op === '+').length, ch = res.diff.filter(d => d.op === '~').length, del = res.diff.filter(d => d.op === '-').length;
          el.querySelector('[data-ok]').disabled = !!res.errs.length || !res.diff.length;
          box.innerHTML = `<div class="o1-kpis"><button type="button" data-t="err" class="${tab === 'err' ? 'on' : ''}" data-tone="${res.errs.length ? 'bad' : 'ok'}"><b>${res.errs.length}</b>do decyzji</button><button type="button" data-t="+" class="${tab === '+' ? 'on' : ''}"><b>${add}</b>dodane</button><button type="button" data-t="~" class="${tab === '~' ? 'on' : ''}"><b>${ch}</b>zmienione</button><button type="button" data-t="-" class="${tab === '-' ? 'on' : ''}"><b>${del}</b>usunięte</button></div>` +
            (tab === 'err' ? (res.errs.length ? `<div class="o1-diff">${res.errs.map(e => `<div class="o1-d" data-op="-"><span class="o1-dop">${icon('alert')}</span><span class="o1-who"><b>Wiersz ${e.r.n}: ${esc(e.text)}</b><small>${esc([e.r.jednostka, e.r.stanowisko].filter(Boolean).join(' · '))}</small></span><span class="o1-acts">${e.acts.map((a, i) => `<button class="btn btn-sm${i ? ' btn-ghost' : ''}" type="button" data-fix="${e.r.n}:${a[0]}">${esc(a[1])}</button>`).join('')}</span></div>`).join('')}</div>` : `<div class="pj-empty">${icon('check-circle')}<b>${res.diff.length ? 'Można wczytać' : 'Plik niczego nie zmienia'}</b><span>${Object.keys(fix).length ? 'Twoje decyzje: ' + Object.keys(fix).length : ''}</span></div>`) : W.diffHtml(res.diff.filter(d => d.op === tab))); };
        const load = (text, name) => { const p = parseCsv(text); if (p.head.indexOf('jednostka_kod') < 0) { PJ.toast('W pliku brakuje kolumny jednostka_kod. Pobierz wzór.', { tone: 'warn' }); return; } file = p; fix = {}; tab = 'err'; el.querySelector('[data-fname]').textContent = `${name} · ${p.rows.length} ${PJ.plural(p.rows.length, 'wiersz', 'wiersze', 'wierszy')}`; draw(); };
        const read = f => { if (!f) return; if (!/\.csv$/i.test(f.name)) { PJ.toast('Wybierz plik CSV.', { tone: 'warn' }); return; } f.text().then(t => load(t, f.name)); };
        dz.addEventListener('click', e => { if (e.target !== input) input.click(); }); dz.addEventListener('keydown', e => { if (e.key === 'Enter') input.click(); }); input.addEventListener('change', () => read(input.files[0]));
        dz.addEventListener('dragover', e => { e.preventDefault(); dz.classList.add('is-over'); }); dz.addEventListener('dragleave', () => dz.classList.remove('is-over')); dz.addEventListener('drop', e => { e.preventDefault(); dz.classList.remove('is-over'); read(e.dataTransfer.files[0]); });
        el.addEventListener('click', e => { const f = e.target.closest('[data-fix]'), m = e.target.closest('[data-mode]'), t = e.target.closest('[data-t]'); if (f) { const [n, a] = f.dataset.fix.split(':'); fix[n] = a; draw(); } if (m) { mode = m.dataset.mode; el.querySelectorAll('[data-mode]').forEach(b => b.classList.toggle('active', b === m)); draw(); } if (t) { tab = t.dataset.t; draw(); } if (e.target.closest('[data-sample]')) load(SAMPLE_CSV, 'przyklad.csv'); if (e.target.closest('[data-tpl]')) W.download('wzor-struktury.csv', '\ufeff' + SAMPLE_CSV, 'text/csv'); }); },
      onOk: () => { const next = res.state; U.change('Import: ' + res.diff.length + ' ' + PJ.plural(res.diff.length, 'zmiana', 'zmiany', 'zmian'), s => { ['units', 'pos', 'asg'].forEach(k => { s[k] = next[k]; }); }); U.go('schemat'); U.fitSoon(); } });
    return w;
  };

  // ----- Files -----
  W.download = function (name, data, type) { const b = data instanceof Blob ? data : new Blob([data], { type: type || 'text/plain' }), a = document.createElement('a'); a.href = URL.createObjectURL(b); a.download = name; document.body.appendChild(a); a.click(); a.remove(); setTimeout(() => URL.revokeObjectURL(a.href), 4000); PJ.toast('Pobrano: ' + name); };
  function branch(S, id) { if (!id) return S; const s = O.clone(S), keep = O.subtree(S, id); O.vals(s.units).forEach(u => { if (keep.indexOf(u.id) < 0) delete s.units[u.id]; }); s.units[id].parent = null; O.vals(s.pos).forEach(p => { if (keep.indexOf(p.unit) < 0) { O.asgOf(s, p.id).forEach(a => delete s.asg[a.id]); delete s.pos[p.id]; } }); O.vals(s.pos).forEach(p => { if (p.reports && !s.pos[p.reports]) p.reports = null; }); return s; }
  W.export = function (unit) {
    const S = U.S(); let v0 = { fmt: 'pdf', unit: unit || '', mode: U.mode, names: true, theme: 'light', paper: 'A3' };
    W.open({ title: 'Eksport struktury', icon: 'download', size: 'lg', ok: 'Pobierz', body: `<div class="o1-paste is-exp"><div>${form([row('Format', sel('fmt', [['pdf', 'PDF do druku'], ['png', 'Obraz PNG'], ['svg', 'Rysunek SVG'], ['csv', 'Tabela CSV (Excel, ponowny import)']], 'pdf')), row('Zakres', sel('unit', [['', 'cała organizacja']].concat(unitOpts(S)), unit || '')), row('Widok', sel('mode', [['jednostki', 'jednostki z zespołami'], ['osoby', 'osoby i przełożeni']], U.mode)), row('Papier', sel('paper', [['A4', 'A4 poziomo'], ['A3', 'A3 poziomo'], ['A2', 'A2 poziomo']], 'A3')), row('Tło', sel('theme', [['light', 'jasne'], ['dark', 'ciemne']], 'light')), row('', tog('names', true, 'Nazwiska'), 'Bez nazwisk zostają same stanowiska.')])}</div><div><div class="pj-sec-title">${icon('eye')}Podgląd</div><div class="o1-expprev" data-prev></div></div></div>`,
      onOpen: el => { el._draw = () => { const v = Object.assign(v0, el._vals()), box = el.querySelector('[data-prev]'); box.innerHTML = v.fmt === 'csv' ? `<pre>${esc(W.csv(branch(S, v.unit)).slice(1, 1600))}</pre>` : C.svgOf(branch(S, v.unit), { mode: v.mode, names: v.names, theme: v.theme, day: U.day }); el.querySelectorAll('[name=paper]').forEach(x => { x.disabled = v.fmt !== 'pdf'; }); ['mode', 'theme'].forEach(k => { el.querySelector(`[name=${k}]`).disabled = v.fmt === 'csv'; }); el.querySelector('[data-ok]').textContent = v.fmt === 'pdf' ? 'Drukuj albo zapisz PDF' : 'Pobierz'; }; el._draw(); },
      onChange: (v, el) => el._draw(),
      onOk: v => { const s = branch(S, v.unit), base = 'struktura-' + (v.unit ? S.units[v.unit].code.toLowerCase() : 'solutio') + '-' + U.day; if (v.fmt === 'csv') { W.download(base + '.csv', W.csv(s), 'text/csv'); return; }
        const svg = C.svgOf(s, { mode: v.mode, names: v.names, theme: v.theme, day: U.day });
        if (v.fmt === 'svg') W.download(base + '.svg', svg, 'image/svg+xml');
        else if (v.fmt === 'png') { const im = new Image(), m = svg.match(/viewBox="\S+ \S+ (\S+) (\S+)"/); im.onload = () => { const c = document.createElement('canvas'), k = Math.min(2, 8000 / +m[1]); c.width = m[1] * k; c.height = m[2] * k; c.getContext('2d').drawImage(im, 0, 0, c.width, c.height); c.toBlob(b => W.download(base + '.png', b)); }; im.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg); }
        else { const f = document.createElement('iframe'); f.className = 'o1-print'; document.body.appendChild(f); f.contentDocument.write(`<title>${base}</title><style>@page{size:${v.paper} landscape;margin:8mm}body{margin:0}svg{width:100%;height:auto;max-height:96vh}</style>${svg}`); f.contentDocument.close(); setTimeout(() => { f.contentWindow.focus(); f.contentWindow.print(); setTimeout(() => f.remove(), 1500); }, 250); PJ.toast('Otwarto okno druku, wybierz drukarkę albo „Zapisz jako PDF”.', { tone: 'info' }); } } });
  };

  // ----- Covers and absences -----
  const SCOPE = W.SCOPE = { all: 'wszystkie sprawy', approvals: 'tylko sprawy do zatwierdzenia', escalations: 'tylko eskalacje' };
  // rules for people who are not administrators: nothing in the past, what has started can only be ended
  const past = (v, old, rec) => old && v.from !== rec.from ? 'Wpis już się zaczął, więc początek zmienia administrator. Możesz zmienić ostatni dzień.' : !old && v.from < O.TODAY ? 'Datę wstecz wpisuje administrator.' : v.to < O.TODAY ? 'Ostatni dzień nie może być w przeszłości. Możesz zakończyć dzisiaj.' : null;
  const leaves = (id, to) => { const l = O.leaveOf(id); return l && to > l.date ? `${O.pname(id)} odchodzi, ostatni dzień: ${O.fmt(l.date)}. Skróć zastępstwo albo wybierz inną osobę.` : null; };
  W.cover = function (id, person) {
    const adm = O.isAdmin(), c = id ? O.M.covers.filter(x => x.id === id)[0] : { person: person || PJ.D.me, by: '', scope: 'all', from: O.TODAY, to: O.addDays(O.TODAY, 8) };
    const old = id && c.from <= O.TODAY;
    W.open({ title: id ? 'Zastępstwo za: ' + O.pname(c.person) : 'Nowe zastępstwo', icon: 'users', body: form([id || !adm ? row('Za kogo', PJ.who(c.person)) + `<input type="hidden" name="person" value="${c.person}">` : row('Za kogo', sel('person', PJ.D.people.map(p => [p.id, p.name]).sort((a, b) => a[1].localeCompare(b[1], 'pl')), c.person)), row('Zastępuje', peopleBox('by')), row('Zakres', sel('scope', Object.keys(SCOPE).map(k => [k, SCOPE[k]]), c.scope), 'Zastępca dostaje sprawy, które proces przydzieliłby tej osobie. Nie zyskuje nowych uprawnień.'), row('Pierwszy dzień', inp('from', c.from, { type: 'date', min: adm || old ? '' : O.TODAY, lock: old && !adm })), row('Ostatni dzień', inp('to', O.lastDay(c.to), { type: 'date' }))]),
      onOpen: el => { W.people(el, 'by', { value: c.by, skip: id || !adm ? [c.person] : [] }); },
      onOk: v => { if (!v.by) return 'Wybierz, kto zastępuje.'; if (v.by === v.person) return 'Nie można zastępować samego siebie.'; if (!v.from || !v.to || v.to < v.from) return 'Ostatni dzień nie może być przed pierwszym.'; const no = !adm && past(v, old, c) || leaves(v.by, v.to); if (no) return no; const clash = O.M.covers.filter(x => x.id !== id && x.person === v.person && (x.scope === v.scope || x.scope === 'all' || v.scope === 'all') && x.from <= v.to && v.from < x.to)[0]; if (clash) return `W tym czasie zastępuje już ${O.pname(clash.by)}.`;
        // somebody else from today on: the days that passed keep the person who really stood in
        const swap = id && old && !adm && (v.by !== c.by || v.scope !== c.scope), rec = { id: id && !swap ? id : O.uid('c'), person: v.person, by: v.by, scope: v.scope, from: swap ? O.TODAY : v.from, to: O.addDays(v.to, 1) }; U.fact(() => { O.M.covers = O.M.covers.filter(x => x.id !== id).concat(swap && c.from < O.TODAY ? [Object.assign({}, c, { to: O.TODAY })] : [], [rec]); }, `${O.pname(v.by)} zastępuje: ${O.pname(v.person)}`); } });
  };
  W.away = function (id, person) {
    const adm = O.isAdmin(), a = id ? O.M.away.filter(x => x.id === id)[0] : { person: person || PJ.D.me, from: O.TODAY, to: O.addDays(O.TODAY, 1) }, old = id && a.from <= O.TODAY;
    W.open({ title: id ? 'Nieobecność: ' + O.pname(a.person) : 'Nowa nieobecność', icon: 'calendar', ok: 'Zapisz', body: form([id || !adm ? row('Osoba', PJ.who(a.person)) + `<input type="hidden" name="person" value="${a.person}">` : row('Osoba', sel('person', PJ.D.people.map(p => [p.id, p.name]).sort((x, y) => x[1].localeCompare(y[1], 'pl')), a.person)), row('Pierwszy dzień', inp('from', a.from, { type: 'date', min: adm || old ? '' : O.TODAY, lock: old && !adm })), row('Ostatni dzień', inp('to', O.lastDay(a.to), { type: 'date' })), id ? '' : row('Zastępuje', peopleBox('by'))]) + '<div class="o1-hint">Powodu nie zapisujemy. Daty widzi ta osoba, jej przełożeni i administratorzy, pozostali tylko „nieobecność” w danym dniu.</div>',
      onOpen: el => { if (!id) W.people(el, 'by', { none: 'Bez zastępstwa', value: '' }); },
      onOk: v => { if (!v.from || !v.to || v.to < v.from) return 'Ostatni dzień nie może być przed pierwszym.'; const no = !adm && past(v, old, a) || v.by && leaves(v.by, v.to); if (no) return no; if (O.M.away.some(x => x.id !== id && x.person === v.person && x.from <= v.to && v.from < x.to)) return 'W tym czasie jest już wpisana nieobecność.'; if (v.by === v.person) return 'Nie można zastępować samego siebie.';
        const to = O.addDays(v.to, 1); U.fact(() => { O.M.away = O.M.away.filter(x => x.id !== id).concat([{ id: id || O.uid('n'), person: v.person, from: v.from, to }]); if (v.by) O.M.covers.push({ id: O.uid('c'), person: v.person, by: v.by, scope: 'all', from: v.from, to }); }, 'Nieobecność zapisana: ' + O.pname(v.person)); } });
  };
  // ----- Places a plan leaves without a home: one decision each, then the approval -----
  W.places = function (p, ok, done) {
    const m = O.planMerge(Object.assign({}, p, { fix: {} })), S = m.state, units = unitOpts(S), fix = p.fix || {};
    W.open({ title: 'Dokąd to przenieść?', icon: 'move', size: 'lg', ok, body: `<div class="o1-note is-warn">${icon('alert')}<span>Plan zamyka miejsca, w których od jego przygotowania coś przybyło. Wskaż, gdzie ma być od ${O.fmt(p.date)}.</span></div><div class="o1-diff o1-mt">${m.open.map(x => { const h = x.kind === 'pos' && O.holder(O.asOf(p.date, p.id), x.id); return `<div class="o1-d"><span class="o1-dop">${icon(x.kind === 'unit' ? 'sitemap' : 'briefcase')}</span><span class="o1-who"><b>${esc(x.name)}${x.kind === 'pos' ? ', ' + esc(O.pname(h)) : ''}</b><small>${x.from ? 'było w: ' + esc(x.from) : 'jednostka byłaby pod samą sobą'}</small></span>${sel(x.key, [['?', 'wybierz miejsce']].concat(x.kind === 'unit' ? [['', 'najwyższy poziom']] : [], units.filter(u => x.kind !== 'unit' || O.subtree(S, x.id).indexOf(u[0]) < 0), x.kind === 'pos' ? [['-', 'zamknij stanowisko']] : []), fix[x.key] === undefined ? '?' : fix[x.key], { label: 'Nowe miejsce: ' + x.name })}</div>`; }).join('')}</div><div class="o1-err" role="alert" hidden></div>`,
      onOk: v => { const miss = m.open.filter(x => v[x.key] === '?')[0]; if (miss) return `Wskaż miejsce: ${miss.name}.`; const out = {}; m.open.forEach(x => { out[x.key] = v[x.key]; }); done(out); } });
  };
  // ----- Departure: what the person holds on the last day and who takes it -----
  W.leave = function (person) {
    const D = PJ.D, P = O.person(person); if (O.leaveOf(person)) { U.act('leaveshow', person); return; }
    const tasks = D.tasks.filter(t => (t.who || t.assignee) === person && ['gotowe', 'wydanie'].indexOf(t.step) < 0), projs = D.projects.filter(p => p.pm === person);
    const ppl = D.people.filter(p => p.id !== person && !O.leaveOf(p.id)).map(p => [p.id, p.name]).sort((a, b) => a[1].localeCompare(b[1], 'pl')), kept = {}; let groups = [], S = null;
    // the list belongs to the chosen day: covers that end earlier and positions given up before are not in it
    const collect = date => {
      const eff = O.addDays(date, 1); S = O.asOf(eff); const m = O.mainPos(S, person) && O.managerPos(S, O.mainPos(S, person)), b = m && O.holder(S, m), boss = b && b !== person && !O.leaveOf(b) ? b : ''; groups = [];
      O.asgsOfPerson(S, person).forEach(a => groups.push({ id: 'pos-' + a.pos, pos: a.pos, share: a.share, icon: 'briefcase', name: S.pos[a.pos].title + ', ' + S.units[S.pos[a.pos].unit].name, sub: 'stanowisko, ' + O.share(a.share), empty: 'Zostaw wakat', def: '' }));
      if (tasks.length) groups.push({ id: 'tasks', icon: 'check-square', name: `${tasks.length} ${PJ.plural(tasks.length, 'zadanie w toku', 'zadania w toku', 'zadań w toku')}`, sub: tasks.slice(0, 3).map(t => t.key).join(', ') + (tasks.length > 3 ? ' i dalsze' : ''), def: boss });
      projs.forEach(p => groups.push({ id: 'pm-' + p.id, icon: 'folder', name: 'Projekt: ' + p.name, sub: 'kierownik projektu' + (p.client && D.client(p.client) ? ', klient: ' + D.client(p.client).name : ''), def: boss }));
      O.coverList().filter(c => c.by === person && c.to > eff).forEach(c => groups.push({ id: 'cov-' + c.src, cover: c.src, skip: c.person, icon: 'users', name: 'Zastępstwo za: ' + O.pname(c.person), sub: SCOPE[c.scope] + ', do ' + O.fmt(O.lastDay(c.to)), empty: 'Zakończ zastępstwo', def: '' }));
    };
    const val = g => kept['g-' + g.id] === undefined ? g.def : kept['g-' + g.id], shareOf = g => kept['s-' + g.id] === undefined ? g.share : +String(kept['s-' + g.id]).replace(',', '.');
    const draw = el => { el.querySelector('[data-n]').textContent = groups.length; el.querySelector('[data-groups]').innerHTML = groups.map(g => `<div class="o1-d"><span class="o1-dop">${icon(g.icon)}</span><span class="o1-who"><b>${esc(g.name)}</b><small>${esc(g.sub)}</small></span>${g.pos ? `<label class="o1-share" data-tip="Część etatu przejmującej osoby">etat ${inp('s-' + g.id, shareOf(g), { type: 'number', min: .05, max: 1, step: .05, label: 'Część etatu: ' + g.name })}</label>` : ''}${sel('g-' + g.id, [['', g.empty || 'wybierz osobę']].concat(ppl.filter(p => p[0] !== g.skip)), val(g), { label: 'Przejmuje: ' + g.name })}</div>`).join('') || '<div class="o1-hint">Ta osoba niczego nie przekazuje.</div>'; sums(el); };
    const sums = el => { const n = {}; groups.filter(g => g.pos && val(g)).forEach(g => { n[val(g)] = (n[val(g)] || 0) + (shareOf(g) || 0); }); const over = Object.keys(n).map(id => [id, Math.round((n[id] + O.load(S, id)) * 100) / 100]).filter(x => x[1] > 1); el.querySelector('[data-sum]').innerHTML = over.length ? `<div class="o1-note is-warn">${icon('alert')}<span>${over.map(x => `${esc(O.pname(x[0]))} będzie mieć razem ${O.share(x[1])}`).join(', ')}. Zmniejsz część etatu przy stanowisku albo podziel stanowiska.</span></div>` : ''; };
    collect('2026-12-31');
    W.open({ title: 'Odejście z firmy: ' + P.name, icon: 'move', size: 'lg', ok: 'Zaplanuj odejście', danger: true, body: form([row('Ostatni dzień pracy', inp('date', '2026-12-31', { type: 'date', min: O.TODAY }), 'Do tego dnia nic się nie zmienia.')]) + `<div class="pj-sec-title o1-mt">${icon('forward')}Kto przejmuje<span class="n" data-n></span><span class="pj-spacer"></span><button class="pj-link" type="button" data-allto>Wszystko dla jednej osoby</button></div><div class="o1-diff" data-groups></div><div data-sum></div>`,
      onOpen: el => { draw(el); el.querySelector('[data-allto]').addEventListener('click', e => PJ.menu(e.target, [{ header: 'Przejmuje wszystko' }].concat(ppl.map(p => ({ label: p[1], html: C.av(p[0], 'sm'), run: () => { groups.forEach(g => { if (g.skip !== p[0]) kept['g-' + g.id] = p[0]; }); draw(el); } }))))); },
      onChange: (v, el, n) => { if (n === 'date') { if (v.date && v.date >= O.TODAY) { collect(v.date); draw(el); } return; } kept[n] = v[n]; sums(el); },
      onOk: v => {
        if (!v.date || v.date < O.TODAY) return 'Ostatni dzień nie może być w przeszłości.'; const miss = groups.filter(g => !g.empty && !val(g))[0]; if (miss) return `Wskaż, kto przejmuje: ${miss.name}.`;
        if (groups.some(g => g.pos && val(g) && !(shareOf(g) >= .05 && shareOf(g) <= 1))) return 'Część etatu to liczba od 0,05 do 1.';
        const eff = O.addDays(v.date, 1), base = O.clone(O.asOf(eff)), after = O.clone(base), covers = {}; O.asgsOfPerson(after, person).forEach(a => { delete after.asg[a.id]; });
        groups.filter(g => g.pos && val(g)).forEach(g => O.assign(after, g.pos, val(g), { type: 'po', from: eff, share: shareOf(g) })); O.fixMain(after); groups.filter(g => g.cover).forEach(g => { covers[g.cover] = val(g) || null; });
        U.fact(() => { O.M.plans.push({ id: O.uid('r'), kind: 'odejscie', name: 'Odejście: ' + P.name, date: eff, author: D.me, state: 'zatwierdzona', at: O.TODAY + ' 10:30', note: 'Ostatni dzień pracy: ' + O.fmt(v.date), base, after, leave: { person, date: v.date, covers, items: groups.map(g => ({ name: g.name, to: val(g) || null, empty: g.empty, share: g.pos && val(g) ? shareOf(g) : null })) }, log: [[O.TODAY + ' 10:30', D.me, 'zaplanowano odejście']] }); }, 'Odejście zaplanowane. Struktura zmieni się ' + O.fmt(eff) + '.');
      } });
  };

  // ----- Roles and types -----
  W.role = function (id) {
    const S = U.S(), r = id ? S.roles[id] : { name: '', about: '', manager: false, active: true };
    W.open({ title: id ? 'Rola: ' + r.name : 'Nowa rola', icon: 'badge-check', size: 'sm', body: form([row('Nazwa', inp('name', r.name, { focus: true })), row('Opis', inp('about', r.about, { ph: 'Za co odpowiada' })), row('', tog('manager', r.manager, 'Rola kierownicza')), row('', tog('active', r.active, 'Można wybierać'))]),
      onOk: v => { if (!v.name) return 'Podaj nazwę roli.'; if (O.vals(S.roles).some(x => x.id !== id && PJ.fold(x.name) === PJ.fold(v.name))) return 'Taka rola już jest.'; const rid = id || O.uid('rola'); U.dict((id ? 'Zmieniona rola: ' : 'Nowa rola: ') + v.name, s => { s.roles[rid] = { id: rid, name: v.name, about: v.about, manager: v.manager, active: v.active }; }); } });
  };
  W.delRole = function (id) {
    const S = U.S(), r = S.roles[id], used = O.vals(S.pos).filter(p => p.role === id).length;
    if (!used) { U.dict('Usunięta rola: ' + r.name, s => { delete s.roles[id]; }); return; }
    W.open({ title: 'Usuń rolę: ' + r.name, icon: 'trash', size: 'sm', ok: 'Zamień i usuń', danger: true, body: form([row('Zamień na', sel('to', roleOpts(S).filter(x => x[0] !== id), 'specjalista'))]) + `<div class="o1-hint">Rolę ma ${used} ${PJ.plural(used, 'stanowisko', 'stanowiska', 'stanowisk')}. Procesy, które ją wskazują, też przejdą na nową.</div>`, onOk: v => { U.dict('Usunięta rola: ' + r.name, s => { O.vals(s.pos).forEach(p => { if (p.role === id) p.role = v.to; }); delete s.roles[id]; }); } });
  };
  const TI = ['building', 'layers', 'briefcase', 'users', 'flask', 'shield', 'globe', 'package', 'wallet', 'target'];
  W.type = function (id) {
    const S = U.S(), t = id ? S.types[id] : { name: '', icon: 'users', rank: O.vals(S.types).length };
    W.open({ title: id ? 'Typ: ' + t.name : 'Nowy typ jednostki', icon: 'layers', size: 'sm', body: form([row('Nazwa', inp('name', t.name, { ph: 'np. Oddział', focus: true })), row('Ikona', `<div class="o1-icons">${TI.map(i => `<label><input type="radio" name="icon" value="${i}"${i === t.icon ? ' checked' : ''}><span>${icon(i)}</span></label>`).join('')}</div>`)]) + '<div class="o1-hint">Typ pozwala wskazać w procesie „najbliższy pion nad autorem”.</div>',
      onOk: v => { if (!v.name) return 'Podaj nazwę typu.'; if (O.vals(S.types).some(x => x.id !== id && PJ.fold(x.name) === PJ.fold(v.name))) return 'Taki typ już jest.'; const tid = id || O.uid('typ'); U.dict((id ? 'Zmieniony typ: ' : 'Nowy typ: ') + v.name, s => { s.types[tid] = { id: tid, name: v.name, icon: v.icon, rank: t.rank }; }); } });
  };
  W.delType = function (id) {
    const S = U.S(), n = O.vals(S.units).filter(u => u.type === id).length;
    if (O.vals(S.types).length < 2) { PJ.toast('Musi zostać co najmniej jeden typ.', { tone: 'warn' }); return; }
    if (!n) { U.dict('Usunięty typ: ' + S.types[id].name, s => { delete s.types[id]; }); return; }
    W.open({ title: 'Usuń typ: ' + S.types[id].name, icon: 'trash', size: 'sm', ok: 'Zamień i usuń', danger: true, body: form([row('Zamień na', sel('to', typeOpts(S).filter(x => x[0] !== id)))]) + `<div class="o1-hint">Ten typ ma ${n} ${PJ.plural(n, 'jednostka', 'jednostki', 'jednostek')}.</div>`, onOk: v => { U.dict('Usunięty typ: ' + S.types[id].name, s => { O.vals(s.units).forEach(u => { if (u.type === id) u.type = v.to; }); delete s.types[id]; }); } });
  };
})();
