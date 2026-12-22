// ===== File: newtask.js - the ONE "Nowe zadanie" window (PJ.newTask): type -> procedure, project, assignee, sprint, priority, description, ticket relation, attachments =====
// Loaded by pj.js on every screen, so "+ Nowe -> Zadanie", the palette, P05's button and every "Utwórz zadanie" action open the
// same form. The screen that lists tasks listens to PJ.on('created') (d.task) and PJ.on('created-undo').
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;

  // Resumable uploads: SHA-256 first, then 512 KiB chunks with a server offset; pause and resume in the session; an upload
  // interrupted by a reload is remembered (pj.ui) and resumes when the same file is chosen again. Clipboard images paste in.
  // =============================================================================
  var CHUNK = 512 * 1024, upSeq = 0;
  function fakeSha(s) { var h = 2166136261, out = ''; for (var i = 0; i < 64; i++) { h ^= s.charCodeAt(i % s.length) + i; h = Math.imul(h, 16777619) >>> 0; out += (h & 15).toString(16); } return out; }
  function uploader(host, o) {
    var rows = [], timer = 0;
    function store() { if (o.storeKey) PJ.ui.set(o.storeKey, rows.filter(function (r) { return r.phase !== 'done'; }).map(function (r) { return { name: r.name, size: r.size, done: r.done, kind: r.kind }; })); }
    function kindOf(name, type) { return /^image\//.test(type || '') || /\.(png|jpe?g|gif|webp)$/i.test(name) ? 'image' : /^video\//.test(type || '') || /\.(mp4|webm|mov|mkv)$/i.test(name) ? 'video' : 'file'; }
    function add(f) {
      var r = { id: 'u' + (++upSeq), name: f.name, size: Math.max(1, f.size || 1), kind: f.kind || kindOf(f.name, f.type), thumb: f.thumb || null, shot: !!f.shot, done: f.done || 0, hashed: f.phase && f.phase !== 'hashing' ? f.size : 0, phase: f.phase || 'hashing', file: f.file || null };
      if (r.phase === 'done') r.sha = fakeSha(r.name + r.size);
      rows.push(r); paint(r); store(); run(); changed();
      return r;
    }
    function changed() { if (o.onChange) o.onChange(); }
    function run() { if (!timer && rows.some(busy)) timer = setInterval(step, 120); }
    function busy(r) { return r.phase === 'hashing' || r.phase === 'uploading'; }
    function step() {
      var act = rows.filter(busy);
      if (!act.length || !host.isConnected) { if (!host.isConnected) { act.forEach(function (r) { r.phase = 'paused'; }); store(); } clearInterval(timer); timer = 0; return; }
      act.forEach(function (r) {
        if (r.phase === 'hashing') { r.hashed = Math.min(r.size, r.hashed + Math.max(r.size / 5, 1)); if (r.hashed >= r.size) { r.phase = 'uploading'; r.sha = fakeSha(r.name + r.size); paint(r); } else bar(r); return; }
        r.done = Math.min(r.size, r.done + Math.max(r.size / 24, CHUNK));
        if (r.done >= r.size) { r.phase = 'done'; paint(r); store(); changed(); if (o.onDone) o.onDone(r); } else bar(r);
      });
    }
    function pct(r) { return r.phase === 'hashing' ? r.hashed / r.size : r.done / r.size; }
    function text(r) {
      var p = Math.round(pct(r) * 100), bytes = F.bytes(r.done) + ' / ' + F.bytes(r.size);
      return { hashing: 'Sprawdzanie pliku (SHA-256) · ' + p + '%', uploading: 'Przesyłanie · ' + p + '% · ' + bytes + ' · kawałki po 512 KiB', paused: 'Wstrzymane · ' + bytes + ' zapisane na serwerze; wznowisz od tego miejsca',
        interrupted: 'Przerwane w poprzedniej sesji · ' + bytes + ' na serwerze · wybierz ten sam plik, aby wznowić', picking: 'Wybierz plik „' + r.name + '” w oknie systemowym…',
        mismatch: 'To inny plik. Wybierz oryginalny plik „' + r.name + '” (' + F.bytes(r.size) + '), aby wznowić', done: 'Przesłano · ' + F.bytes(r.size) + ' · sha256 ' + (r.sha || '').slice(0, 6) + '…' + (r.sha || '').slice(-4) }[r.phase];
    }
    function bar(r) {
      var el = host.querySelector('[data-up="' + r.id + '"]');
      if (!el) return;
      el.querySelector('.ntk-up-bar > i').style.setProperty('--p', pct(r).toFixed(3));
      el.querySelector('[data-up-text]').textContent = text(r);
    }
    function ico(r) {
      if (r.thumb) return '<img src="' + r.thumb + '" alt="">';
      if (r.shot) return '<span class="ntk-up-shot"><i></i><i></i><i></i></span>';
      return icon(r.kind === 'image' ? 'image' : r.kind === 'video' ? 'play' : 'paperclip');
    }
    function acts(r) {
      var b = function (a, ic, label) { return '<button class="btn btn-ghost btn-sm" type="button" data-up-act="' + a + '">' + icon(ic) + label + '</button>'; };
      if (busy(r)) return b('pause', 'pause', 'Wstrzymaj');
      if (r.phase === 'paused') return b('resume', 'play', 'Wznów') + b('drop', 'x', 'Odrzuć');
      if (r.phase === 'interrupted' || r.phase === 'mismatch' || r.phase === 'picking') return b('pick', 'upload', 'Wybierz ten sam plik') + b('drop', 'x', 'Odrzuć');
      return '<button class="pj-icon-btn is-sm" type="button" data-up-act="remove" aria-label="Usuń załącznik" data-tip="Usuń załącznik">' + icon('x') + '</button>';
    }
    function paint(r) {
      var el = host.querySelector('[data-up="' + r.id + '"]');
      if (!el) { el = doc.createElement('div'); el.className = 'ntk-up'; el.setAttribute('data-up', r.id); host.appendChild(el); }
      el.setAttribute('data-phase', r.phase);
      el.innerHTML = '<span class="ntk-up-ico" data-kind="' + r.kind + '">' + ico(r) + '</span><span class="cell-2"><span class="cell-title">' + esc(r.name) + '</span><span class="cell-sub" data-up-text>' + esc(text(r)) + '</span></span>' +
        '<span class="pj-progress ntk-up-bar' + (r.phase === 'done' ? ' is-ok' : r.phase === 'mismatch' ? ' is-bad' : r.phase === 'paused' || r.phase === 'interrupted' ? ' is-warn' : '') + '"><i style="--p:' + pct(r).toFixed(3) + '"></i></span><span class="ntk-up-acts">' + acts(r) + '</span>';
    }
    var picker = doc.createElement('input');
    picker.type = 'file'; picker.hidden = true; picker.setAttribute('data-up-picker', '');
    host.after(picker);
    var pickFor = null;
    picker.addEventListener('change', function () {
      var f = picker.files && picker.files[0], r = pickFor;
      picker.value = ''; pickFor = null;
      if (!f || !r) return;
      if (f.name !== r.name || f.size !== r.size) { r.phase = 'mismatch'; paint(r); return; }
      r.file = f; r.phase = 'uploading'; paint(r); run();
    });
    host.addEventListener('click', function (e) {
      var b = e.target.closest('[data-up-act]');
      if (!b) return;
      var r = rows.filter(function (x) { return x.id === b.closest('[data-up]').getAttribute('data-up'); })[0];
      if (!r) return;
      var a = b.getAttribute('data-up-act');
      if (a === 'pause') { r.phase = 'paused'; paint(r); store(); changed(); }
      else if (a === 'resume') { r.phase = 'uploading'; paint(r); run(); changed(); }
      else if (a === 'pick') { r.phase = 'picking'; paint(r); pickFor = r; picker.click(); }
      else if (a === 'drop' || a === 'remove') {
        var at = rows.indexOf(r), el = host.querySelector('[data-up="' + r.id + '"]');
        rows.splice(at, 1); el.remove(); store(); changed();
        PJ.toast((a === 'drop' ? 'Odrzucono przesyłanie: ' : 'Usunięto załącznik: ') + r.name, { undo: function () { rows.splice(at, 0, r); paint(r); host.insertBefore(host.querySelector('[data-up="' + r.id + '"]'), host.children[at] || null); store(); changed(); } });
      }
    });
    // uploads interrupted by a reload of this window (stored per screen)
    (o.storeKey ? PJ.ui.get(o.storeKey, []) : []).forEach(function (x) { add({ name: x.name, size: x.size, done: x.done, kind: x.kind, phase: 'interrupted' }); });
    function addFiles(list) {
      Array.prototype.forEach.call(list || [], function (f) {
        var isImg = /^image\//.test(f.type || '');
        add({ name: f.name, size: f.size, type: f.type, file: f, thumb: isImg && window.URL && URL.createObjectURL ? URL.createObjectURL(f) : null });
      });
    }
    // a clipboard image becomes a file named after the moment of pasting
    function pasteImages(items) {
      var n = 0;
      Array.prototype.forEach.call(items || [], function (it) {
        if (it.kind !== 'file' || !/^image\//.test(it.type)) return;
        var src = it.getAsFile();
        if (!src) return;
        var ext = (it.type.split('/')[1] || 'png').replace(/[^a-z0-9]/g, '') || 'png';
        add({ name: 'schowek-' + D.NOW.replace(/[:T]/g, '-') + '-' + (++n) + '.' + ext, size: src.size, type: it.type, file: src, thumb: window.URL && URL.createObjectURL ? URL.createObjectURL(src) : null });
      });
      return n;
    }
    function readClipboard() {
      var cb = navigator.clipboard;
      var fail = function () { PJ.toast('Przeglądarka nie dała dostępu do schowka. Kliknij w okno i naciśnij ' + PJ.kbd('Mod+V') + ', aby wkleić zrzut.', { tone: 'info', icon: 'image' }); };
      if (!cb || !cb.read) { fail(); return; }
      cb.read().then(function (list) {
        var found = 0;
        list.forEach(function (item) {
          var t = item.types.filter(function (x) { return /^image\//.test(x); })[0];
          if (!t) return;
          found++;
          item.getType(t).then(function (blob) { add({ name: 'schowek-' + D.NOW.replace(/[:T]/g, '-') + '.' + (t.split('/')[1] || 'png'), size: blob.size, type: t, thumb: URL.createObjectURL(blob) }); });
        });
        if (!found) PJ.toast('W schowku nie ma obrazu. Zrób zrzut ekranu i spróbuj ponownie.', { tone: 'info', icon: 'image' });
      }).catch(fail);
    }
    return { add: add, addFiles: addFiles, pasteImages: pasteImages, readClipboard: readClipboard, rows: function () { return rows; }, busy: function () { return rows.some(busy); }, stop: function () { clearInterval(timer); timer = 0; } };
  }

  var REL_KINDS = { resolves: 'Rozwiązuje zgłoszenie', related: 'Powiązane', duplicate: 'Duplikat', fs: 'Koniec → początek (FS)', ss: 'Początek → początek (SS)', ff: 'Koniec → koniec (FF)', sf: 'Początek → koniec (SF)' };
  var SEVS = ['krytyczny', 'istotny', 'mało istotny'];
  // affected: released versions and those installed at clients (also candidates on test); target: planned releases
  function versionsOf(pid) {
    var rel = D.releasesOf(pid), prod = pid === 'tentaflow' ? 'tentaflow' : 'nextapp', seen = {};
    var aff = rel.filter(function (r) { return r.state === 'wydane'; }).map(function (r) { return r.v; }).concat(D.installs.filter(function (i) { return i.product === prod; }).map(function (i) { return i.version; }));
    if (!rel.length) return { affected: [], target: [] };
    aff = aff.filter(function (v) { if (seen[v]) return false; seen[v] = 1; return true; }).sort().reverse();
    return { affected: aff, target: rel.filter(function (r) { return r.state !== 'wydane'; }).map(function (r) { return r.v; }).sort().reverse() };
  }

  function openNewTask(preset) {
    preset = preset || {};
    var P = PJ.project(), TASKS = D.tasks;
    // the project of the panel and its subprojects first; any project with the Zadania module can receive the task
    var near = [P.id].concat(P.children), projects = D.projects.filter(function (p) { return p.modules.indexOf('zadania') >= 0; }).sort(function (a, b) { var x = near.indexOf(a.id), y = near.indexOf(b.id); return (x < 0 ? 99 : x) - (y < 0 ? 99 : y); });
    if (preset.project && projects.some(function (p) { return p.id === preset.project; })) projects.unshift(projects.splice(projects.map(function (p) { return p.id; }).indexOf(preset.project), 1)[0]);
    var st = { project: projects[0].id, type: preset.type || null, rels: (preset.rels || []).slice(), affected: (preset.affected || []).slice(), target: (preset.target || []).slice(), mode: 'edit', conf: false };
    function typesHere() { return D.taskTypes.byProjectType[D.project(st.project).type] || ['task']; }
    if (!st.type || typesHere().indexOf(st.type) < 0) st.type = typesHere()[0];
    var people = D.people.filter(function (p) { return p.id !== 'mk' && p.id !== 'kw'; });
    var bodyHtml = '<div class="ntk">' +
      '<div class="ntk-main"><input class="input ntk-title" name="title" autocomplete="off" placeholder="Tytuł: co trzeba zrobić?" aria-label="Tytuł zadania" autofocus>' +
      '<div class="ntk-head"><span class="pj-sec-title">Opis</span><div class="segmented ntk-seg" role="group" aria-label="Opis"><button type="button" data-n-mode="edit" class="active" aria-pressed="true">' + icon('edit') + 'Edytuj</button><button type="button" data-n-mode="preview" aria-pressed="false">' + icon('eye') + 'Podgląd</button></div>' +
      '<span class="ntk-hint">Markdown: **pogrubienie**, *kursywa*, `kod`, listy, [link](https://…)</span></div>' +
      '<textarea class="textarea ntk-desc" name="desc" rows="9" placeholder="Co się dzieje, kroki odtworzenia, oczekiwany wynik" aria-label="Opis w Markdown"></textarea><div class="ntk-preview pj-prose" data-n="preview" hidden></div>' +
      '<div class="ntk-head"><span class="pj-sec-title">Załączniki</span><span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-n="pick">' + icon('upload') + 'Dodaj pliki</button><button class="btn btn-sm" type="button" data-n="paste">' + icon('image') + 'Wklej zrzut</button></div>' +
      '<div class="ntk-drop" data-n="drop">' + icon('upload') + '<span>Przeciągnij pliki tutaj albo wklej zrzut ekranu (<kbd data-kbd="Mod+V">Ctrl+V</kbd>). Duże pliki idą w kawałkach po 512 KiB; przerwane przesyłanie wznowisz.</span></div>' +
      '<input type="file" multiple hidden data-n="file"><div class="ntk-ups" data-n="ups"></div></div>' +
      '<aside class="ntk-side"><div class="pj-sec-title">Typ i procedura</div><div class="ntk-types" role="radiogroup" aria-label="Typ zadania" data-n="types"></div><div class="ntk-proc" data-n="proc"></div>' +
      '<div class="pj-form ntk-form">' +
      '<label>Projekt</label><select class="select" name="project">' + projects.map(function (p) { return '<option value="' + p.id + '">' + esc(p.fullName) + '</option>'; }).join('') + '</select>' +
      '<label data-n-only="bug">Waga</label><select class="select" name="sev" data-n-only="bug">' + SEVS.map(function (s) { return '<option' + (s === (preset.sev || 'istotny') ? ' selected' : '') + '>' + s + '</option>'; }).join('') + '</select>' +
      '<label>Priorytet</label><select class="select" name="prio"><option value="">-</option>' + ['P1', 'P2', 'P3', 'P4'].map(function (p) { return '<option>' + p + '</option>'; }).join('') + '</select><span class="pj-form-hint" data-n="prio-hint"></span>' +
      '<label>Moduł</label><select class="select" name="module"></select>' + '</select>' +
      '<label data-n-sprint>Sprint</label><select class="select" name="sprint" data-n-sprint></select>' +
      '<label>Przypisz</label><select class="select" name="who"><option value="">według reguły kroku</option>' + people.map(function (p) { return '<option value="' + p.id + '">' + esc(p.name) + ' · ' + esc(p.fn) + '</option>'; }).join('') + '</select>' +
      '<span class="pj-form-hint" data-n="who-hint"></span><label>Rodzic / epik</label><select class="select" name="epic"></select></div>' +
      '<div class="pj-sec-title ntk-gap">Wersje</div><div class="ntk-vers"><span>Dotknięte</span><div class="ntk-chips" data-n="affected"></div><span>Docelowe</span><div class="ntk-chips" data-n="target"></div></div>' +
      '<div class="pj-sec-title ntk-gap">Relacje<span class="pj-spacer"></span><button class="pj-link" type="button" data-n="rel-add">' + icon('plus', 'icon-sm') + 'Dodaj</button></div><div data-n="rels"></div>' +
      '<div class="ntk-reladd" data-n="rel-form" hidden><select class="select" data-n="rel-kind">' + Object.keys(REL_KINDS).map(function (k) { return '<option value="' + k + '">' + esc(REL_KINDS[k]) + '</option>'; }).join('') + '</select><select class="select" data-n="rel-target"></select>' +
      '<label class="ntk-lag" data-n="rel-lag" hidden>opóźnienie <input class="input" type="number" value="0" step="1" data-n="rel-lag-v" aria-label="Opóźnienie w dniach"> dni</label><button class="btn btn-sm" type="button" data-n="rel-ok">Dodaj relację</button></div>' +
      '<div class="toggle-row ntk-conf"><span class="toggle" role="switch" aria-checked="false" tabindex="0" data-n="conf"></span>Poufne: tylko funkcje z dostępem poufnym, model lokalny</div></aside></div>';
    var key = D.nextTaskKey(st.project);
    var w = PJ.window({ title: 'Nowe zadanie', icon: 'board', size: 'lg', body: bodyHtml,
      foot: '<span class="ntk-foot">' + icon('hash', 'icon-sm') + 'Klucz po zapisaniu: <b class="pj-key" data-n="key">' + esc(key) + '</b></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn" type="button" data-n="create-show">Utwórz i pokaż</button><button class="btn btn-primary" type="button" data-n="create">' + icon('check') + 'Utwórz</button>',
      onOpen: function (bd) { wire(bd); } });
    function wire(bd) {
      var $ = function (s) { return bd.querySelector(s); };
      bd.querySelector('.window').classList.add('ntk-window');
      var title = $('[name="title"]'), desc = $('[name="desc"]'), prev = $('[data-n="preview"]');
      if (preset.title) title.value = preset.title;
      if (preset.desc) desc.value = preset.desc;
      // a draft with its own uploads (the scene) replaces what an earlier window left
      if (preset.uploads) PJ.ui.set('newTaskUploads', []);
      var ups = uploader($('[data-n="ups"]'), { storeKey: 'newTaskUploads', onChange: syncCreate });
      (preset.uploads || []).forEach(function (u) { ups.add(u); });
      // ----- type -> procedure -----
      function paintTypes() {
        $('[data-n="types"]').innerHTML = typesHere().map(function (t) {
          return '<button type="button" class="ntk-type" role="radio" data-t="' + t + '" data-n-type="' + t + '" aria-checked="' + (t === st.type) + '">' + icon(PJ.typeIcon(t)) + '<span>' + esc(D.typeLabel[t]) + '</span></button>';
        }).join('');
        var p = PJ.procOfType(st.type), pr = $('[data-n="proc"]');
        if (!p) pr.innerHTML = '<div class="ntk-proc-head">' + icon('layers') + '<b>Bez procedury</b></div><div class="ntk-proc-note">Epik grupuje zadania; jego postęp liczy się z ich kroków.</div>';
        else pr.innerHTML = '<div class="ntk-proc-head">' + icon('workflow') + '<b>' + esc(p.name) + '</b><span class="pj-label">' + p.version + '</span>' + (p.mandatory ? '<span class="st conf" data-tip="Procedurę obowiązkową zmienia tylko właściciel procesów">' + icon('lock') + 'obowiązkowa</span>' : '') +
          '<span class="pj-spacer"></span><button class="pj-link" type="button" data-n="diagram">Diagram</button></div>' +
          '<div class="ntk-steps">' + p.steps.map(function (s, i) { return '<span class="ntk-step' + (i === 0 ? ' is-start' : '') + '">' + esc(s.label) + '</span>'; }).join(icon('chevron-r', 'icon-sm')) + '</div>' +
          '<div class="ntk-proc-note">Typ „' + esc(D.typeLabel[st.type]) + '” uruchamia tę procedurę z ustawień projektu ' + esc(D.project(st.project).name) + '; zadanie zacznie w kroku „' + esc(p.steps[0].label) + '”. <a class="pj-link" href="p04-ustawienia.html?scene=procedury' + (st.project === 'nextapp' ? '' : '&projekt=' + st.project) + '">Ustawienia → Procedury</a>' +
          (st.type === 'client' ? '<br>Zgłoszenie klienta rejestruje Koordynator zgłoszeń z kanału (e-mail, telefon, monitoring): <a class="pj-link" href="p15-sla.html?scene=nowe">Zarejestruj w pulpicie SLA</a>.' : '') + '</div>';
        bd.querySelectorAll('[data-n-only]').forEach(function (n) { n.hidden = n.getAttribute('data-n-only') !== st.type; });
        if (st.type === 'security') setConf(true);
        paintWhoHint();
        paintPrioHint();
      }
      $('[data-n="types"]').addEventListener('click', function (e) { var b = e.target.closest('[data-n-type]'); if (!b) return; st.type = b.getAttribute('data-n-type'); paintTypes(); });
      $('[data-n="proc"]').addEventListener('click', function (e) { if (e.target.closest('[data-n="diagram"]')) { var p = PJ.procOfType(st.type); PJ.procDiagram(p.id, p.steps[0].id); } });
      var projSel = $('[name="project"]');
      // an empty assignee is filled by the rule of the first step of the procedure (suggested people: the least loaded first)
      function paintWhoHint() {
        var p = PJ.procOfType(st.type), h = $('[data-n="who-hint"]');
        if (!h) return;
        if (!p) { h.textContent = 'Epik nie ma kroków, więc nie ma kogo przypisać.'; return; }
        var r = PJ.stepRule(p.id, p.steps[0].id, st.project);
        h.textContent = 'Bez wyboru: krok „' + p.steps[0].label + '” - ' + r.text + (r.people.length ? ' (najpierw ' + r.people[0].name + ')' : ' (w projekcie nikt nie ma funkcji ' + r.fn + ')') + '.';
      }
      // module, sprint and epic follow the project the task is created in
      function optionsHtml(list, sel) { return '<option value="">-</option>' + list.map(function (m) { var v = Array.isArray(m) ? m[0] : m, l = Array.isArray(m) ? m[1] : m; return '<option value="' + esc(v) + '"' + (v === sel ? ' selected' : '') + '>' + esc(l) + '</option>'; }).join(''); }
      function paintProject() {
        var pr = D.project(st.project), mine = D.tasksOf(st.project, true), sp = $('[name="sprint"]'), names = pr.sprint ? [pr.sprint.name, D.project(st.project).nextSprint ? D.project(st.project).nextSprint.name : null, 'Backlog'].filter(Boolean) : [];
        bd.querySelectorAll('[data-n-sprint]').forEach(function (n) { n.hidden = !pr.sprint; });
        sp.innerHTML = names.map(function (s) { return '<option' + (s === (preset.sprint || 'Backlog') ? ' selected' : '') + '>' + esc(s) + '</option>'; }).join('');
        var mods = st.project === 'nextapp' ? D.productModules : Object.keys(mine.reduce(function (m, t) { if (t.module) m[t.module] = 1; return m; }, {}));
        $('[name="module"]').innerHTML = optionsHtml(mods, preset.module);
        $('[name="epic"]').innerHTML = optionsHtml(mine.filter(function (t) { return t.type === 'epic'; }).map(function (t) { return [t.key, t.key + ' · ' + t.title]; }));
      }
      if (projSel)       projSel.addEventListener('change', function () { st.project = projSel.value; vers = versionsOf(st.project); st.affected = []; st.target = []; paintVers(); if (typesHere().indexOf(st.type) < 0) st.type = typesHere()[0]; key = D.nextTaskKey(st.project); $('[data-n="key"]').textContent = key; paintTypes(); paintProject(); });
      // ----- markdown edit / preview -----
      bd.querySelector('.ntk-seg').addEventListener('click', function (e) {
        var b = e.target.closest('[data-n-mode]');
        if (!b) return;
        st.mode = b.getAttribute('data-n-mode');
        bd.querySelectorAll('[data-n-mode]').forEach(function (x) { var on = x === b; x.classList.toggle('active', on); x.setAttribute('aria-pressed', String(on)); });
        desc.hidden = st.mode === 'preview'; prev.hidden = st.mode !== 'preview';
        prev.innerHTML = PJ.md(desc.value) || '<p class="pj-muted">Opis jest pusty.</p>';
      });
      // ----- versions -----
      var vers = versionsOf(st.project);
      function paintVers() {
        [['affected', vers.affected], ['target', vers.target]].forEach(function (x) {
          $('[data-n="' + x[0] + '"]').innerHTML = x[1].length ? x[1].map(function (v) { var on = st[x[0]].indexOf(v) >= 0; return '<button type="button" class="ntk-chip" data-n-ver="' + x[0] + ':' + v + '" aria-pressed="' + on + '">' + (on ? icon('check', 'icon-sm') : '') + esc(v) + '</button>'; }).join('') : '<span class="pj-muted">projekt nie ma wydań</span>';
        });
      }
      bd.querySelector('.ntk-vers').addEventListener('click', function (e) {
        var b = e.target.closest('[data-n-ver]');
        if (!b) return;
        var pr = b.getAttribute('data-n-ver').split(':'), list = st[pr[0]], at = list.indexOf(pr[1]);
        if (at >= 0) list.splice(at, 1); else list.push(pr[1]);
        paintVers();
      });
      // ----- relations (a resolved client ticket gives the bug its priority) -----
      function relTargets(kind) {
        if (kind === 'resolves') return D.tickets.map(function (t) { return [t.key, t.key + ' · ' + t.p + ' · ' + t.title]; });
        return D.tasksOf(st.project, true).filter(function (t) { return !t.__gone && t.type !== 'epic'; }).map(function (t) { return [t.key, t.key + ' · ' + t.title]; });
      }
      function paintRels() {
        $('[data-n="rels"]').innerHTML = st.rels.length ? st.rels.map(function (r, i) {
          var tk = r.kind === 'resolves' ? D.ticket(r.target) : D.task(r.target);
          return '<div class="ntk-rel">' + icon(r.kind === 'resolves' ? 'briefcase' : 'link') + '<span class="cell-2"><span class="cell-title"><span class="pj-key">' + esc(r.target) + '</span> ' + esc(tk ? tk.title : '') + '</span><span class="cell-sub">' + esc(REL_KINDS[r.kind]) + (r.lag ? ' · opóźnienie ' + r.lag + ' dni' : '') + (r.kind === 'resolves' && tk ? ' · ' + tk.p + ' · ' + esc(D.client(tk.client).short) : '') + '</span></span>' +
            '<button class="pj-icon-btn is-sm" type="button" data-n-unrel="' + i + '" aria-label="Usuń powiązanie" data-tip="Usuń powiązanie">' + icon('x') + '</button></div>';
        }).join('') : '<div class="ntk-empty">Brak relacji. Błąd, który rozwiązuje zgłoszenie klienta, dziedziczy jego priorytet.</div>';
        paintPrioHint();
      }
      function paintRelTargets() {
        var k = $('[data-n="rel-kind"]').value;
        $('[data-n="rel-target"]').innerHTML = relTargets(k).map(function (x) { return '<option value="' + x[0] + '">' + esc(x[1]) + '</option>'; }).join('');
        $('[data-n="rel-lag"]').hidden = ['fs', 'ss', 'ff', 'sf'].indexOf(k) < 0;
      }
      $('[data-n="rel-add"]').addEventListener('click', function () { var f = $('[data-n="rel-form"]'); f.hidden = !f.hidden; if (!f.hidden) paintRelTargets(); });
      $('[data-n="rel-kind"]').addEventListener('change', paintRelTargets);
      $('[data-n="rel-ok"]').addEventListener('click', function () {
        var k = $('[data-n="rel-kind"]').value, t = $('[data-n="rel-target"]').value, lag = +$('[data-n="rel-lag-v"]').value || 0;
        if (!t) return;
        if (st.rels.some(function (r) { return r.kind === k && r.target === t; })) { PJ.toast('Ta relacja już jest', { tone: 'info' }); return; }
        st.rels.push({ kind: k, target: t, lag: ['fs', 'ss', 'ff', 'sf'].indexOf(k) >= 0 ? lag : 0 });
        $('[data-n="rel-form"]').hidden = true;
        paintRels();
      });
      $('[data-n="rels"]').addEventListener('click', function (e) { var b = e.target.closest('[data-n-unrel]'); if (!b) return; st.rels.splice(+b.getAttribute('data-n-unrel'), 1); paintRels(); });
      function paintPrioHint() {
        var tk = st.rels.filter(function (r) { return r.kind === 'resolves'; }).map(function (r) { return D.ticket(r.target); }).filter(Boolean);
        var hint = $('[data-n="prio-hint"]'), sel = $('[name="prio"]');
        if (tk.length && st.type === 'bug') {
          var best = tk.map(function (t) { return t.p; }).sort()[0];
          sel.value = best; sel.disabled = true;
          hint.textContent = 'Priorytet ' + best + ' z ' + tk.filter(function (t) { return t.p === best; }).map(function (t) { return t.key; }).join(', ') + ': błąd dziedziczy najwyższy priorytet powiązanych zgłoszeń.';
        } else { sel.disabled = false; hint.textContent = st.type === 'bug' ? 'Waga opisuje skutek błędu; priorytet przyjdzie ze zgłoszeń klientów.' : ''; }
      }
      // ----- confidential -----
      var conf = $('[data-n="conf"]');
      function setConf(on) { st.conf = on; conf.classList.toggle('on', on); conf.setAttribute('aria-checked', String(on)); }
      conf.addEventListener('click', function () { if (st.type === 'security' && st.conf) { PJ.toast('Zadanie bezpieczeństwa jest zawsze poufne', { tone: 'info', icon: 'lock' }); return; } setConf(!st.conf); });
      // ----- media: files, drop, clipboard -----
      var fileIn = $('[data-n="file"]'), drop = $('[data-n="drop"]');
      $('[data-n="pick"]').addEventListener('click', function () { drop.classList.add('is-picking'); drop.querySelector('span').textContent = 'Wybierz pliki w oknie systemowym…'; fileIn.click(); });
      fileIn.addEventListener('change', function () { ups.addFiles(fileIn.files); fileIn.value = ''; drop.classList.remove('is-picking'); drop.querySelector('span').textContent = 'Przeciągnij kolejne pliki albo wklej zrzut ekranu.'; });
      $('[data-n="paste"]').addEventListener('click', function () { ups.readClipboard(); });
      bd.addEventListener('paste', function (e) { if (ups.pasteImages(e.clipboardData && e.clipboardData.items)) e.preventDefault(); });
      ['dragenter', 'dragover'].forEach(function (ev) { drop.addEventListener(ev, function (e) { e.preventDefault(); drop.classList.add('is-over'); }); });
      drop.addEventListener('dragleave', function () { drop.classList.remove('is-over'); });
      drop.addEventListener('drop', function (e) { e.preventDefault(); drop.classList.remove('is-over'); ups.addFiles(e.dataTransfer.files); });
      // ----- create -----
      function syncCreate() {
        // the uploader reports uploads restored from an earlier window while it is still being created
        if (!ups) return;
        bd.querySelectorAll('[data-n="create"], [data-n="create-show"]').forEach(function (b) {
          if (ups.busy()) { b.setAttribute('aria-disabled', 'true'); b.setAttribute('data-tip', 'Trwa przesyłanie załączników: poczekaj albo je wstrzymaj'); }
          else { b.removeAttribute('aria-disabled'); b.removeAttribute('data-tip'); }
        });
      }
      function create(show) {
        var t = title.value.trim();
        if (!t) { title.focus(); title.classList.add('is-err'); PJ.toast('Wpisz tytuł zadania', { tone: 'warn' }); return; }
        if (ups.busy()) return;
        var p = PJ.procOfType(st.type), f = function (n) { var el = $('[name="' + n + '"]'); return el && !el.closest('[hidden]') && !el.hidden ? el.value : ''; };
        var done = ups.rows().filter(function (r) { return r.phase === 'done'; }), pending = ups.rows().filter(function (r) { return r.phase !== 'done'; });
        var n = D.addTask({ key: key, project: st.project, createdBy: D.me, __new: true, type: st.type, title: t, desc: desc.value, proc: p ? p.id : null, step: p ? p.steps[0].id : null, sprint: f('sprint') || null, who: f('who') || (p && PJ.stepRule(p.id, p.steps[0].id, st.project).people[0] || {}).id || null, module: f('module'),
          sev: st.type === 'bug' ? f('sev') : null, prio: f('prio') || $('[name="prio"]').value || null, epic: f('epic') || null, affected: st.affected.slice(), fixIn: st.target.slice(), rels: st.rels.slice(), conf: st.conf,
          resolves: st.rels.filter(function (r) { return r.kind === 'resolves'; }).map(function (r) { return r.target; }), attachments: done.length, files: done.map(function (r) { return { id: 'a-' + key + '-' + r.id, name: r.name, kind: r.kind, size: r.size, by: D.me, at: D.NOW }; }), created: D.NOW });
        if (!n.resolves.length) delete n.resolves;
        ups.stop();
        PJ.ui.set('newTaskUploads', []);
        w.close();
        // the screen that shows tasks adds the row itself (PJ.on 'created': d.task); every screen gets the toast with the way to the card
        var d = { kind: 'task', key: n.key, title: t, project: n.project, task: n, show: !!show };
        PJ.emit('created', d);
        PJ.toast('Utworzono ' + n.key + ': ' + t + (p ? ' · procedura ' + p.name + ' ' + p.version : '') + (done.length ? ' · ' + done.length + ' ' + PJ.plural(done.length, 'załącznik', 'załączniki', 'załączników') : '') + (pending.length ? ' · ' + pending.length + ' niedokończone przesyłanie zostaje do wznowienia w zadaniu' : ''),
          { action: { label: 'Otwórz zadanie', run: function () { location.href = 'p06-zadanie.html?zadanie=' + n.key; } }, undo: function () { D.removeTask(n.key); PJ.emit('created-undo', d); } });
      }
      $('[data-n="create"]').addEventListener('click', function (e) { if (e.currentTarget.getAttribute('aria-disabled') !== 'true') create(false); });
      $('[data-n="create-show"]').addEventListener('click', function (e) { if (e.currentTarget.getAttribute('aria-disabled') !== 'true') create(true); });
      title.addEventListener('input', function () { title.classList.remove('is-err'); });
      bd.querySelector('.window-close').addEventListener('click', function () { ups.stop(); });
      paintTypes(); paintVers(); paintRels(); paintProject(); syncCreate();
    }
    return w;
  }

  PJ.newTask = openNewTask;
  PJ.newTask.REL_KINDS = REL_KINDS;
})();
