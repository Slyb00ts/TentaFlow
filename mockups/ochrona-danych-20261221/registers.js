// =============================================================================
// File: registers.js - Czynności przetwarzania and Naruszenia: one definition of
// fields drives the form, the record page, the checks and the change history.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, ic, count, clock } = OD;
  const names = (ids) => ids.map((id) => OD.ASSETS[id].name).join(', ');
  const person = (id) => (id ? OD.who(id).name : '');
  const found = (v) => (v ? `${OD.dayFromIso(v)}, ${v.slice(11, 16)}` : '');
  const area = (key, label, rows = 2, extra = {}) => ({ key, label, kind: 'area', rows, ...extra });
  const DEF = {
    act: {
      list: 'activities', path: 'czynnosci', tab: 'Czynności', icon: 'registry', prefix: 'CP-2026-', add: 'Dodaj czynność', edit: 'Edytuj czynność', created: 'Dodano czynność', one: 'czynność', forms: ['czynność', 'czynności', 'czynności'],
      lead: 'Po co i na jakiej podstawie organizacja używa danych osobowych.', start: 'robocza', statuses: ['robocza', 'aktywna', 'wycofana'], end: 'wycofana', full: 'aktywna',
      fields: [
        { key: 'name', label: 'Nazwa', kind: 'text', must: 'always', wide: true }, { key: 'status', label: 'Status', kind: 'status' }, { key: 'owner', label: 'Osoba odpowiedzialna', kind: 'person', must: 'full' },
        { key: 'assets', label: 'Powiązane zasoby', kind: 'assets', must: 'full' }, area('purpose', 'Cel', 2, { must: 'full' }), { key: 'basis', label: 'Podstawa prawna', kind: 'select', options: OD.BASES, must: 'full', half: true }, { key: 'erase', label: 'Termin usunięcia', kind: 'text', half: true },
        { key: 'data', label: 'Rodzaje danych', kind: 'tags' }, { key: 'subjects', label: 'Kogo dotyczą', kind: 'tags' }, { key: 'recipients', label: 'Odbiorcy danych', kind: 'text', half: true }, { key: 'transfer', label: 'Przekazanie poza EOG', kind: 'text', half: true }, area('safeguards', 'Zabezpieczenia'),
      ],
    },
    brk: {
      list: 'breaches', path: 'naruszenia', tab: 'Naruszenia', icon: 'alert', prefix: 'NR-2026-', add: 'Zgłoś naruszenie', edit: 'Edytuj naruszenie', created: 'Dodano naruszenie', one: 'naruszenie', forms: ['naruszenie', 'naruszenia', 'naruszeń'],
      lead: 'Zdarzenia, w których dane mogły trafić w niepowołane ręce, zginąć albo ulec zmianie.', start: 'otwarte', statuses: ['otwarte', 'w analizie', 'zgłoszone', 'zamknięte'], end: 'zamknięte', full: 'always',
      fields: [
        { key: 'name', label: 'Co się stało, w skrócie', short: 'Nazwa', kind: 'text', must: 'always', wide: true }, { key: 'status', label: 'Status', kind: 'status' }, { key: 'owner', label: 'Osoba odpowiedzialna', kind: 'person', must: 'always' },
        { key: 'source', label: 'Skąd wiadomo o naruszeniu', short: 'Źródło zgłoszenia', kind: 'select', options: OD.SOURCES, must: 'always', half: true }, { key: 'reporter', label: 'Kto lub co zgłosiło', short: 'Zgłaszający', kind: 'text', half: true }, { key: 'found', label: 'Data wykrycia', kind: 'moment', must: 'always' },
        { key: 'assets', label: 'Dotknięte zasoby', kind: 'assets', must: 'always' }, area('about', 'Opis', 3, { must: 'always' }), { key: 'severity', label: 'Waga', kind: 'segment', options: ['niska', 'średnia', 'wysoka'] }, area('effects', 'Skutki'), area('actions', 'Podjęte działania'),
        { key: 'authority', label: 'Zawiadomienie urzędu', kind: 'day', half: true }, { key: 'people', label: 'Zawiadomienie osób', kind: 'day', half: true },
      ],
    },
  };
  const text = (field, v) => (field.kind === 'assets' ? names(v) : field.kind === 'person' ? person(v) : field.kind === 'tags' ? v.join(', ') : field.kind === 'moment' ? found(v) : field.kind === 'day' ? OD.dayFromIso(v) : field.kind === 'status' || field.kind === 'segment' ? OD.cap(v) : v || '');
  const label = (field) => field.short || field.label;
  const empty = (v) => (Array.isArray(v) ? !v.length : !String(v || '').trim());
  const lacking = (def, entry) => def.fields.filter((f) => empty(entry[f.key]) && (f.must === 'always' || (f.must === 'full' && entry.status !== 'robocza')));
  const toActivate = (def, entry) => def.fields.filter((f) => f.must && empty(entry[f.key]));
  const edited = (entry) => entry.log[0];
  const assetLinks = (ids, max = 9) => (ids.length ? ids.slice(0, max).map((id) => `<span class="c2" style="font-size:13px;margin:0">${OD.assetLink(id)}</span>`).join('') + (ids.length > max ? `<span class="c2">i ${ids.length - max} więcej</span>` : '') : '<span class="warn">Brak zasobów</span>');
  // ----- List ------------------------------------------------------------------------
  OD.filteredEntries = (type) => {
    const f = OD.ui[type]; const q = f.q.trim().toLowerCase();
    return OD.world()[DEF[type].list].filter((e) => (!f.status || e.status === f.status) && (!f.owner || (f.owner === '-' ? !e.owner : e.owner === f.owner)) && (!q || `${e.id} ${e.name} ${e.purpose || ''} ${e.about || ''} ${e.reporter || ''} ${names(e.assets)} ${e.assets.join(' ')} ${person(e.owner)}`.toLowerCase().includes(q)));
  };
  OD.registerScreen = (type) => {
    const def = DEF[type]; const f = OD.ui[type]; const all = OD.world()[def.list]; const owners = [...new Set(all.map((e) => e.owner))];
    const opt = (v, l, cur) => `<option value="${esc(v)}"${v === cur ? ' selected' : ''}>${esc(l)}</option>`;
    const cols = type === 'act'
      ? '<tf-column key="name" label="Czynność" renderer="html"></tf-column><tf-column key="status" label="Status" renderer="html"></tf-column><tf-column key="owner" label="Osoba odpowiedzialna" renderer="html"></tf-column><tf-column key="assets" label="Powiązane zasoby" renderer="html"></tf-column><tf-column key="basis" label="Podstawa prawna" renderer="html" hide-below="1180"></tf-column><tf-column key="last" label="Ostatnia zmiana" renderer="html" hide-below="1024"></tf-column>'
      : '<tf-column key="name" label="Naruszenie" renderer="html"></tf-column><tf-column key="status" label="Status" renderer="html"></tf-column><tf-column key="severity" label="Waga" renderer="html" hide-below="900"></tf-column><tf-column key="found" label="Wykryto" renderer="html"></tf-column><tf-column key="source" label="Skąd wiadomo" renderer="html" hide-below="1024"></tf-column><tf-column key="owner" label="Osoba odpowiedzialna" renderer="html"></tf-column><tf-column key="assets" label="Dotknięte zasoby" renderer="html"></tf-column>';
    const html = `<div class="page">${OD.backLink()}${OD.sectionHead(def.path, (OD.me().csv ? '<tf-button variant="secondary" icon="download" data-x="csv">Pobierz CSV</tf-button>' : '') + (OD.me().edit ? `<tf-button variant="primary" icon="plus" data-x="add">${def.add}</tf-button>` : OD.readOnly('Tylko odczyt, bez eksportu')), def.lead)}
      ${all.length ? '' : `<tf-empty-state icon="${def.icon}" title="Brak wpisów" message="${OD.me().edit ? 'Utwórz pierwszy wpis i powiąż go z zasobami katalogu.' : 'Nie dodano jeszcze żadnego wpisu.'}"></tf-empty-state>`}
      <div class="filters"${all.length ? '' : ' hidden'}><tf-searchbox class="f-wide" placeholder="Szukaj: nazwa, zasób, osoba, numer" value="${esc(f.q)}" debounce="160"></tf-searchbox><tf-select data-f="status" aria-label="Status"><option value="">Każdy status</option>${def.statuses.map((s) => opt(s, OD.cap(s), f.status)).join('')}</tf-select><tf-select data-f="owner" aria-label="Osoba odpowiedzialna"><option value="">Każda osoba</option>${owners.filter(Boolean).map((o) => opt(o, person(o), f.owner)).join('')}${owners.includes('') ? opt('-', 'Bez osoby', f.owner) : ''}</tf-select></div>
      <div class="sumline"${all.length ? '' : ' hidden'}></div><tf-table${all.length ? '' : ' hidden'} empty-message="Brak wpisów dla tych filtrów">${cols}</tf-table></div>`;
    return { html, mount: (main) => {
      OD.bindSection(main, def.path);
      const table = main.querySelector('tf-table');
      const draw = () => {
        const list = OD.filteredEntries(type);
        table.rows = list.map((e) => ({
          id: e.id, name: OD.recordLink(`ochrona/${def.path}`, e.id, e.name), status: OD.entryChip(e.status),
          owner: e.owner ? `<span class="c1 with" style="font-weight:500">${OD.avatar(e.owner)}${esc(person(e.owner))}</span>` : '<span class="warn">Nie wskazano</span>', assets: assetLinks(e.assets, 3), basis: e.basis ? esc(e.basis) : '<span class="none">Nie podano</span>',
          last: `<span class="c1" style="font-weight:500">${OD.when(edited(e).at)}</span><span class="c2">${esc(person(edited(e).by))}</span>`, severity: e.severity ? OD.severityChip(e.severity) : '',
          found: e.found ? `<span class="c1" style="font-weight:500">${found(e.found)}</span>` : '', source: e.source ? `<span class="c1" style="font-weight:500">${esc(e.source)}</span><span class="c2">${esc(e.reporter)}</span>` : '',
        }));
        const on = f.q || f.status || f.owner;
        main.querySelector('.sumline').innerHTML = `<span><b>${count(list.length, ...def.forms)}</b>${on ? ` z ${all.length}` : ''}</span>${on ? '<tf-button variant="ghost" size="sm" icon="x" data-x="clear">Wyczyść filtry</tf-button>' : ''}`;
        main.querySelector('[data-x="csv"]')?.toggleAttribute('disabled', !list.length);
      };
      draw();
      table.addEventListener('row-click', (e) => OD.go(`#/ochrona/${def.path}/${e.detail.row.id}`, { from: def.tab }));
      main.querySelector('tf-searchbox').addEventListener('search', (e) => { f.q = e.detail.value; draw(); });
      main.querySelectorAll('[data-f]').forEach((el) => el.addEventListener('change', (e) => { if (e.target === el && e.detail?.value !== undefined) { f[el.dataset.f] = e.detail.value; draw(); } }));
      main.firstElementChild.addEventListener('click', (e) => { const act = e.target.closest('[data-x]')?.dataset.x; if (act === 'add') form(type); else if (act === 'csv') OD.exportRegister(type); else if (act === 'clear') { Object.assign(f, { q: '', status: '', owner: '' }); OD.refresh(); } });
    } };
  };

  // ----- One entry ----------------------------------------------------------------------
  OD.entryScreen = (type, id) => {
    const def = DEF[type]; const e = OD.entry(type, id); const asked = OD.route.query.get('widok'); const tab = asked === 'historia' || (asked === 'zadania' && type === 'act' && OD.me().jobs) ? asked : 'wpis'; const need = e.status === 'robocza' ? toActivate(def, e) : [];
    const jobs = type === 'act' && OD.me().jobs ? OD.jobList().filter((j) => j.ref?.kind === 'in' && j.ref.id === id) : null;
    const value = (key) => { const field = def.fields.find((x) => x.key === key); const v = text(field, e[key]); return `<dt>${esc(label(field))}</dt><dd>${v ? esc(v) : '<span class="none">Nie podano</span>'}</dd>`; };
    const facts = type === 'act'
      ? `<div><small>Podstawa prawna</small><b>${e.basis ? esc(e.basis) : '<span class="warn">Nie podano</span>'}</b></div><div><small>Termin usunięcia</small><b>${e.erase ? esc(e.erase) : 'Nie podano'}</b></div>`
      : `<div><small>Wykryto</small><b>${found(e.found)}</b><span class="s">Zgłoszenie: ${esc(e.source.toLowerCase())}</span></div><div><small>Zawiadomienie urzędu</small><b>${e.authority ? OD.dayFromIso(e.authority) : 'Brak daty zgłoszenia'}</b>${e.people ? `<span class="s">Osoby zawiadomiono ${OD.dayFromIso(e.people)}</span>` : ''}</div>`;
    const body = tab === 'historia' ? `<section class="card block">${OD.history(e.log)}</section>`
      : tab === 'zadania' && jobs ? `${jobs.length ? '<tf-table class="t-jobs"><tf-column key="job" label="Zadanie" renderer="html"></tf-column><tf-column key="who" label="Kto uruchomił" renderer="text"></tf-column><tf-column key="start" label="Początek" renderer="text"></tf-column><tf-column key="status" label="Wynik" renderer="html"></tf-column></tf-table>' : '<tf-empty-state icon="brain" title="Brak zadań AI" message="Żadne zadanie nie wskazuje tej czynności."></tf-empty-state>'}`
        : `<div class="cols2"><section class="card block"><h2>Opis</h2><dl class="defs">${type === 'brk' ? `<dt>Skąd wiadomo</dt><dd>${esc(e.source)}${e.reporter ? `: ${esc(e.reporter)}` : ''}</dd>` : ''}${(type === 'act' ? ['purpose', 'data', 'subjects', 'recipients', 'transfer', 'safeguards'] : ['about', 'effects', 'actions', 'authority', 'people']).map(value).join('')}</dl></section>
          <section class="card block"><h2>${type === 'act' ? 'Powiązane zasoby' : 'Dotknięte zasoby'}</h2>${e.assets.length ? `<ul class="rows-l" style="margin-top:12px">${e.assets.map((a) => { const x = OD.ASSETS[a]; return `<li>${ic(x.icon)}<span>${OD.assetLink(a)}<small>${esc(x.kind)}, ${esc(x.place)}</small><small class="mono">${a}${x.deleted ? `, usunięty ${OD.dayFromIso(x.deleted.date)}` : ''}</small></span></li>`; }).join('')}</ul>` : '<p class="quiet" style="margin-top:10px">Nie powiązano żadnego zasobu.</p>'}</section></div>`;
    const html = `<div class="page">${OD.crumbs([['Ochrona danych', '#/ochrona/zadania'], [def.tab, `#/ochrona/${def.path}`], [id]])}
      ${OD.head({ icon: def.icon, title: e.name, chips: OD.entryChip(e.status) + (e.severity ? OD.chip(`Waga ${e.severity}`, { niska: 'neutral', średnia: 'warn', wysoka: 'err' }[e.severity]) : ''), sub: `<span class="mono">${id}</span>`, actions: OD.me().edit ? '<tf-button variant="primary" icon="edit" data-x="edit">Edytuj</tf-button>' : OD.readOnly('Tylko odczyt') })}
      ${need.length ? `<tf-alert style="display:block;margin-top:14px" tone="warning" title="Szkic czynności" message="Przed aktywacją uzupełnij: ${esc(need.map((x) => label(x).toLowerCase()).join(', '))}."></tf-alert>` : ''}
      <section class="card facts"><div><small>Osoba odpowiedzialna</small>${e.owner ? `<b>${OD.avatar(e.owner)}${esc(person(e.owner))}</b><span class="s">${esc(OD.cap(OD.who(e.owner).role))}</span>` : '<b class="warn">Nie wskazano</b>'}</div>${facts}<div><small>Ostatnia zmiana</small><b>${OD.when(edited(e).at)}</b><span class="s">${esc(person(edited(e).by))}, zapis nr ${e.rev}</span></div></section>
      <tf-tabs class="tabs" variant="underline" value="${tab}"><tf-tab id="wpis" icon="file-text">Wpis</tf-tab><tf-tab id="historia" icon="history" count="${e.log.length}">Historia</tf-tab>${jobs ? `<tf-tab id="zadania" icon="brain" count="${jobs.length}">Zadania AI</tf-tab>` : ''}</tf-tabs>${body}</div>`;
    return { html, mount: (main) => {
      const tabs = main.querySelector('.tabs'); const table = main.querySelector('.t-jobs');
      tabs.addEventListener('change', (ev) => { if (ev.target === tabs && ev.detail.value !== tab) { OD.replaceHash(`#/ochrona/${def.path}/${id}${ev.detail.value === 'wpis' ? '' : `?widok=${ev.detail.value}`}`); OD.refresh(); } });
      main.querySelector('[data-x="edit"]')?.addEventListener('click', () => form(type, e));
      if (table) {
        table.rows = jobs.map((j) => ({ id: j.id, job: OD.jobLink(j.run), who: OD.who(j.run.who).name, start: OD.when(j.run.start), status: OD.statusChip(j.run.status) }));
        table.addEventListener('row-click', (ev) => OD.go(`#/ochrona/zadania/${ev.detail.row.id}`, { from: id }));
      }
    } };
  };

  // ----- Add and edit ----------------------------------------------------------------------
  const control = (f, v) => {
    const at = `data-k="${f.key}"`; const lab = f.label + (f.must === 'always' ? ' *' : '');
    if (f.kind === 'text') return `<tf-input ${at} label="${esc(lab)}" value="${esc(v)}"></tf-input>`;
    if (f.kind === 'area') return `<tf-textarea ${at} label="${esc(lab)}" rows="${f.rows}" value="${esc(v)}"></tf-textarea>`;
    if (f.kind === 'select') return `<tf-select ${at} label="${esc(lab)}"><option value="">Wybierz</option>${f.options.map((o) => `<option value="${esc(o)}"${o === v ? ' selected' : ''}>${esc(o)}</option>`).join('')}</tf-select>`;
    if (f.kind === 'person') return `<tf-combobox ${at} label="${esc(lab)}" placeholder="Wpisz imię lub nazwisko" clearable></tf-combobox>`;
    if (f.kind === 'assets') return `<tf-multiselect ${at} label="${esc(lab)}" placeholder="Wyszukaj i zaznacz zasoby"></tf-multiselect>`;
    if (f.kind === 'tags') return `<div><span class="lab">${esc(lab)}</span><tf-tag-input ${at} placeholder="Wpisz i zatwierdź Enterem"></tf-tag-input></div>`;
    if (f.kind === 'day') return `<tf-date-field ${at} label="${esc(lab)}" value="${esc(v)}" max="2026-12-21"></tf-date-field>`;
    if (f.kind === 'moment') return `<div class="w2"><tf-date-field ${at} label="${esc(lab)}" value="${esc((v || '').slice(0, 10))}" max="2026-12-21"></tf-date-field><tf-input class="w-time" label="Godzina" value="${esc((v || '').slice(11, 16))}" placeholder="13:05"></tf-input></div>`;
    return `<tf-segmented ${at} size="md" label="${esc(lab)}" value="${esc(v)}">${f.options.map((o) => `<option value="${o}">${OD.cap(o)}</option>`).join('')}</tf-segmented>`;
  };
  const form = (type, entry = null, preset = {}) => {
    let revision = entry?.rev;
    const def = DEF[type]; const blank = Object.fromEntries(def.fields.map((f) => [f.key, f.kind === 'assets' || f.kind === 'tags' ? [] : '']));
    const draft = structuredClone(entry ? Object.fromEntries(def.fields.map((f) => [f.key, entry[f.key]])) : { ...blank, status: def.start, owner: type === 'brk' ? OD.me().who : '', severity: type === 'brk' ? 'średnia' : '', found: type === 'brk' ? `${OD.isoDay(OD.now())}T${clock(OD.now(), false)}` : '', ...preset });
    let html = ''; const list = def.fields.map((f) => (f.kind === 'status' ? { ...f, options: def.statuses } : f));
    for (let i = 0; i < list.length; i += 1) { if (list[i].half && list[i + 1]?.half) { html += `<div class="w2">${control(list[i], draft[list[i].key])}${control(list[i + 1], draft[list[i + 1].key])}</div>`; i += 1; } else html += control(list[i], draft[list[i].key]); if (list[i].kind === 'status') html += `<tf-textarea class="w-reason" label="Powód: ${def.end}" rows="2"></tf-textarea>`; }
    OD.window({
      title: entry ? def.edit : def.add, subtitle: entry ? entry.id : undefined, icon: def.icon, width: 760, foot: OD.windowFoot(entry ? 'Zapisz zmiany' : def.add), body: `${html}<p class="w-err" role="alert" hidden></p>`,
      mount: (win) => {
        const reason = win.querySelector('.w-reason'); const ending = () => { reason.hidden = !(draft.status === def.end && entry?.status !== def.end); }; ending();
        win.querySelectorAll('[data-k]').forEach((el) => {
          const f = def.fields.find((x) => x.key === el.dataset.k);
          if (f.kind === 'person') { el.options = Object.entries(OD.PEOPLE).map(([id, p]) => ({ value: id, label: p.name, description: p.role })); el.value = person(draft[f.key]); }
          if (f.kind === 'assets') { el.options = Object.values(OD.ASSETS).filter((a) => !a.deleted || draft.assets.includes(a.id)).map((a) => ({ value: a.id, label: a.name, description: `${a.id}, ${a.kind}`, group: a.kind })); el.value = draft.assets; }
          if (f.kind === 'tags') { el.tags = draft[f.key]; }
          el.addEventListener('change', (e) => {
            if (e.target !== el) return;
            if (f.kind === 'tags') draft[f.key] = [...e.detail.tags]; else if (e.detail?.value !== undefined) draft[f.key] = Array.isArray(e.detail.value) ? [...e.detail.value] : e.detail.value || '';
            if (f.kind === 'status') ending();
          });
        });
      },
      action: (act, win) => {
        def.fields.forEach((f) => {
          const el = win.querySelector(`[data-k="${f.key}"]`);
          if (f.kind === 'text' || f.kind === 'area') draft[f.key] = el.value.trim();
          if (f.kind === 'moment') { const t = win.querySelector('.w-time').value.trim(); draft[f.key] = el.value && /^([01]\d|2[0-3]):[0-5]\d$/.test(t) ? `${el.value}T${t}` : ''; }
        });
        const lack = lacking(def, draft); const reason = win.querySelector('.w-reason'); const why = reason.hidden ? '' : reason.value.trim(); const err = win.querySelector('.w-err');
        const late = draft.found && new Date(draft.found).getTime() > OD.now();
        const problem = lack.length ? `${draft.status === def.full ? 'Aktywna czynność wymaga' : 'Uzupełnij'}: ${lack.map((f) => label(f).toLowerCase()).join(', ')}.` : late ? 'Data wykrycia nie może być w przyszłości.' : !reason.hidden && !why ? 'Wpisz powód tej zmiany statusu.' : '';
        if (problem) { err.hidden = false; err.textContent = problem; err.scrollIntoView({ block: 'nearest' }); return; }
        const me = OD.me().who; const at = OD.now(); const w = OD.world()[def.list];
        if (!entry) {
          const id = def.prefix + String(Math.max(0, ...w.map((x) => Number(x.id.slice(def.prefix.length)))) + 1).padStart(3, '0');
          w.unshift({ id, ...draft, rev: 1, log: [{ at, by: me, title: def.created, changes: [], reason: why }] });
          win.close(true); OD.go(`#/ochrona/${def.path}/${id}`, { from: OD.placeName() }); OD.toast(`${def.created}`, id); return;
        }
        if (OD.exercise?.action === 'conflict' && !OD.exercise.concurrent && entry.id === 'NR-2026-003') {
          OD.exercise.concurrent = true;
          const owner = entry.owner === 'wilk' ? 'woj' : 'wilk';
          const change = { field: 'Osoba odpowiedzialna', before: person(entry.owner), after: person(owner) };
          entry.owner = owner;
          entry.rev += 1;
          entry.log.unshift({ at, by: owner, title: 'Przejęto sprawę', changes: [change], reason: 'Przekazanie do dalszego wyjaśnienia.' });
          OD.refresh();
        }
        if (entry.rev !== revision) {
          const latest = entry.log[0];
          err.hidden = false;
          err.innerHTML = `<strong>Inna osoba zmieniła wpis o ${clock(latest.at)}.</strong> Sprawę przejęła osoba ${esc(person(entry.owner))}. W Twoim formularzu widnieje ${esc(person(draft.owner))}. Wybierz, kto ma odpowiadać za sprawę. Pozostałe zmiany zachowasz.
            <tf-button variant="secondary" size="sm" data-owner="theirs">Przyjmij nową osobę</tf-button>
            <tf-button variant="ghost" size="sm" data-owner="mine">Zostaw mój wybór</tf-button>`;
          err.querySelectorAll('[data-owner]').forEach((button) => button.addEventListener('click', () => {
            if (button.dataset.owner === 'theirs') {
              draft.owner = entry.owner;
              win.querySelector('[data-k="owner"]').value = person(draft.owner);
            }
            revision = entry.rev;
            err.textContent = 'Wybór potwierdzony. Zapisz zmiany, aby zakończyć edycję.';
            win.querySelector('[data-action="save"] button')?.focus({ preventScroll: true });
          }));
          err.scrollIntoView({ block: 'nearest' });
          return;
        }
        const changes = def.fields.filter((f) => text(f, entry[f.key]) !== text(f, draft[f.key])).map((f) => ({ field: label(f), before: text(f, entry[f.key]), after: text(f, draft[f.key]) }));
        if (!changes.length) { win.close(true); OD.toast('Bez zmian', 'Wpis pozostał taki sam.', 'info'); return; }
        const title = changes.length === 1 ? `Zmieniono: ${changes[0].field.toLowerCase()}` : `Zmieniono ${count(changes.length, 'pole', 'pola', 'pól')}`;
        Object.assign(entry, draft, { rev: entry.rev + 1 }); entry.log.unshift({ at, by: me, title, changes, reason: why });
        win.close(true); OD.refresh(); OD.toast('Zapisano zmiany', `${title}. Szczegóły są w historii.`);
      },
    });
  };
  OD.entryForm = form; OD.entryDef = DEF; OD.entryText = text; OD.entryLabel = label;
})();
