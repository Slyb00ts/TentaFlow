// =============================================================================
// File: events.js - Zdarzenia: conversation -> questions -> calls -> attempts as
// one expandable table, coupled with the time axis and the inspector.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, ic, count, fmtDur, clock } = OD;
  const DAY = 86400000;
  const phone = () => window.innerWidth <= 720;
  const ui = () => OD.ui.ev;

  // ----- One node list for the tree, the axis and the inspector ----------------
  let nodes = {}; let groups = [];
  const add = (id, type, ref, parent) => { const node = { id, type, ref, parent, kids: [], run: type === 'group' ? null : ref.run || ref }; nodes[id] = node; parent?.kids.push(node); return node; };
  const addCall = (call, parent) => {
    const node = add(call.id, 'call', call, parent);
    (call.kids || []).forEach((kid) => addCall(kid, node));
    if ((call.attempts || []).length > 1) call.attempts.forEach((a) => add(a.id, 'attempt', a, node));
  };
  const addRun = (run, parent) => { const node = add(run.id, 'run', run, parent); run.calls.forEach((call) => addCall(call, node)); return node; };
  OD.buildNodes = () => {
    nodes = {};
    groups = [];
    const batches = new Map();
    for (const run of OD.RUNS) {
      if (run.conv || run.expired) continue;
      if (!run.batch) {
        groups.push({ node: addRun(run, null), at: run.start, origin: run.origin });
        continue;
      }
      // Only a shared source transaction can group independent classification jobs.
      if (!batches.has(run.batch)) batches.set(run.batch, {
        id: run.batch, asset: run.sourceAsset, v: run.sourceVersion, batch: true, runs: [],
        who: run.who, where: run.where, origin: run.origin, start: run.start, last: run.start,
      });
      const group = batches.get(run.batch);
      group.runs.push(run);
      group.start = Math.min(group.start, run.start);
      group.last = Math.max(group.last, run.start);
    }
    for (const group of [...OD.CONVERSATIONS, ...batches.values()]) {
      if (!group.runs.length) continue;
      const node = add(group.id, 'group', group, null);
      group.runs.forEach((run) => addRun(run, node));
      groups.push({ node, at: group.last, origin: group.origin });
    }
    groups.sort((a, b) => b.at - a.at);
  };
  OD.buildNodes();
  const chain = (node) => { const out = []; for (let n = node; n; n = n.parent) out.unshift(n); return out; };
  // A single attempt has no row of its own: its call stands for it.
  OD.eventNode = (id) => nodes[id] || nodes[OD.attempts[id]?.call.id] || null;
  OD.selectedRun = () => nodes[ui().sel]?.run || null;

  // ----- Words: what a row says, and what an outsider may read ------------------
  const whoOf = (node) => (node.type === 'group' ? node.ref.who : node.run.who);
  const mayRead = (node) => (node.type !== 'group' && !node.run.conv) || whoOf(node) === OD.me().who;
  const LOCKED = 'Treść widoczna tylko dla właściciela rozmowy';
  const KIND = { agent: ['Agent', 'bot'], model: ['Wywołanie modelu', 'brain'], tool: ['Narzędzie', 'zap'], search: ['Wyszukiwanie', 'search'], data: ['Operacja na danych', 'database'] };
  const nameOf = (node) => {
    const r = node.ref;
    if (node.type === 'group' && r.batch) return `Import plików · ${OD.assetVisible(r.asset) ? OD.ASSETS[r.asset].name : r.asset}`;
    if (node.type === 'group') return mayRead(node) ? r.title : `Czat z ${clock(r.start, false)}`;
    if (node.type === 'run') return r.conv ? (mayRead(node) ? r.ask : r.type) : OD.runTitle(r);
    if (node.type === 'attempt') return `Próba ${r.no}`;
    return mayRead(node) ? r.name : r.safe || r.name;
  };
  const shortName = (node) => (node.type === 'run' && node.ref.conv ? `Pytanie ${node.ref.no}` : nameOf(node));
  const iconOf = (node) => (node.ref.batch ? (node.type === 'group' ? 'folder' : 'file') : node.type === 'group' ? OD.ORIGINS[node.ref.origin].icon : node.type === 'run' ? (node.ref.conv ? 'question' : OD.ORIGINS[node.ref.origin].icon) : node.type === 'call' ? KIND[node.ref.kind][1] : '');
  const statusOf = (node) => (node.type === 'group' ? ['live', 'unknown', 'err'].find((s) => node.ref.runs.some((r) => r.status === s)) || 'ok' : node.ref.status);
  const startOf = (node) => (node.type === 'group' || node.type === 'run' ? node.ref.start : node.run.start + node.ref.t);
  const durOf = (node) => (node.type === 'run' ? node.ref.dur : node.type === 'group' ? null : node.ref.d);
  const readsOf = (call) => { const seen = new Map(); [...(call.reads || []), ...(call.attempts || []).flatMap((a) => a.inputs)].forEach((i) => seen.set(OD.inputLabel(i), i)); return [...seen.values()]; };
  const modelTag = (key) => `<span class="mtag">${esc(OD.modelLabel(key))}</span>`;
  const dataTag = (i) => `<span class="dtag" title="${esc(OD.inputLabel(i))}">${ic(i.asset ? OD.ASSETS[i.asset].icon : 'file')}<span>${esc(i.asset ? OD.ASSETS[i.asset].name : i.once)}</span>${i.asset ? `<b>wersja ${esc(i.v)}</b>` : ''}</span>`;

  const recovered = (run) => run.status === 'ok' && run.allAttempts.some((a) => a.no > 1 && a.status === 'ok');
  const questionOutcome = (run) => recovered(run) ? 'sukces po ponowieniu' : OD.STATUS[run.status][0].toLowerCase();
  const groupKind = (group) => group.batch ? 'Import plików' : 'Rozmowa';
  const groupCount = (group) => group.batch ? count(group.runs.length, 'analiza', 'analizy', 'analiz')
    : count(group.runs.length, 'pytanie', 'pytania', 'pytań');
  const secondLine = (node) => {
    const r = node.ref;
    if (node.type === 'group') {
      if (r.batch) return `${groupCount(r)} · ${esc(OD.who(r.who).name)} · wersja zbioru ${esc(r.v)}`;
      const flags = r.runs.filter((run) => recovered(run) || run.status !== 'ok');
      const info = flags.slice(0, 2).map((run) => `<span class="case-${run.status}">Pyt. ${run.no} · ${questionOutcome(run)}</span>`);
      const last = r.runs.length > 1 ? ` · ostatnie o ${clock(r.last, false)}` : '';
      return `${groupCount(r)}${last} · ${esc(OD.who(r.who).name)} · ${esc(r.where)}${flags.length ? `<span class="ev-flags">${info.join('')}${flags.length > 2 ? `<span>+${flags.length - 2}</span>` : ''}</span>` : ''}`;
    }
    if (node.type === 'run') {
      if (r.classifier) {
        const input = OD.runInputs(r)[0];
        const ref = input?.files[0];
        if (ref) {
          const note = esc(r.calls[0].out || 'Brak rozstrzygnięcia');
          return `${esc(ref.id)} · ${ref.personal === 'brak' ? `<span class="case-unknown">Do sprawdzenia</span> · ${note}` : note}`;
        }
      }
      const parts = [`${count(r.allCalls.length, 'wywołanie', 'wywołania', 'wywołań')}`];
      const again = r.allAttempts.filter((a) => a.no > 1).length;
      if (again) parts.push(`<b class="${recovered(r) ? 'case-ok' : 'again'}">${recovered(r) ? 'sukces po ponowieniu' : count(again, 'ponowienie', 'ponowienia', 'ponowień')}</b>`);
      return `${esc(r.conv ? r.type : `${OD.who(r.who).name} · ${r.where}`)} · ${parts.join(' · ')}`;
    }
    if (node.type === 'attempt') return r.why ? esc(r.why) : r.error ? esc(r.error) : 'Pierwsze podejście';
    const text = r.status !== 'ok' && r.attempts?.length === 1 && r.attempts[0].error ? r.attempts[0].error : r.status === 'err' && r.error && mayRead(node) ? r.error : mayRead(node) ? r.sub : KIND[r.kind][0];
    return `${r.orphan ? '<b class="orphan">Brak rodzica.</b> ' : ''}${esc(text)}`;
  };

  // ----- Filter ------------------------------------------------------------------
  const norm = (s) => String(s).toLowerCase().replaceAll('ł', 'l').normalize('NFD').replace(/[̀-ͯ]/g, '');
  const modelText = (key) => { const m = OD.MODELS[key]; return `${m.name} ${m.ver} ${m.id}`; };
  const plain = (s) => s.replaceAll('\u00a0', ' ');
  const inputWords = (input) => {
    const docs = (input.files || []).map((ref) => {
      const file = OD.inputDocument(input, ref);
      return `${ref.id} ${file ? file.name : ''}`;
    });
    return `${plain(OD.inputLabel(input))} ${input.asset || ''} ${docs.join(' ')}`;
  };
  const attemptText = (a) => `${a.id} próba ${a.no} ${OD.attemptModels(a).map(modelText).join(' ')} ${a.inputs.map(inputWords).join(' ')} ${a.error || ''} ${a.why || ''} ${a.node}`;
  const ownText = (node) => {
    const r = node.ref; const base = `${r.id} ${nameOf(node)}`;
    if (node.type === 'group') return `${base} ${OD.who(r.who).name} ${r.where}`;
    if (node.type === 'run') return `${base} ${r.type} ${r.where} ${OD.who(r.who).name}`;
    if (node.type === 'attempt') return attemptText(r);
    return `${base} ${mayRead(node) ? `${r.sub || ''} ${r.error || ''}` : ''} ${(r.reads || []).map(inputWords).join(' ')} ${r.attempts?.length === 1 ? attemptText(r.attempts[0]) : ''}`;
  };
  const ONLY = {
    err: (n) => n.type !== 'group' && !n.kids.length && n.ref.status === 'err',
    retry: (n) => n.type === 'attempt' && n.ref.no > 1,
    unknown: (n) => (n.type === 'call' && (n.ref.status === 'unknown' || n.ref.orphan)),
  };
  const words = () => norm(ui().q).split(/\s+/).filter(Boolean);
  const filtering = () => words().length > 0 || Boolean(ui().only);
  const isHit = (node) => {
    const list = words(); const only = ui().only;
    if (only && !ONLY[only](node)) return false;
    if (!list.length) return true;
    const own = norm(ownText(node)); const around = chain(node).map((n) => norm(ownText(n))).join(' ');
    return list.every((w) => around.includes(w)) && (Boolean(only) || list.some((w) => own.includes(w)));
  };
  const groupShown = (g) => {
    const f = ui(); const owner = whoOf(g.node);
    const from = f.range === 'today' ? new Date(OD.START).setHours(0, 0, 0, 0) : OD.START - (f.range === '7d' ? 7 : 30) * DAY;
    return (OD.me().events === 'all' || owner === OD.me().who) && f.origins.has(g.origin) && (!f.who || owner === f.who) && g.at >= from;
  };
  let state = null; // { groups, hits: Set, holds: Set }, rebuilt on every filter change
  const compute = () => {
    const shown = groups.filter(groupShown); const hits = []; const holds = new Set();
    if (filtering()) {
      const walk = (node) => { if (isHit(node)) { hits.push(node.id); chain(node).slice(0, -1).forEach((n) => holds.add(n.id)); } node.kids.forEach(walk); };
      shown.forEach((g) => walk(g.node));
    }
    state = { hits, hitSet: new Set(hits), holds, groups: filtering() ? shown.filter((g) => holds.has(g.node.id) || hits.includes(g.node.id)) : shown };
  };
  const applyFilter = () => {
    const f = ui(); f.showAll.clear();
    compute();
    if (filtering()) {
      f.fopen = new Set(state.holds);
      if (state.hits.length && !state.hitSet.has(f.sel)) f.sel = state.hits[0];
    } else {
      f.fopen = null;
      chain(nodes[f.sel]).slice(0, -1).forEach((n) => f.open.add(n.id));
    }
    f.at = phone() && filtering() && state.hits.length ? nodes[f.sel].parent?.id || null : null;
    const root = chain(nodes[f.sel])[0].id;
    if (state.groups.length && !state.groups.some((g) => g.node.id === root)) { f.sel = state.groups[0].node.id; }
  };
  const openSet = () => ui().fopen || ui().open;

  // Called when the viewpoint changes: a selection the person may not see moves on.
  OD.fixEvents = () => {
    const f = ui();
    Object.assign(f, { q: '', only: '', who: '', range: '30d', at: null, fopen: null, origins: new Set(Object.keys(OD.ORIGINS)) });
    compute();
    const root = chain(nodes[f.sel])[0].id;
    if (!state.groups.some((g) => g.node.id === root)) {
      const first = state.groups[0].node; const target = first.kids.find((k) => k.type === 'run') || first;
      f.sel = target.id; f.open.add(first.id); f.open.add(target.id);
    }
    if (OD.route.parts[0] === 'zdarzenia') OD.replaceHash('#/zdarzenia');
  };

  // ----- Rows ----------------------------------------------------------------------
  const kidsShown = (node) => {
    if (!filtering() || state.hitSet.has(node.id) || ui().showAll.has(node.id)) return { kids: node.kids, hidden: 0 };
    const kids = node.kids.filter((k) => state.hitSet.has(k.id) || state.holds.has(k.id));
    return { kids, hidden: node.kids.length - kids.length };
  };
  const visibleRows = () => {
    const rows = []; const open = openSet();
    const walk = (node, depth, lines, last) => {
      const isOpen = node.kids.length > 0 && open.has(node.id);
      rows.push({ node, depth, lines, last, isOpen });
      if (!isOpen) return;
      const { kids, hidden } = kidsShown(node); const below = [...lines, !last];
      kids.forEach((kid, i) => walk(kid, depth + 1, below, i === kids.length - 1 && !hidden));
      if (hidden) rows.push({ more: node, hidden, depth: depth + 1, lines: below, last: true });
    };
    state.groups.forEach((g, i) => {
      const day = OD.isoDay(g.at);
      if (!i || OD.isoDay(state.groups[i - 1].at) !== day) rows.push({ day: g.at });
      walk(g.node, 0, [], true);
    });
    return rows;
  };
  // Guide columns: which halves are drawn, and which of them lead to the selection.
  const guides = (row, path) => {
    let out = '';
    const own = row.more ? null : chain(row.node);
    const up = row.more ? chain(row.more) : own.slice(0, -1);
    for (let i = 0; i < row.depth; i += 1) {
      const isOwn = i === row.depth - 1;
      const line = isOwn || row.lines[i + 1];
      const target = path[i] === up[i] ? path[i + 1] : null;
      let on = '';
      if (target) {
        const branch = isOwn ? (row.more ? null : row.node) : own ? own[i + 1] : up[i + 1];
        const order = up[i].kids; const mine = branch ? order.indexOf(branch) : order.length;
        const goal = order.indexOf(target);
        if (mine < goal) on = ' T B'; else if (mine === goal && isOwn) on = ' T H';
      }
      out += `<i class="g${line ? ` t${isOwn ? ' h' : ''}${isOwn && row.last ? '' : ' b'}` : ''}${on}"></i>`;
    }
    return out;
  };
  const mark = (text) => {
    const list = words(); const flat = norm(text);
    if (!list.length || flat.length !== text.length) return esc(text);
    const on = new Array(text.length).fill(false);
    list.forEach((w) => { for (let p = flat.indexOf(w); p >= 0; p = flat.indexOf(w, p + 1)) on.fill(true, p, p + w.length); });
    let out = ''; let open = false;
    [...text].forEach((c, i) => { if (on[i] !== open) { out += on[i] ? '<mark>' : '</mark>'; open = on[i]; } out += esc(c); });
    return open ? `${out}</mark>` : out;
  };
  const tile = (node) => {
    if (node.type === 'attempt') return `<span class="no ${node.ref.status}">${node.ref.no}</span>`;
    const tone = node.type === 'call' ? node.ref.kind : node.type === 'run' && node.ref.conv ? 'ask' : `o-${(node.type === 'group' ? node.ref : node.run).origin}`;
    return `<span class="tile k-${tone}">${ic(iconOf(node))}</span>`;
  };
  const STATUS_ROW = { ok: ['check', 'Gotowe'], err: ['x', 'Błąd'], unknown: ['question', 'Nieznany'], live: ['clock', 'W toku'] };
  const outcome = (node) => {
    if (node.type === 'group') {
      const runs = node.ref.runs;
      const done = runs.filter((r) => r.status === 'ok').length;
      if (runs.length === done) return `<span class="st ok">${ic('check')}Gotowe</span>`;
      return `<span class="st" title="Zadania zakończone powodzeniem">${done} z ${runs.length} OK</span>`;
    }
    const s = node.ref.status; return `<span class="st ${s}">${ic(STATUS_ROW[s][0])}${STATUS_ROW[s][1]}</span>`;
  };
  const span = (node) => {
    if (node.type === 'group' || node.type === 'run') return '';
    const total = node.run.dur || OD.now() - node.run.start; const left = Math.min(98, (node.ref.t / total) * 100); const d = node.ref.d;
    const width = d === null ? 0 : Math.max(2, Math.min(100 - left, (d / total) * 100));
    const kind = node.ref.status === 'err' && !node.kids.length ? 'err' : node.type === 'attempt' ? 'model' : node.ref.kind;
    return `<span class="span" aria-hidden="true"><i class="b-${kind}${d === null ? ' open' : ''}" style="left:${left.toFixed(2)}%;${d === null ? '' : `width:${width.toFixed(2)}%`}"></i></span>`;
  };
  const tags = (node, expanded) => {
    if (node.type === 'attempt') return modelTag(node.ref.model);
    if (node.type !== 'call') return '';
    if (node.kids.length && !expanded && !node.ref.attempts) {
      return `<span class="branch-size">${count(node.kids.length, 'krok', 'kroki', 'kroków')}</span>`;
    }
    const tries = node.ref.attempts || [];
    return tries.length > 1 ? `<span class="tries">${count(tries.length, 'próba', 'próby', 'prób')}</span>` : tries.length ? modelTag(tries[0].model) : '';
  };
  const gridRow = (row, path) => {
    if (row.day) return { id: `day-${row.day}`, disabled: true, html: `<div class="ev-day" role="row"><span role="gridcell">${OD.isoDay(row.day) === OD.isoDay(OD.START) ? 'Dziś, ' : ''}${esc(new Date(row.day).toLocaleDateString('pl-PL', { weekday: 'long', day: 'numeric', month: 'long' }))}</span></div>` };
    if (row.more) return { id: `more-${row.more.id}`, disabled: true, html: `<div class="ev-more" role="row">${guides(row, path)}<span role="gridcell"><tf-button variant="ghost" size="sm" data-more="${row.more.id}">Pokaż pozostałe (${row.hidden})</tf-button></span></div>` };
    const { node } = row; const f = ui(); const sel = node.id === f.sel; const onPath = path.includes(node) && !sel;
    const context = filtering() && !state.hitSet.has(node.id) && state.holds.has(node.id);
    const label = node.type === 'run' && node.ref.conv ? `<span class="qno">Pytanie ${node.ref.no}</span>` : '';
    const text = nameOf(node); const data = node.type === 'call' ? readsOf(node.ref).filter((i) => !node.kids.length || !node.kids.some((k) => k.type === 'call') || i.asset).slice(0, 2).map(dataTag).join('') : '';
    const cls = ['ev-row', `is-${node.type}`, sel ? 'sel' : '', onPath ? 'on-path' : '', context ? 'context' : '', filtering() && state.hitSet.has(node.id) ? 'hit' : ''].filter(Boolean).join(' ');
    return {
      id: node.id, depth: row.depth, hasChildren: !!node.kids.length, expanded: row.isOpen,
      html: `<div class="${cls}">
      <div class="ev-main">${guides(row, path)}<span class="twist${node.kids.length ? ' tf-tree__caret' : ''}${row.isOpen ? ' open' : ''}${row.isOpen && path.includes(node) && !sel ? ' lit' : ''}">${node.kids.length ? ic('chevron-right') : ''}</span>${tile(node)}
        <div class="ev-t"><div class="l1">${label}<span title="${esc(text)}" class="nm${node.type === 'run' && node.ref.conv && mayRead(node) ? ' ask' : ''}">${mark(text)}</span>${tags(node, row.isOpen)}</div><div class="l2"><span class="why">${secondLine(node)}</span>${data}</div></div></div>
      <div class="ev-when">${clock(startOf(node), node.type !== 'group')}</div>
      <div class="ev-dur">${span(node)}<span>${node.type === 'group' ? '' : statusOf(node) === 'live' ? 'trwa' : statusOf(node) === 'unknown' ? 'nieznany' : fmtDur(durOf(node))}</span></div>
      <div class="ev-out">${outcome(node)}</div>
    </div>`,
    };
  };

  // ----- Time axis --------------------------------------------------------------------
  const axisRows = () => {
    const node = nodes[ui().sel]; const runs = node.type === 'group' ? node.ref.runs : [node.run];
    const zero = runs[0].start; const out = [];
    runs.forEach((run) => {
      const base = run.start - zero;
      const walk = (n, inTool) => {
        const c = n.ref;
        const rec = (id, r, lane, extra) => out.push({ id, run: run.id, seq: out.length, start: base + r.t, duration: r.d, lane, kind: c.kind, origin: run.origin, name: run.classifier ? OD.runTitle(run) : nameOf(n), turn: runs.length > 1 && run.conv ? run.no : null, error: r.status === 'err', ...extra });
        if (c.kind === 'agent') rec(n.id, c, 'messages', { row: chain(n).filter((x) => x.ref.kind === 'agent').length - 1, detail: 'Praca agenta' });
        else if (c.attempts) c.attempts.forEach((a) => rec(c.attempts.length > 1 ? a.id : n.id, a, 'model', { ttft: a.ttft || null, detail: `${c.attempts.length > 1 ? `Próba ${a.no}, ` : ''}${OD.modelLabel(a.model)}` }));
        else if (!inTool) rec(n.id, c, 'tools', { detail: KIND[c.kind][0] });
        n.kids.filter((k) => k.type === 'call').forEach((k) => walk(k, inTool || c.kind === 'search' || c.kind === 'tool'));
      };
      nodes[run.id].kids.forEach((k) => walk(k, false));
    });
    return { out, zero, runs };
  };
  let axis = null; let axisKey = '';
  const drawAxis = (root) => {
    const box = root.querySelector('.ev-axis'); if (!box) return;
    box.hidden = !state.groups.length || (phone() && !ui().at); if (box.hidden) return;
    const node = nodes[ui().sel]; const key = node.type === 'group' ? node.id : node.run.id;
    const { out, zero, runs } = axisRows(); const known = new Set(out.map((r) => r.id));
    if (key !== axisKey || !axis?.isConnected) {
      axisKey = key;
      const run = node.run;
      box.querySelector('.ev-axis-t').innerHTML = node.type === 'group' ? `<b>${esc(nameOf(node))}</b><span>${groupCount(node.ref)} na wspólnej osi</span>` : `<b>${run.conv ? `Pytanie ${run.no}` : esc(OD.runTitle(run))}</b><span>${clock(run.start)}, ${run.status === 'unknown' ? 'koniec nieznany' : run.status === 'live' ? 'trwa' : fmtDur(run.dur)}</span>`;
      box.querySelector('tf-run-timeline')?.remove();
      axis = document.createElement('tf-run-timeline');
      axis.setAttribute('scale', node.type === 'group' ? 'equal' : 'time');
      axis.epoch = zero; axis.records = out;
      axis.addEventListener('record-select', (e) => OD.selectEvent(e.detail.id, { reveal: true }));
      axis.addEventListener('record-hover', (e) => {
        root.querySelectorAll('.ev-row.hot').forEach((el) => el.classList.remove('hot'));
        if (e.detail.id) root.querySelector(`.ev-row[data-id="${e.detail.id}"]`)?.classList.add('hot');
      });
      box.appendChild(axis);
    }
    const near = chain(node).reverse().find((n) => known.has(n.id)) || node.kids.slice().reverse().find((n) => known.has(n.id));
    axis.selected = near && node.type !== 'group' && node.type !== 'run' ? near.id : null;
  };

  // ----- Inspector ----------------------------------------------------------------------
  const kv = (rows) => `<dl class="kv">${rows.filter((r) => r && r[1]).map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>`;
  const sec = (title, body, note = '') => (body ? `<section class="isec"><h3>${title}${note ? `<small>${note}</small>` : ''}</h3>${body}</section>` : '');
  const inputRow = (i) => (i.asset
    ? `<li>${ic(OD.ASSETS[i.asset].icon)}<span>${OD.assetLink(i.asset, i.v)}<small><b>Wersja ${esc(i.v)}</b> · <span class="mono">${i.asset}</span>${OD.ASSETS[i.asset].deleted ? ' · usunięty' : ''}</small>${OD.filesSummary(i)}</span></li>`
    : `<li>${ic('file')}<span>${esc(i.once)}<small>Wejście jednorazowe, niezapisane w katalogu</small></span></li>`);
  const attemptCard = (a, focus) => {
    const m = OD.MODELS[a.model]; const wait = a.ttft && a.d ? (a.ttft / a.d) * 100 : 0;
    return `<article class="try${focus ? ' focus' : ''}"><header><span class="no ${a.status}">${a.no}</span><b>${esc(OD.modelLabel(a.model))}</b><span class="st ${a.status}">${STATUS_ROW[a.status][1]}</span></header>
      ${a.why ? `<p class="because">${ic('restore')}<span>${esc(a.why)}</span></p>` : ''}${a.error ? `<p class="fail">${esc(a.error)}</p>` : ''}
      ${a.d ? `<div class="chrono" title="Czas do pierwszego słowa i czas pisania"><i class="wait" style="width:${wait}%"></i><i class="${a.status === 'err' ? 'bad' : 'run'}" style="width:${100 - wait}%"></i></div>` : ''}
      ${kv([['Czas', `${fmtDur(a.d)}${a.ttft ? `, pierwsze słowo po ${fmtDur(a.ttft)}` : ''}`], ['Węzeł', esc(a.node)], ['Rewizja', `<span class="mono">${esc(m.rev)}</span>`], ...(a.also || []).map((x) => [esc(x.role), esc(OD.modelLabel(x.model))]), ['ID próby', `<span class="mono">${a.id}</span>`]])}</article>`;
  };
  const originPath = (node) => {
    const list = chain(node);
    return `<ol class="origin">${list.map((n, i) => {
      const last = i === list.length - 1; const kind = n.type === 'group' ? groupKind(n.ref) : n.type === 'run' ? (n.ref.conv ? `Pytanie ${n.ref.no}` : 'Zadanie') : n.type === 'attempt' ? 'Próba' : KIND[n.ref.kind][0];
      const name = n.type === 'attempt' ? `Próba ${n.ref.no} z ${n.ref.call.attempts.length}` : nameOf(n);
      return `<li${last ? ' class="here"' : ''}>${tile(n)}<span><small>${kind}</small>${last ? `<b>${esc(name)}</b>` : `<a class="lnk" href="#/zdarzenia/${n.id}">${esc(name)}</a>`}</span></li>`;
    }).join('')}</ol>`;
  };
  const jobCard = (node) => {
    const run = node.run; if (!run) return '';
    if (run.noAi) return '<footer class="ijob quiet">To zadanie nie używało modelu AI.</footer>';
    if (!OD.me().jobs) return '';
    const job = OD.job(run.id);
    if (!job) return '';
    const gap = OD.missing(job);
    const tryId = node.type === 'attempt' ? node.ref.id : node.ref.attempts?.length === 1 ? node.ref.attempts[0].id : '';
    return `<footer class="ijob"><div class="ijob-t"><span class="mono">${run.id}</span><span>Dane osobowe: <b>${OD.PERSONAL[job.personal.value].toLowerCase()}</b></span>${gap ? `<span class="warn">${{ both: 'Brak celu i czynności', purpose: 'Brak celu', ref: 'Brak czynności' }[gap]}</span>` : ''}</div><tf-button variant="primary" size="sm" full-width trailing-icon="arrow-right" data-keep data-go="#/ochrona/zadania/${run.id}${tryId ? `?proba=${tryId}` : ''}">Otwórz zadanie AI</tf-button></footer>`;
  };
  const inspector = () => {
    const node = nodes[ui().sel]; const r = node.ref; const run = node.run; let body = '';
    const kind = node.type === 'group' ? groupKind(r) : node.type === 'run' ? (r.conv ? `Pytanie ${r.no} z ${OD.convs[r.conv].runs.length}` : r.type) : node.type === 'attempt' ? r.call.name : KIND[r.kind][0];
    if (node.type === 'group' && r.batch) {
      body = sec('Analizy plików', `<ol class="origin list">${node.kids.map((k) =>
        `<li>${tile(k)}<span><small>${esc(k.id)} · ${clock(k.ref.start)} · ${questionOutcome(k.ref)}</small><a class="lnk" href="#/zdarzenia/${k.id}">${esc(nameOf(k))}</a></span></li>`).join('')}</ol>`)
        + sec('Szczegóły', kv([['Osoba', esc(OD.who(r.who).name)], ['Zbiór', OD.assetLink(r.asset, r.v)], ['Wersja', esc(r.v)], ['Początek', `${OD.date(r.start)}, ${clock(r.start)}`]]));
    } else if (node.type === 'group') {
      body = sec('Pytania', `<ol class="origin list">${node.kids.map((k) => `<li>${tile(k)}<span><small>Pytanie ${k.ref.no}, ${clock(k.ref.start)} · ${questionOutcome(k.ref)}</small><a class="lnk" href="#/zdarzenia/${k.id}">${esc(nameOf(k))}</a></span></li>`).join('')}</ol>`)
        + (mayRead(node) ? '' : `<p class="locked">${ic('lock')}${LOCKED}.</p>`)
        + sec('Szczegóły', kv([['Osoba', esc(OD.who(r.who).name)], ['Źródło', esc(OD.ORIGINS[r.origin].label)], ['Miejsce', esc(r.where)], ['Pierwsze pytanie', `${OD.date(r.start)}, ${clock(r.start)}`], ['Ostatnie pytanie', `${OD.date(r.last)}, ${clock(r.last)}`]]));
    } else if (node.type === 'run') {
      body = (r.note ? `<p class="notice">${ic('warning')}<span>${esc(r.note)}</span></p>` : '')
        + (r.conv ? (mayRead(node) ? sec('Pytanie', `<p class="say">${esc(r.ask)}</p>`) + sec('Odpowiedź', r.status === 'live' ? '<p class="quiet">Model jeszcze pracuje.</p>' : r.reply ? `<p class="say">${esc(r.reply)}</p>` : '<p class="quiet">Odpowiedź nie została zapisana.</p>') : `<p class="locked">${ic('lock')}${LOCKED}.</p>`) : '')
        + sec('Z czego wynika', node.parent ? originPath(node) : r.classifier ? '<p class="quiet">Zapis nowej wersji pliku uruchomił analizę jego treści.</p>' : `<p class="quiet">Zadanie bez rozmowy. ${{ api: 'Uruchomiło je żądanie z kluczem API.', sched: 'Uruchomił je harmonogram.', camera: 'Uruchomił je strumień z kamery.', project: 'Uruchomiono je w ML Studio.', dashboard: 'Uruchomiono je z panelu.' }[r.origin]}</p>`)
        + sec('Czego użyto', OD.runInputs(r).length ? `<ul class="used">${OD.runInputs(r).map(inputRow).join('')}</ul>` : '<p class="quiet">Bez zbiorów danych.</p>')
        + sec('Szczegóły', kv([['Uruchomił', `${esc(OD.who(r.who).name)}`], ['Źródło', esc(OD.ORIGINS[r.origin].label)], ['Miejsce', esc(r.where)], ['Początek', `${OD.date(r.start)}, ${clock(r.start)}`], ['Czas', r.status === 'unknown' ? 'nieznany, brak zapisu końca' : r.status === 'live' ? 'zadanie trwa' : fmtDur(r.dur)], ['Wywołania', `${r.allCalls.length}, w tym ${count(r.allAttempts.length, 'próba modelu', 'próby modelu', 'prób modelu')}`]]));
    } else {
      const call = node.type === 'attempt' ? r.call : r; const tries = call.attempts || [];
      const uses = node.type === 'attempt' ? r.inputs : readsOf(r);
      body = (node.type === 'call' && mayRead(node) && r.sub && !r.orphan ? `<p class="isub">${esc(r.sub)}.</p>` : '') + (r.orphan ? `<p class="notice">${ic('warning')}<span>Brakuje zapisu wywołania nadrzędnego. Plik zapisano w ramach tego pytania. Nie wiadomo, który krok go utworzył ani czy model zakończył pracę. Sam zapis pliku nie potwierdza wysłania odpowiedzi.</span></p>` : '')
        + sec('Z czego wynika', originPath(node))
        + sec(tries.length > 1 ? 'Próby' : 'Model', tries.map((a) => attemptCard(a, node.type === 'attempt' && a === r)).join(''))
        + (r.kind === 'tool' && r.error ? sec('Przyczyna błędu', `<p class="fail">${esc(mayRead(node) ? r.error : 'Narzędzie zwróciło błąd.')}</p>`) : '')
        + sec('Czego użyto', uses.length ? `<ul class="used">${uses.map(inputRow).join('')}</ul>` : '<p class="quiet">Bez zbiorów danych.</p>')
        + (mayRead(node) ? sec('Wejście', call.in ? `<pre class="io">${esc(call.in)}</pre>` : '') + sec('Wynik', call.out ? `<pre class="io">${esc(call.out)}</pre>` : '') : `<p class="locked">${ic('lock')}${LOCKED}.</p>`)
        + (tries.length ? '' : sec('Szczegóły', kv([['Początek', clock(startOf(node))], ['Czas', fmtDur(r.d)], ['Węzeł', esc(run.node)]])));
    }
    const title = node.type === 'run' && r.conv ? r.type : node.type === 'attempt' ? `Próba ${r.no} z ${r.call.attempts.length}` : nameOf(node);
    return `<header class="ihead">${tile(node)}<div><h2>${esc(title)}</h2><p>${esc(kind)} · <span class="mono">${node.id}</span></p></div>${OD.statusChip(statusOf(node))}<tf-button class="iclose" variant="ghost" size="sm" icon="x" aria-label="Zamknij szczegóły" data-ev="close"></tf-button></header><div class="ibody">${body}</div>${jobCard(node)}`;
  };

  // ----- Screen ------------------------------------------------------------------------------
  let host = null;
  const drawTree = () => {
    const box = host.querySelector('.ev-rows'); const f = ui(); const path = chain(nodes[f.sel]);
    if (!state.groups.length) { box.showRows([{ id: 'empty', disabled: true, html: `<tf-empty-state icon="search" title="Nic nie pasuje do filtrów" message="Zmień słowa, zakres dat albo źródło."><tf-button variant="secondary" data-ev="clear">Wyczyść filtry</tf-button></tf-empty-state>` }], null); return; }
    if (phone()) {
      const at = f.at && nodes[f.at]; const rows = [];
      if (at) {
        const { kids, hidden } = kidsShown(at);
        rows.push({ id: 'back', disabled: true, html: `<div><div class="ev-up"><tf-button variant="ghost" size="sm" icon="arrow-left" data-ev="up">${esc(at.parent ? shortName(at.parent) : 'Wszystkie zdarzenia')}</tf-button></div><div class="ev-here">${tile(at)}<div><small>${at.type === 'group' ? groupKind(at.ref) : at.type === 'run' ? (at.ref.conv ? `Pytanie ${at.ref.no}` : 'Zadanie') : KIND[at.ref.kind][0]}</small><b>${esc(nameOf(at))}</b></div><tf-button variant="${f.timeline ? 'secondary' : 'ghost'}" size="sm" icon="trend" aria-label="Oś czasu" aria-pressed="${f.timeline}" data-ev="axis"></tf-button><tf-button variant="secondary" size="sm" data-ev="about">Szczegóły</tf-button></div></div>` });
        kids.forEach((node) => rows.push(gridRow({ node, depth: 0, lines: [], last: true, isOpen: false }, [])));
        if (hidden) rows.push({ id: 'more', disabled: true, html: `<div class="ev-more"><tf-button variant="ghost" size="sm" data-more="${at.id}">Pokaż pozostałe (${hidden})</tf-button></div>` });
      } else state.groups.forEach((g, i) => { if (!i || OD.isoDay(state.groups[i - 1].at) !== OD.isoDay(g.at)) rows.push(gridRow({ day: g.at }, [])); rows.push(gridRow({ node: g.node, depth: 0, lines: [], last: true, isOpen: false }, [])); });
      box.showRows(rows, f.sel);
    } else box.showRows(visibleRows().map((row) => gridRow(row, path)), f.sel);
  };
  const drawHits = () => {
    const el = host.querySelector('.ev-hits'); const on = filtering(); const f = ui();
    const changed = on || f.who || f.range !== '30d' || f.origins.size !== Object.keys(OD.ORIGINS).length;
    const at = state.hits.indexOf(f.sel);
    el.innerHTML = `${on ? `<span aria-live="polite">${state.hits.length ? (at >= 0 ? `Trafienie ${at + 1} z ${state.hits.length}` : count(state.hits.length, 'trafienie', 'trafienia', 'trafień')) : 'Brak trafień'}</span>${state.hits.length > 1 ? '<tf-button variant="ghost" size="sm" icon="arrow-up" aria-label="Poprzednie trafienie" data-ev="prev"></tf-button><tf-button variant="ghost" size="sm" icon="arrow-down" aria-label="Następne trafienie" data-ev="next"></tf-button>' : ''}` : ''}${changed ? '<tf-button variant="ghost" size="sm" icon="x" data-ev="clear">Wyczyść</tf-button>' : ''}`;
  };
  const drawInspector = () => {
    // No result means no details: an old selection must not pass for a match.
    const on = ui().inspector && state.groups.length > 0; host.querySelector('.ev-body').classList.toggle('with', on);
    const el = host.querySelector('.ev-insp'); el.innerHTML = on ? inspector() : '';
    el.querySelector('.ibody')?.scrollTo(0, 0);
  };
  const reveal = () => { const row = host?.querySelector('.ev-row[data-sel]'); row?.scrollIntoView({ block: 'nearest' }); };
  const drawAll = () => { drawTree(); drawHits(); drawInspector(); drawAxis(host); };

  OD.selectEvent = (id, { reveal: show = false, focus = false } = {}) => {
    const node = OD.eventNode(id); if (!node) return;
    const f = ui(); f.sel = node.id;
    if (show) {
      chain(node).slice(0, -1).forEach((n) => { openSet().add(n.id); if (filtering() && !state.holds.has(n.id)) f.showAll.add(n.id); });
      if (filtering() && !state.hitSet.has(node.id) && node.parent) f.showAll.add(node.parent.id);
      if (phone()) f.at = node.kids.length ? node.id : node.parent?.id || null;
    }
    if (!f.inspector && !phone()) f.inspector = true;
    OD.replaceHash(`#/zdarzenia/${node.id}`);
    drawAll();
    if (show) reveal();
    if (focus) host.querySelector('.ev-row[data-sel]')?.focus({ preventScroll: true });
  };
  const toggle = (id) => { const set = openSet(); if (set.has(id)) set.delete(id); else set.add(id); };
  // Opening a different question must not leave the previous answer in the inspector.
  const fold = (node) => {
    toggle(node.id);
    if (openSet().has(node.id) || chain(nodes[ui().sel]).includes(node)) { OD.selectEvent(node.id, { focus: true }); return; }
    drawTree(); host.querySelector(`.ev-row[data-id="${node.id}"]`)?.focus({ preventScroll: true });
  };
  const step = (by) => { const { hits } = state; const at = hits.indexOf(ui().sel); OD.selectEvent(hits[(at + by + hits.length) % hits.length], { reveal: true }); };
  const refilter = () => { applyFilter(); OD.replaceHash('#/zdarzenia'); drawAll(); drawBar(); host.querySelector('.ev-rows').scrollTop = 0; reveal(); };
  const visibleOrigins = () => Object.keys(OD.ORIGINS).filter((source) => OD.me().events === 'all' || groups.some((g) => g.origin === source && whoOf(g.node) === OD.me().who));
  const resultNames = { err: 'Tylko błędy', retry: 'Tylko ponowienia', unknown: 'Niepełny zapis' };
  const drawBar = () => {
    const f = ui();
    const all = f.origins.size === Object.keys(OD.ORIGINS).length;
    host.querySelectorAll('.ev-src').forEach((chip) => {
      const active = chip.dataset.src === 'all' ? all : !all && f.origins.has(chip.dataset.src);
      chip.toggleAttribute('active', active);
      chip.setAttribute('aria-pressed', String(active));
      if (active) chip.setAttribute('icon', 'check');
      else chip.removeAttribute('icon');
    });
    const fold = host.querySelector('.ev-filters');
    if (fold) {
      const names = [!all && [...f.origins].map((o) => OD.ORIGINS[o].label).join(', '), f.who && OD.who(f.who).name, resultNames[f.only]].filter(Boolean);
      fold.setAttribute('label', names.length ? `Filtry · ${names.join(' · ')}` : 'Filtry zdarzeń');
    }
  };

  OD.eventsScreen = (id) => {
    const f = ui();
    const node = id && OD.eventNode(id);
    if (id && (!node || (OD.me().events !== 'all' && whoOf(node) !== OD.me().who))) return { html: OD.denied() };
    if (node && (node.id !== f.sel || (phone() && !f.at && !filtering()))) {
      const root = groups.find((g) => g.node === chain(node)[0]);
      if (!groupShown(root)) Object.assign(f, { who: '', range: '30d', origins: new Set(Object.keys(OD.ORIGINS)) });
      Object.assign(f, { sel: node.id, q: '', only: '', fopen: null, inspector: !phone() || !node.kids.length });
      chain(node).forEach((n, i, all) => { if (i < all.length - 1 || n.type === 'run' || n.type === 'group') f.open.add(n.id); });
      if (phone()) f.at = node.kids.length ? node.id : node.parent?.id || null;
    }
    compute();
    const people = [...new Set(groups.filter((g) => OD.me().events === 'all' || whoOf(g.node) === OD.me().who).map((g) => whoOf(g.node)))];
    const back = OD.backLink();
    const html = `<div class="ev">
      ${back ? `<div class="ev-back">${back}</div>` : ''}
      <div class="ev-top"><h1 tabindex="-1">Zdarzenia</h1><tf-segmented size="sm" value="${f.range}" data-f="range" aria-label="Zakres dat"><option value="today">Dziś</option><option value="7d">7 dni</option><option value="30d">30 dni</option></tf-segmented><span class="grow"></span><tf-searchbox placeholder="Szukaj: nazwa, model, zbiór, ID" value="${esc(f.q)}" debounce="180"></tf-searchbox><tf-button class="ev-axis-b" variant="${f.timeline ? 'secondary' : 'ghost'}" size="sm" icon="trend" aria-pressed="${f.timeline}" data-ev="axis">Oś czasu</tf-button></div>
      ${phone() ? '<tf-disclosure class="ev-filters" label="Filtry zdarzeń">' : ''}
      <div class="ev-bar"><div class="ev-srcs" role="group" aria-label="Źródło">
        <tf-chip class="ev-src" clickable data-src="all" label="Wszystkie źródła"></tf-chip>
        ${visibleOrigins().map((o) => `<tf-chip class="ev-src o-${o}" clickable dot data-src="${o}" label="${OD.ORIGINS[o].label}"></tf-chip>`).join('')}</div>
        ${people.length > 1 ? `<tf-select data-f="who" aria-label="Kto uruchomił"><option value="">Każdy inicjator</option>${people.map((p) => `<option value="${p}"${p === f.who ? ' selected' : ''}>${esc(OD.who(p).name)}</option>`).join('')}</tf-select>` : ''}
        <tf-select data-f="only" aria-label="Wynik"><option value="">Każdy wynik</option>${Object.entries(resultNames).map(([v, l]) => `<option value="${v}"${v === f.only ? ' selected' : ''}>${l}</option>`).join('')}</tf-select>
        ${phone() ? '</div></tf-disclosure><div class="ev-hits"></div>' : '<div class="ev-hits"></div></div>'}
      ${f.timeline ? '<div class="ev-axis"><div class="ev-axis-t"></div></div>' : ''}
      <div class="ev-body"><div class="ev-ledger"><div class="ev-cols" aria-hidden="true"><span>Co się wydarzyło</span><span>Początek</span><span>Czas</span><span>Wynik</span></div><tf-tree-grid class="ev-rows" aria-label="Zdarzenia"></tf-tree-grid></div><aside class="ev-insp" aria-label="Szczegóły"></aside></div>
    </div>`;
    return { html, mount: (main) => {
      host = main; axisKey = ''; if (f.fopen === undefined) f.fopen = null;
      drawBar(); drawAll();
      requestAnimationFrame(reveal);
      const rows = main.querySelector('.ev-rows');
      rows.addEventListener('click', (e) => {
        const more = e.target.closest('[data-more]');
        if (more) { f.showAll.add(more.dataset.more); drawTree(); }
      });
      const choose = (node) => {
        if (phone()) {
          f.sel = node.id;
          if (node.kids.length) { f.at = node.id; f.inspector = false; } else f.inspector = true;
          OD.replaceHash(`#/zdarzenia/${node.id}`); drawAll(); if (node.kids.length) rows.scrollTop = 0;
          return;
        }
        if (node.kids.length && (f.sel === node.id || !openSet().has(node.id))) toggle(node.id);
        OD.selectEvent(node.id, { focus: true });
      };
      rows.addEventListener('select', (e) => choose(nodes[e.detail.id]));
      rows.addEventListener('expand', (e) => {
        const node = nodes[e.detail.id];
        if (phone()) choose(node);
        else fold(node);
      });
      rows.addEventListener('collapse', (e) => fold(nodes[e.detail.id]));
      rows.addEventListener('navigate', (e) => {
        OD.selectEvent(e.detail.id, { focus: true });
        reveal();
      });
      rows.addEventListener('mouseover', (e) => { const row = e.target.closest('.ev-row'); if (axis?.isConnected) axis.highlight(row?.dataset.id || null); });
      rows.addEventListener('mouseleave', () => { if (axis?.isConnected) axis.highlight(null); });
      main.querySelector('.ev').addEventListener('click', (e) => {
        const act = e.target.closest('[data-ev]')?.dataset.ev; const src = e.target.closest('.ev-src');
        if (src) {
          const key = src.dataset.src; const all = Object.keys(OD.ORIGINS);
          if (key === 'all') f.origins = new Set(all);
          else if (f.origins.size === all.length) f.origins = new Set([key]);
          else if (f.origins.has(key)) f.origins.delete(key);
          else f.origins.add(key);
          if (!f.origins.size || visibleOrigins().every((o) => f.origins.has(o))) f.origins = new Set(all);
          refilter();
        }
        else if (act === 'close') { f.inspector = false; drawInspector(); }
        else if (act === 'about') { f.sel = f.at; f.inspector = true; OD.replaceHash(`#/zdarzenia/${f.at}`); drawInspector(); }
        else if (act === 'up') {
          f.at = nodes[f.at].parent?.id || null;
          if (f.at) f.sel = f.at;
          OD.replaceHash(f.at ? `#/zdarzenia/${f.at}` : '#/zdarzenia');
          drawTree(); drawAxis(main); rows.scrollTop = 0;
        }
        else if (act === 'prev') step(-1); else if (act === 'next') step(1);
        else if (act === 'axis') { f.timeline = !f.timeline; OD.refresh(); }
        else if (act === 'clear') { Object.assign(f, { q: '', only: '', who: '', range: '30d', origins: new Set(Object.keys(OD.ORIGINS)) }); applyFilter(); OD.replaceHash('#/zdarzenia'); OD.refresh(); }
      });
      main.querySelector('tf-searchbox').addEventListener('search', (e) => { if (f.q === e.detail.value) return; f.q = e.detail.value; refilter(); });
      main.querySelectorAll('[data-f]').forEach((el) => el.addEventListener('change', (e) => { if (e.target !== el || e.detail?.value === undefined) return; f[el.dataset.f] = e.detail.value; refilter(); }));
    } };
  };
})();
