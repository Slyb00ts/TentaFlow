// ===== File: modules/s3/node-window.js - the window that turns the store on on a node, and the one that asks before it is turned off =====

import { T, fmtSize } from '/js/modules/s3/format.js';
import { isJournal } from '/js/modules/s3/api.js';
import { localError } from '/js/modules/s3/errors.js';
import { fieldOf, indexOf, indexValue, isPort, problemText, splitBind, withFields } from '/js/modules/s3/node-model.js';
import { btn, cancelBtn, common, copyText, disclosure, esc, hint, input, mark, openWindow, select, text } from '/js/modules/s3/ui.js';

const EVERYWHERE = '0.0.0.0';
const HERE = '127.0.0.1';
/** How long somebody types on before the folder is looked at. */
const TYPING_MS = 600;
/** A further node gets the keys of the store within a second or so: how often and how many times the list is asked about it. */
const ASK_MS = 1000;
const ASKS = 10;
/** The fields a node looks at. */
const FIELDS = ['folder', 'port', 'reach', 'address', 'cert', 'cert-key', 'index'];
/** Most buckets the question before turning off names one by one. */
const NAMED = 12;
export const bucketsOf = (host) => (host.buckets || []).filter((name) => !isJournal(name)).sort((a, b) => a.localeCompare(b));

/** Waits until a node just turned on keeps files; a further one gets the keys from the others first. Answers whether it does. */
async function starts(api, nodeId) {
  for (let i = 0; i < ASKS; i += 1) {
    if (i) await new Promise((resolve) => { setTimeout(resolve, ASK_MS); });
    const { hosts = [] } = await api.hosts().catch(() => null) || {};
    if (hosts.some((h) => h.nodeId === nodeId && h.running)) return true;
  }
  return false;
}

/**
 * "Włącz magazyn": which node, which folder, one button. `nodes` are
 * `[{ nodeId, name }]` to choose from; `host` is a node that keeps files
 * already, whose settings are changed instead. The node itself proposes the
 * folder and says what is wrong with one, before anything is changed.
 */
export function openNodeWindow(ctx, { nodes, host = null, first = false, onDone }) {
  const fixed = host ? bucketsOf(host).length > 0 : false;
  let nodeId = host ? host.nodeId : nodes[0].nodeId;
  let settings = null;
  let problem = null;
  let checking = true;
  /** The databases the node may keep its list of files in. */
  let databases = [];
  let asked = 0;
  let timer = null;
  /** What the fields held at the last look: leaving one unchanged asks nothing, or the button would go off under the click. */
  let looked = '';
  const held = (w) => JSON.stringify(FIELDS.map((name) => w.role(name).value));
  const nameOf = (id) => (host || nodes.find((n) => n.nodeId === id))?.name || T('node.unnamed');

  const typed = (w) => withFields(settings, {
    folder: w.role('folder').value, port: w.role('port').value, ip: w.role('reach').value,
    address: w.role('address').value, cert: w.role('cert').value, key: w.role('cert-key').value, index: indexOf(w.role('index').value),
  });

  /** A database whose tables its own administrator makes: the script waits here for them. */
  function showIndex(w) {
    const chosen = databases.find((d) => indexValue(d.db) === w.role('index').value);
    const box = w.role('script');
    box.hidden = !chosen?.script;
    box.querySelector('code').textContent = chosen?.script || '';
  }

  /** That the whole network will see the store is said without opening anything. */
  const showReach = (w) => { w.role('seen').hidden = w.role('reach').value !== EVERYWHERE; };

  function fill(w) {
    const { ip, port } = splitBind(settings.bind);
    w.role('folder').value = settings.volumePath;
    w.role('port').value = port;
    const other = ![EVERYWHERE, HERE].includes(ip) ? [{ value: ip, label: T('node.reach_one', { address: ip }) }] : [];
    w.role('reach').setOptions([{ value: EVERYWHERE, label: T('node.reach_all') }, { value: HERE, label: T('node.reach_here') }, ...other], ip);
    showReach(w);
    w.role('address').value = settings.publicUrl || '';
    w.role('cert').value = settings.tlsCertPath || '';
    w.role('cert-key').value = settings.tlsKeyPath || '';
    const now = indexValue(settings.indexDb);
    const missing = now && !databases.some((d) => indexValue(d.db) === now) ? [{ value: now, label: T('node.index_gone') }] : [];
    w.role('index').setOptions([{ value: '', label: T('node.index_file') }, ...databases.map((d) => ({ value: indexValue(d.db), label: T('node.index_pg', { name: d.name, address: `${d.address}/${d.database}` }) })), ...missing], now);
    showIndex(w);
  }

  /** The fields wait for the node to say what is in them. */
  const known = (w) => { for (const part of ['folder-field', 'settings']) w.role(part).hidden = !settings; };

  /** What the node says of the folder, under its field; what is wrong elsewhere, at that field. */
  function show(w, answer) {
    const at = problem ? fieldOf(problem.code) : '';
    for (const field of ['folder', 'port', 'reach', 'address', 'cert', 'index']) mark(w.role(field), problem && at === field ? problemText(problem) : '');
    if (at && at !== 'folder') w.role('more').setAttribute('open', '');
    w.error(problem && !at ? problemText(problem) : null);
    w.role('again').hidden = !problem;
    const room = answer?.freeBytes == null ? '' : T('node.room', { free: fmtSize(answer.freeBytes), total: fmtSize(answer.totalBytes) });
    w.role('room').textContent = checking ? T('node.checking') : at === 'folder' ? '' : [room, answer && !answer.folderExists ? T('node.folder_new') : ''].filter(Boolean).join(' ');
    w.sync();
  }

  async function look(w, wanted) {
    const mine = ++asked;
    clearTimeout(timer);
    checking = true;
    problem = null;
    show(w, null);
    let answer = null;
    let refusal = null;
    try { answer = await ctx.api.nodeCheck(nodeId, wanted); } catch (err) { refusal = err; }
    // A later question, or a closed window, makes this answer nobody's.
    if (!w.open || mine !== asked) return;
    checking = false;
    if (answer) {
      settings = answer.settings;
      problem = answer.problem;
      databases = answer.indexDbs || [];
      if (!wanted) { fill(w); looked = held(w); }
    }
    known(w);
    show(w, answer);
    if (refusal) { w.role('again').hidden = false; w.error(refusal); }
  }
  /** Looks at what is typed, or says that a port is no number without asking. */
  function lookAtTyped(w) {
    clearTimeout(timer);
    looked = held(w);
    if (!isPort(w.role('port').value)) {
      asked += 1;
      checking = false;
      problem = { code: 'port_wrong' };
      show(w, null);
      return;
    }
    look(w, typed(w));
  }

  const pick = !host && nodes.length > 1;
  const w = openWindow({
    title: host ? T('node.settings_title', { name: nameOf(nodeId) }) : T(first ? 'node.on_title' : 'node.add_title'),
    icon: 'database',
    body: `${host ? '' : text(T(first ? 'node.on_text' : 'node.add_text'))}
      ${pick ? select('node', T('node.node'), nodes.map((n) => [n.nodeId, n.name || T('node.unnamed')]), nodeId) : host ? '' : `<div class="s3p-line">${esc(T('node.on_node'))} <b>${esc(nameOf(nodeId))}</b></div>`}
      <div data-role="place"><div data-role="folder-field" hidden>${input('folder', T('node.folder'), '', { mono: true, readonly: fixed, hint: fixed ? T('node.folder_fixed') : '' })}</div>
        <div class="s3p-hint" data-role="room" aria-live="polite">${esc(T('node.checking'))}</div></div>
      <div data-role="settings" hidden><div class="s3p-hint" data-role="seen" aria-live="polite" hidden>${esc(T('node.reach_note'))}</div>
        ${disclosure(T('common.more_settings'), `<div class="form-grid-2">${input('port', T('node.port'), '', { hint: T('node.port_hint') })}
          ${select('reach', T('node.reach'), [[EVERYWHERE, T('node.reach_all')], [HERE, T('node.reach_here')]], EVERYWHERE)}</div>
          ${input('address', T('node.address'), '', { placeholder: 'https://', hint: T('node.address_hint') })}
          <div class="form-grid-2">${input('cert', T('node.cert'), '', { mono: true })}${input('cert-key', T('node.cert_key'), '', { mono: true })}</div>${hint(T('node.cert_hint'))}
          ${select('index', T('node.index'), [['', T('node.index_file')]], '', { hint: T('node.index_hint') })}
          <div data-role="script" hidden>${hint(T('node.index_script'))}<div class="s3-tech"><code></code>${btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-script' })}</div></div>`, { role: 'more' })}</div>
      <div data-role="again" hidden>${btn(T('node.look_again'), { size: 'sm', icon: 'refresh', act: 'again' })}</div>`,
    footer: cancelBtn() + btn(T(host ? 'node.save' : 'node.turn_on'), { variant: 'primary', act: 'turn-on', main: true }),
    ready: () => Boolean(settings) && !checking && !problem,
    onClosed: () => { asked += 1; clearTimeout(timer); },
    wire(win) {
      win.role('node')?.addEventListener('change', (e) => { nodeId = e.detail.value; settings = null; known(win); look(win, null); });
      for (const fields of [win.role('place'), win.role('settings')]) {
        fields.addEventListener('input', () => {
          clearTimeout(timer);
          asked += 1;
          checking = true;
          problem = null;
          show(win, null);
          timer = setTimeout(() => lookAtTyped(win), TYPING_MS);
        });
        fields.addEventListener('change', () => { showIndex(win); showReach(win); if (settings && held(win) !== looked) lookAtTyped(win); });
      }
    },
    on: {
      'copy-script': (win) => copyText(win.role('script').querySelector('code').textContent),
      again(win) { if (settings) lookAtTyped(win); else look(win, null); },
      async 'turn-on'(win) {
        const answer = await ctx.api.nodeSet(nodeId, typed(win));
        // It waits for the keys of the first node and starts by itself: that is no failure.
        const pending = answer.problem?.code === 'keys_pending';
        const off = settings.enabled === false;
        if (!answer.running && !pending && !off) {
          onDone();
          throw localError(answer.problem?.code || 'start_failed', answer.problem?.params || {}, answer.error || '');
        }
        const waits = host ? pending : !(await starts(ctx.api, nodeId)) && pending;
        onDone();
        win.close();
        ctx.said(waits ? problemText(answer.problem) : host ? T('settings.saved') : T('node.turned_on', { name: nameOf(nodeId) }));
      },
    },
  });
  look(w, null);
  return w;
}

/** Asks before the store on a node goes off, and names the buckets that go with it. */
export function openTurnOff(ctx, host, { onDone }) {
  const buckets = bucketsOf(host);
  const more = buckets.length - NAMED;
  const name = host.name || T('node.unnamed');
  openWindow({
    title: T('node.off_title', { name }), icon: 'alert',
    body: `${text(T('node.off_text'))}${buckets.length
      ? `<div><p class="s3p-text">${esc(T('node.off_buckets', { n: buckets.length }))}</p><ul class="s3p-met-list" data-role="lost">${buckets.slice(0, NAMED).map((b) => `<li>${esc(b)}</li>`).join('')}${more > 0 ? `<li>${esc(T('connect.more_buckets', { n: more }))}</li>` : ''}</ul></div>`
      : text(T('node.off_none'))}`,
    footer: cancelBtn() + btn(T('node.turn_off'), { variant: 'danger', act: 'turn-off', main: true }),
    on: {
      async 'turn-off'(w) {
        await ctx.api.nodeSwitch(host.nodeId, false);
        w.close();
        ctx.said(T('node.turned_off', { name }));
        onDone();
      },
    },
  });
}
