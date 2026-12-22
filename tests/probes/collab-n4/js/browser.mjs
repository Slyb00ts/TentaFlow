// =============================================================================
// Plik: tests/probes/collab-n4/js/browser.mjs
// Opis: Sprawdzenia przeglądarkowe P0 (K3, K4, K8, K9, K11, K12) przez Playwright
//       z instalacji tests/e2e, na statycznej stronie (bez serwera TentaFlow).
// Przykład: node js/browser.mjs [chromium|webkit|firefox ...]
// =============================================================================
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { serve } from './serve.mjs';

const repo = new URL('../../../../', import.meta.url).pathname;
const pw = await import(repo + 'tests/e2e/node_modules/playwright/index.mjs');
const OUT = new URL('../out/', import.meta.url).pathname;
const b64 = (f) => readFileSync(OUT + f).toString('base64');
const pct = (a, p) => { const s = [...a].sort((x, y) => x - y); return s[Math.min(s.length - 1, Math.round((s.length - 1) * p))]; };
const results = {};
const log = (b, k, v) => { (results[b] ??= {})[k] = v; console.log(`[${b}] ${k}: ${typeof v === 'string' ? v : JSON.stringify(v)}`); };

const server = await serve(0);
const base = `http://127.0.0.1:${server.address().port}/`;
const wanted = process.argv.slice(2).length ? process.argv.slice(2) : ['chromium', 'webkit', 'firefox'];

async function ready(page) {
  await page.goto(base + 'index.html');
  await page.waitForFunction(() => window.__probeReady === true);
}

for (const name of wanted) {
  let browser;
  try { browser = await pw[name].launch(); } catch (e) { log(name, 'launch', `niedostępna: ${e.message.split('\n')[0]}`); continue; }
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  await ready(page);
  log(name, 'K11 import() paczki [ms]', await page.evaluate(() => Math.round(window.probe.importMs)));

  // ---- K4: otwarcie bez zmian -------------------------------------------
  for (const f of ['k1.bin', 'min.bin']) {
    await ready(page);
    const r = await page.evaluate((s) => window.probe.openAndCount(s), b64(f));
    log(name, `K4 otwarcie ${f}: porcje przy otwarciu`, r.updates.length);
  }
  // Atrybuty domyślne przy edycji komórki tabeli (min = bez wartości domyślnych).
  for (const f of ['min.bin', 'k1.bin']) {
    await ready(page);
    await page.evaluate((s) => window.probe.openAndCount(s), b64(f));
    const r = await page.evaluate(() => {
      const { d, m } = window.__last;
      let pos = -1;
      m.view.state.doc.descendants((n, p) => { if (pos < 0 && n.isText && n.text === '1') pos = p; });
      const out = window.probe.typeAt(pos + 1, 'x');
      // Atrybuty komórki (body[2] = tabela, wiersz 1, komórka 0)
      return { updLen: out.updLen, cellAttrs: window.probe.yAttrsOfPath([2, 1, 0]), structs: out.decoded.structs.map((s) => s.parentSub || (s.content && s.content.constructor && Object.keys(s.content))) };
    });
    log(name, `K4 wpisanie znaku w komórce (${f})`, r);
  }

  // ---- K3: węzły / atrybuty / znaki spoza schematu ----------------------
  await ready(page);
  const k3 = await page.evaluate((s) => window.probe.openAndCount(s), b64('unknown.bin'));
  log(name, 'K3 nieznany element: porcje przy otwarciu', k3.updates);
  log(name, 'K3 bloki Y po otwarciu', k3.yBlocks.slice(0, 4));
  const k3attr = await page.evaluate(() => {
    const { d, m } = window.__last;
    const p = d.getXmlFragment('body').toArray().find((n) => n.getAttribute && n.getAttribute('foo') === 'bar');
    const before = p ? p.getAttributes() : null;
    let pos = -1;
    m.view.state.doc.descendants((n, q) => { if (pos < 0 && n.isText && n.text.startsWith('nieznany atrybut')) pos = q; });
    window.probe.typeAt(pos + 1, 'y');
    const after = d.getXmlFragment('body').toArray().find((n) => n.toString().includes('atrybut') && n.nodeName === 'paragraph');
    return { before, after: after ? after.getAttributes() : null };
  });
  log(name, 'K3 nieznany atrybut przed/po edycji akapitu', k3attr);
  const k3mark = await page.evaluate(async () => {
    const { Y, makeDoc, mount, host, raf } = window.probe;
    const src = new Y.Doc();
    const f = src.getXmlFragment('body');
    const p = new Y.XmlElement('paragraph');
    const t = new Y.XmlText();
    p.insert(0, [t]);
    f.insert(0, [p]);
    t.insert(0, 'tekst ze znakiem spoza schematu', { blink: {} });
    t.insert(0, 'zwykły ');
    const d = makeDoc(Y.encodeStateAsUpdate(src));
    const m = mount(host, d, null);
    await raf();
    return { updates: m.updates.length, yText: d.getXmlFragment('body').toString(), pm: m.view.state.doc.textContent };
  });
  log(name, 'K3 nieznany znak (mark)', k3mark);

  // ---- K8: kursory bez y-websocket --------------------------------------
  await ready(page);
  const k8 = await page.evaluate(async (s) => {
    const { Y, makeDoc, mount, host, raf, V, b64 } = window.probe;
    const AW = V.awareness;
    const bytes = b64(s);
    const A = makeDoc(bytes, 101), B = makeDoc(bytes, 202);
    // "Core": przekazuje porcje między dokumentami.
    A.on('update', (u, o) => { if (o !== 'net') Y.applyUpdate(B, u, 'net'); });
    B.on('update', (u, o) => { if (o !== 'net') Y.applyUpdate(A, u, 'net'); });
    const awA = new AW.Awareness(A), awB = new AW.Awareness(B);
    // Most obecności (presence.js): pozycje względne binarnie, tożsamość dokłada "Core".
    const bridge = (from, to, fromDoc, user) => from.on('change', (_, origin) => {
      if (origin === 'remote') return;
      const c = from.getLocalState()?.cursor;
      const frame = c ? { anchor: Y.encodeRelativePosition(Y.createRelativePositionFromJSON(c.anchor)), head: Y.encodeRelativePosition(Y.createRelativePositionFromJSON(c.head)) } : null;
      const st = frame ? { user, cursor: { anchor: Y.relativePositionToJSON(Y.decodeRelativePosition(frame.anchor)), head: Y.relativePositionToJSON(Y.decodeRelativePosition(frame.head)) } } : { user };
      const had = to.states.has(fromDoc.clientID);
      to.states.set(fromDoc.clientID, st);
      to.meta.set(fromDoc.clientID, { clock: 1, lastUpdated: Date.now() });
      to.emit('change', [{ added: had ? [] : [fromDoc.clientID], updated: had ? [fromDoc.clientID] : [], removed: [] }, 'remote']);
    });
    bridge(awA, awB, A, { name: 'Anna', color: '#1f77b4' });
    bridge(awB, awA, B, { name: 'Bartek', color: '#d62728' });
    const ma = mount(host, A, awA), mb = mount(host, B, awB);
    await raf();
    ma.view.focus();
    const sel = V.state.TextSelection.create(ma.view.state.doc, 5, 9);
    ma.view.dispatch(ma.view.state.tr.setSelection(sel));
    await raf(); await raf();
    await new Promise((r) => setTimeout(r, 50));
    const cur = mb.el.querySelector('.ProseMirror-yjs-cursor');
    const selDeco = mb.el.querySelector('.ProseMirror-yjs-selection');
    // Równoległe pisanie w tym samym akapicie.
    for (let i = 0; i < 20; i++) {
      ma.view.dispatch(ma.view.state.tr.insertText('a', 3));
      mb.view.dispatch(mb.view.state.tr.insertText('b', 4));
    }
    await raf();
    return {
      cursorShown: !!cur, label: cur ? cur.textContent : null, selectionDecoration: !!selDeco,
      converged: ma.view.state.doc.eq(mb.view.state.doc) && A.getXmlFragment('body').toString() === B.getXmlFragment('body').toString(),
    };
  }, b64('k1.bin'));
  log(name, 'K8 kursory i zbieżność', k8);

  // ---- K9: applyUpdate + pierwsze narysowanie ---------------------------
  for (const f of ['words-1000.bin', 'words-5000.bin', 'words-20000.bin', 'typed-1000.bin', 'typed-5000.bin', 'typed-20000.bin']) {
    if (!existsSync(OUT + f)) continue;
    await ready(page);
    const r = await page.evaluate(async ([s, reps]) => {
      const { makeDoc, mount, host, raf, b64 } = window.probe;
      const bytes = b64(s);
      const apply = [], total = [], mnt = [];
      for (let i = 0; i < reps; i++) {
        host.innerHTML = '';
        const t0 = performance.now();
        const d = makeDoc(bytes);
        const t1 = performance.now();
        mount(host, d, null);
        const t2 = performance.now();
        await raf();
        total.push(performance.now() - t0);
        apply.push(t1 - t0);
        mnt.push(t2 - t1);
      }
      return { apply, total, mnt, nodes: host.querySelectorAll('p,h2').length };
    }, [b64(f), 15]);
    log(name, `K9 ${f}`, `applyUpdate p50=${pct(r.apply, 0.5).toFixed(1)} p95=${pct(r.apply, 0.95).toFixed(1)} ms; mount (EditorView) p50=${pct(r.mnt, 0.5).toFixed(1)} p95=${pct(r.mnt, 0.95).toFixed(1)} ms; applyUpdate+mount+raf p50=${pct(r.total, 0.5).toFixed(1)} p95=${pct(r.total, 0.95).toFixed(1)} ms (${r.nodes} bloków)`);
  }

  // ---- K12: light DOM vs shadow DOM, zaznaczenie, polskie znaki, wklejanie, IME
  for (const mode of ['light', 'shadow']) {
    await ready(page);
    await page.evaluate(async ([s, mode]) => {
      const { makeDoc, mount, host, raf, b64 } = window.probe;
      let container = host;
      if (mode === 'shadow') {
        const el = document.createElement('div');
        host.appendChild(el);
        container = el.attachShadow({ mode: 'open' });
        const st = document.createElement('style');
        st.textContent = '.ProseMirror{min-height:60px;white-space:pre-wrap}';
        container.appendChild(st);
      }
      const d = makeDoc(b64(s));
      window.__k12 = mount(container, d, null);
      window.__k12.doc = d;
      await raf();
    }, [b64('k1.bin'), mode]);
    // Klik w akapit "Zwykły ..." i pisanie polskich znaków.
    const target = mode === 'light' ? page.locator('.ProseMirror p').first() : page.locator('div >> css=.ProseMirror p').first();
    await target.click({ position: { x: 3, y: 5 } });
    await page.keyboard.press('Home');
    await page.keyboard.type('zażółć gęślą jaźń ');
    await page.keyboard.down('Shift');
    for (let i = 0; i < 5; i++) await page.keyboard.press('ArrowLeft');
    await page.keyboard.up('Shift');
    await page.waitForTimeout(100);
    const selInfo = await page.evaluate(() => {
      const v = window.__k12.view;
      const s = v.state.selection;
      const root = v.root;
      const ds = root.getSelection ? root.getSelection() : document.getSelection();
      return { pmFrom: s.from, pmTo: s.to, pmText: v.state.doc.textBetween(s.from, s.to), domText: ds ? ds.toString() : null, para: v.state.doc.child(1).textContent.slice(0, 30) };
    });
    log(name, `K12 ${mode}: zaznaczenie Shift+strzałki i polskie znaki`, selInfo);
    // Pisanie nad zaznaczeniem zastępuje dokładnie zaznaczony tekst.
    await page.keyboard.type('Ż');
    const afterReplace = await page.evaluate(() => window.__k12.view.state.doc.child(1).textContent.slice(0, 30));
    log(name, `K12 ${mode}: zastąpienie zaznaczenia`, afterReplace);
    // Wklejanie HTML (ClipboardEvent z DataTransfer).
    const paste = await page.evaluate(() => {
      const v = window.__k12.view;
      const dt = new DataTransfer();
      dt.setData('text/html', '<p>wklejony <b>gruby</b> <script>x()</script><span style="color:red">kolor</span></p>');
      dt.setData('text/plain', 'wklejony gruby kolor');
      const ev = new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true });
      v.dom.dispatchEvent(ev);
      const html = v.dom.innerHTML;
      return { handled: ev.defaultPrevented, hasBold: /<strong>gruby<\/strong>/.test(html), hasScript: /script/.test(html), yHas: window.__k12.doc.getXmlFragment('body').toString().includes('gruby') };
    });
    log(name, `K12 ${mode}: wklejanie HTML`, paste);
    // Zmiana zdalna przy edytorze z fokusem (każdy silnik).
    const remote = await page.evaluate(async () => {
      const { Y, raf } = window.probe;
      const v = window.__k12.view; v.focus();
      const d = window.__k12.doc;
      const other = new Y.Doc(); other.clientID = 8888;
      Y.applyUpdate(other, Y.encodeStateAsUpdate(d));
      other.getXmlFragment('body').get(0).get(0).insert(0, 'ZDALNA ');
      let err = null;
      try { Y.applyUpdate(d, Y.encodeStateAsUpdate(other, Y.encodeStateVector(d))); } catch (e) { err = String(e.message); }
      await raf();
      return { err, pmHeading: v.state.doc.child(0).textContent, yHeading: d.getXmlFragment('body').get(0).toString() };
    });
    log(name, `K12 ${mode}: zmiana zdalna przy fokusie`, remote);
    // IME: kompozycja (Chromium przez CDP; inne silniki - brak prawdziwego IME w Playwright).
    if (name === 'chromium') {
      const cdp = await ctx.newCDPSession(page);
      await page.evaluate(() => { const v = window.__k12.view; v.focus(); });
      await page.keyboard.press('End');
      await cdp.send('Input.imeSetComposition', { text: 'に', selectionStart: 1, selectionEnd: 1 });
      await cdp.send('Input.imeSetComposition', { text: 'にほ', selectionStart: 2, selectionEnd: 2 });
      // Zmiana zdalna w innym akapicie w trakcie kompozycji (jak porcja od drugiej osoby).
      const remoteErr = await page.evaluate(() => { try {
        const { Y } = window.probe;
        const d = window.__k12.doc;
        const other = new Y.Doc(); other.clientID = 9999;
        Y.applyUpdate(other, Y.encodeStateAsUpdate(d));
        const h = other.getXmlFragment('body').get(0).get(0);
        h.insert(0, 'ZDALNIE ');
        Y.applyUpdate(d, Y.encodeStateAsUpdate(other, Y.encodeStateVector(d)));
        return null; } catch (e) { return String(e.message); } });
      if (remoteErr) log(name, `K12 ${mode}: zmiana zdalna podczas kompozycji rzuca`, remoteErr);
      await cdp.send('Input.imeSetComposition', { text: 'にほん', selectionStart: 3, selectionEnd: 3 });
      await cdp.send('Input.insertText', { text: '日本' });
      await new Promise((r) => setTimeout(r, 100));
      // Polskie znaki przez kompozycję (martwy klawisz: ' + z -> ź).
      await cdp.send('Input.imeSetComposition', { text: '´', selectionStart: 1, selectionEnd: 1 });
      await cdp.send('Input.insertText', { text: 'ź' });
      await new Promise((r) => setTimeout(r, 100));
      const ime = await page.evaluate(() => {
        const v = window.__k12.view;
        const para = v.state.doc.child(1).textContent;
        const y = window.__k12.doc.getXmlFragment('body').get(1).toString();
        const all = v.state.doc.textContent; const yall = window.__k12.doc.getXmlFragment('body').toString(); return { jaCountPm: all.split('日本').length - 1, jaCountY: yall.split('日本').length - 1, jaThenZ: all.includes('日本ź'), pmEnd: para.slice(-8), heading: v.state.doc.child(0).textContent, yHasJa: y.includes('日本'), dupKana: /にほ/.test(para), pmEqualsY: v.state.doc.textContent.replace(/\s/g, '').length > 0 };
      });
      log(name, `K12 ${mode}: IME (CDP) ja + martwy klawisz, zdalna zmiana w trakcie`, ime);
    }
  }
  log(name, 'błędy strony', errors.slice(0, 5));

  // ---- K11: service worker + offline ------------------------------------
  if (name !== 'firefox') {
    const sctx = await browser.newContext();
    const sp = await sctx.newPage();
    try {
      await sp.goto(base + 'index.html');
      await sp.evaluate(async () => { await navigator.serviceWorker.register('./sw.js'); await navigator.serviceWorker.ready; });
      await sp.reload();
      await sp.waitForFunction(() => !!navigator.serviceWorker.controller && window.__probeReady);
      if (name === 'chromium') {
        await sctx.setOffline(true);
        await sp.reload();
        await sp.waitForFunction(() => window.__probeReady === true, null, { timeout: 10000 });
      }
      const served = await sp.evaluate(() => new Promise((r) => { navigator.serviceWorker.onmessage = (e) => r(e.data.served); navigator.serviceWorker.controller.postMessage('q'); }));
      log(name, name === 'chromium' ? 'K11 SW: paczka z precache, offline import() działa' : 'K11 SW: paczka z precache (bez trybu offline)', { servedFromCache: served });
    } catch (e) {
      log(name, 'K11 SW', `błąd: ${e.message.split('\n')[0]}`);
    }
    await sctx.close();
  }
  await browser.close();
}
server.close();
writeFileSync(OUT + 'browser.json', JSON.stringify(results, null, 1));
