// ===== File: handplan.js - Wymagania of a project that came from Sprzedaż (PJ.handPlan): requirements, questions and a draft schedule built from the handover =====
// The offer lines become tasks, the stages become milestones and the doubts noted in Sprzedaż become decisions and questions for the
// project manager. The result has the shape P39 reads for WD; the approval of P39 stores the plan (D.putPlan) and P07 shows it.
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, HOL = {}; D.holidays.forEach(h => { HOL[h[0]] = 1; });
  const at = iso => new Date(iso + 'T12:00'), out = d => d.toISOString().slice(0, 10), plus = (iso, n) => { const d = at(iso); d.setDate(d.getDate() + n); return out(d); }, gap = (a, b) => Math.round((at(b) - at(a)) / 864e5);
  const isWork = iso => at(iso).getDay() % 6 !== 0 && !HOL[iso], work = (iso, dir) => { while (!isWork(iso)) iso = plus(iso, dir); return iso; }, back = (iso, n) => { while (n-- > 0) iso = work(plus(iso, -1), -1); return iso; };
  const SKIP = /utrzym|wsparci|serwis|opiek|kierownik/i, SHIP = /licencj|serwer|bramk|sterownik|sprz|czujnik/i, TEACH = /szkole/i, NEAR = [[/szkole/i, TEACH], [/odbi/i, /^Odbiór/], [/bramk|sterownik/i, /Dostawa|Projekt/], [/modbus|bacnet|integr|nadz|łączno|noc/i, /integr|wdroż|konfig/i]];
  PJ.handPlan = function (pid) {
    const h = D.handover(pid), p = D.project(pid); if (!h || !p || !(h.reqs.length || h.lines.length)) return null;
    const from = work(p.start || plus(D.NOW.slice(0, 10), 7), 1), end = h.stages.reduce((m, s) => s.date > m ? s.date : m, p.golive || plus(from, 90)), len = Math.max(20, gap(from, end)), day = k => plus(from, Math.round(len * k)), T = [], key = p.key || 'PR';
    const add = (id, stream, title, a, b, fn, deps, ms, est) => { const s = work(a, 1), e = work(b < s ? s : b, 1); T.push({ id, key: key + '-' + (T.length + 1), stream, title, from: s, to: e, fn, est: est || [Math.round(gap(s, e) * 2 / 4) * 4 + 8, Math.round(gap(s, e) * 3 / 4) * 4 + 16], deps: deps.filter(Boolean), ms: ms || '' }); return id; };
    add('p1', 'Przygotowanie', 'Uzgodnienia z klientem', day(0), day(.05), 'PM', []); add('p2', 'Przygotowanie', 'Projekt techniczny', plus(T[0].to, 1), day(.2), 'Developer', ['p1']);
    const l = h.lines.filter(x => !SKIP.test(x.what)), ship = l.filter(x => SHIP.test(x.what)), teach = l.filter(x => TEACH.test(x.what)), jobs = l.filter(x => ship.indexOf(x) < 0 && teach.indexOf(x) < 0), clean = t => t.replace(/ \(.*\)$/, '');
    ship.forEach((x, i) => add('d' + i, 'Dostawy', 'Dostawa: ' + clean(x.what), plus(T[0].to, 1), day(.2), 'DevOps', ['p1']));
    // a big single line of work is split in two, so the plan shows where the project stands before it is late
    const parts = jobs.length === 1 ? [[clean(jobs[0].what), 'część 1'], [clean(jobs[0].what), 'część 2']] : (jobs.length ? jobs : [{ what: 'Wdrożenie' }]).map(x => [clean(x.what), '']); let last = 'p2';
    parts.forEach((x, i) => { const prev = T.filter(t => t.id === last)[0]; last = add('w' + i, 'Wdrożenie', x[0] + (x[1] ? ', ' + x[1] : ''), plus(prev.to, 1), day(.2 + .55 * (i + 1) / parts.length), 'Developer', [last].concat(i ? [] : ship.map((y, k) => 'd' + k))); });
    (teach.length ? teach : []).forEach((x, i) => { const prev = T.filter(t => t.id === last)[0], hrs = x.qty * 8; add('s' + i, 'Szkolenia', clean(x.what), plus(prev.to, 5), day(.92), 'Designer', [last], '', [hrs, hrs + 16]); });
    const MS = h.stages.slice().sort((a, b) => a.date < b.date ? -1 : 1).map(s => ({ id: pid + '-' + s.id, kind: 'milestone', project: pid, title: s.name, date: s.date, state: 'zaplanowany', stage: s.id }));
    MS.forEach((m, i) => { const e = work(m.date, -1), s = back(e, 2), prev = i ? MS[i - 1].date : '', deps = T.filter(t => t.to < s && t.to > prev && t.stream !== 'Odbiory' && t.id !== 'p1').map(t => t.id).slice(-2); T.push({ id: 'o' + i, key: key + '-' + (T.length + 1), stream: 'Odbiory', title: /^odbiór/i.test(m.title) ? m.title : 'Odbiór: ' + m.title, from: s, to: e, fn: 'PM', est: [12, 24], deps, ms: m.id }); });
    const find = q => { const n = NEAR.filter(x => x[0].test(q))[0], t = n && T.filter(x => n[1].test(x.title)); return t && t.length ? t : T.filter(x => x.stream === 'Wdrożenie').slice(0, 1); };
    const list = h.reqs.map((q, i) => ['W-' + String(i + 1).padStart(3, '0'), 'MUSI', /noc|odbi|szkole/i.test(q[0]) ? 'o' : /łączno/i.test(q[0]) ? 'n' : 'f', q[0], q[1], find(q[0]).map(t => t.key), null, q[2] === 'ok' ? 'przyjęte' : 'do decyzji', q[3] || '']);
    const questions = h.reqs.filter(q => q[2] !== 'ok' && /nie podał|nie mówi|nie wiadomo/.test(q[3] || '')).map((q, i) => ({ id: 'q-' + (i + 1), tag: 'Niejasność', text: q[0] + ': ' + q[3] + '. Jak to ustalamy?', src: q[1], state: 'otwarte' }));
    const isReq = d => /zapytanie|swz|opz|załącznik|zalacznik|ogłoszenie|umowa|oferta|techniczna/i.test(d.name), ext = n => (n.match(/\.(\w+)$/) || [, 'docx'])[1], src = d => ({ id: 'd-' + d.name, name: d.name, type: ext(d.name), meta: d.from + ', ' + D.fmt.date(d.at), found: h.reqs.filter(q => d.name.indexOf(q[1].split(',')[0]) === 0).length });
    const sources = h.docs.filter(isReq).map(src), hours = {}; T.forEach(t => { const k = t.stream + '|' + t.fn; hours[k] = hours[k] || { h: 0, a: t.from, b: t.to }; hours[k].h += t.est[1]; if (t.from < hours[k].a) hours[k].a = t.from; if (t.to > hours[k].b) hours[k].b = t.to; });
    const n = list.length, count = (k, a, b, c) => k + ' ' + PJ.plural(k, a, b, c);
    const R = { model: 'qwen3-coder (lokalny)', started: h.at, done: h.at, approved: null, sources, other: h.docs.filter(d => !isReq(d)).map(src), totals: { req: n, questions: questions.length }, list, questions, change: null, handed: true,
      stages: [['Przygotowanie', 'dokumenty przekazane ze Sprzedaży', count(sources.length, 'plik', 'pliki', 'plików')], ['Ekstrakcja', 'wymagania z cytatem i miejscem w dokumencie', count(n, 'wymaganie', 'wymagania', 'wymagań')], ['Scalanie', 'duplikaty, sprzeczności, pytania', count(questions.length, 'pytanie', 'pytania', 'pytań')], ['Planowanie', 'zadania z pozycji oferty, kamienie z etapów', count(T.length, 'zadanie', 'zadania', 'zadań')], ['Sprawdzenie', 'terminy z umowy i kolejność prac', 'terminy dotrzymane']],
      demand: Object.keys(hours).map(k => k.split('|').concat([Math.max(.1, Math.round(hours[k].h / Math.max(8, gap(hours[k].a, hours[k].b) * 5.7) * 10) / 10)])) };
    return { R, T, ST: ['Przygotowanie', 'Dostawy', 'Wdrożenie', 'Szkolenia', 'Odbiory'].filter(s => T.some(t => t.stream === s)), MS };
  };
  // the approval of a plan: tasks on the board and the schedule P07 reads; returns the keys of the tasks
  PJ.storePlan = function (pid, x, by) {
    x.R.approved = { at: D.NOW, by, baseline: 'Plan v1' };
    D.putPlan(pid, { streams: x.ST.slice(), milestones: x.MS, draft: x.T, req: x.R, tasks: x.T.map(t => [t.id, t.stream, t.title, t.from, t.to, { deps: t.deps.slice(), ms: t.ms, key: t.key, who: null }]) });
    return x.T.map(t => { D.addTask({ key: t.key, project: pid, type: 'task', title: t.title, who: null, proc: 'rozwoj-funkcji', step: 'do-zrobienia', sprint: null, module: t.stream, start: t.from, due: t.to, baseStart: t.from, baseDue: t.to, progress: 0, gantt: t.id }); return t.key; });
  };
})();
