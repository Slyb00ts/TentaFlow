// ===== File: modules/s3/key-new.js - a new key, its secret, and connecting a program with it =====
//
// The secret arrives once, in the answer that made the key. It is held by the
// open window only: in its field and in the functions of its buttons. Nothing
// of it goes to the page's state, to storage or to the log.

import { T, endOfDay, fmtTime, isoDay } from '/js/modules/s3/format.js';
import { allowedAt, byAction } from '/js/modules/s3/rights.js';
import { keyFile, keyPrefixes, keyRequest, suggestedEnd } from '/js/modules/s3/key-model.js';
import { btn, cancelBtn, check, closeBtn, copyRow, dateField, disclosure, esc, field, ico, input, mono, note, openWindow, seg, select, setting, spacer, text, toggle, vrow, vrows } from '/js/modules/s3/ui.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { downloadText } from '/js/lib/download.js';
import { patchHtml } from '/js/lib/dom-patch.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-multiselect.js';
import '/js/components/tf-tag-input.js';

const LOOK_MS = 3000;
const BUCKETS_SHOWN = 5;

/** The address programs use: of the node that holds the bucket, else of any that works. */
export function addressFor(store, nodeId) {
  const open = store.addresses.filter((a) => a.url);
  return open.find((a) => a.nodeId === nodeId) || open.find((a) => a.running) || open[0] || null;
}

/** Opens "Nowy klucz"; `bucket` is chosen already when the window follows a new bucket. */
export async function openNewKey(ctx, { bucket = null } = {}) {
  if (ctx.opening) return;
  ctx.opening = true;
  let store; let projects; let buckets;
  try {
    [store, projects] = await Promise.all([ctx.store(), ctx.projects()]);
    buckets = store.admin ? await ctx.api.buckets() : (await ctx.api.shared()).buckets;
  } catch (err) {
    ctx.refused(err);
    return;
  } finally {
    ctx.opening = false;
  }
  const kinds = [...(store.admin ? [['service', T('newkey.program')]] : []), ...(projects.length ? [['project', T('newkey.project')]] : []), ['user', T('newkey.me')]];
  const mine = new Map(buckets.filter((b) => b.write).map((b) => [b.name, b.write]));
  const value = (w, role) => w.role(role)?.value ?? '';
  const kindOf = (w) => value(w, 'kind');
  const chosen = (w) => w.role('buckets').value;
  const folders = (w) => w.role('folders').tags;
  const on = (w, role) => w.role(role).hasAttribute('checked');
  const offered = (w) => (kindOf(w) === 'project' ? buckets.filter((b) => !store.admin || !b.projectId || b.projectId === value(w, 'project')) : buckets);

  function sync(w) {
    const kind = kindOf(w);
    const program = kind === 'service';
    w.role('project-field').hidden = kind !== 'project';
    for (const el of w.el.querySelectorAll('[data-program]')) el.hidden = !program;
    const wrong = keyPrefixes(chosen(w), folders(w)).wrong;
    w.role('folders').invalid = wrong;
    w.role('folders-note').hidden = !wrong.length;
    warn(w);
    w.sync();
  }

  /** A person's key never does more than the person: said before the key is made, not after it fails. */
  let turn = 0;
  async function warn(w) {
    turn += 1;
    const mineTurn = turn;
    const line = w.role('narrow');
    const names = kindOf(w) !== 'service' && value(w, 'what') === 'w' ? chosen(w) : [];
    await Promise.all(names.filter((n) => !mine.has(n)).map(async (n) => {
      try { mine.set(n, byAction((await ctx.api.rights(n)).rights).write); } catch { /* the key is made without this hint */ }
    }));
    if (!w.open || mineTurn !== turn) return;
    const readOnly = names.filter((n) => mine.has(n) && !allowedAt(mine.get(n)) && !mine.get(n).folders?.length);
    line.hidden = !readOnly.length;
    line.innerHTML = readOnly.length ? note(T('newkey.read_only', { n: readOnly.length, list: readOnly.map((n) => `<b>${esc(n)}</b>`).join(', ') })) : '';
  }

  openWindow({
    title: T('newkey.title'), icon: 'key',
    body: `<div class="field"><label>${esc(T('newkey.for'))}</label>${seg('kind', T('newkey.for'), kinds, kinds[0][0])}</div>
      <div data-role="project-field" hidden>${select('project', T('newkey.project'), projects.map((p) => [p.id, p.name]), projects[0]?.id)}</div>
      ${input('name', T('newkey.name'), '', { maxlength: 100, hint: T('newkey.name_hint') })}
      ${field(T('newkey.buckets'), `<tf-multiselect data-role="buckets" aria-label="${escapeAttr(T('newkey.buckets'))}"></tf-multiselect>`)}
      <div class="field"><label>${esc(T('newkey.what'))}</label>${seg('what', T('newkey.what'), [['r', T('grant.read')], ['w', T('grant.write')]], 'w')}</div>
      <div data-role="narrow" hidden></div>
      ${dateField('until', T('newkey.until'), suggestedEnd(), { min: isoDay(Date.now()), hint: T('newkey.until_hint') })}
      ${disclosure(T('common.more_settings'), `${field(T('newkey.folders'), `<tf-tag-input data-role="folders" placeholder="${escapeAttr(T('newkey.folders_all'))}"></tf-tag-input>`, T('newkey.folders_hint'))}<div class="s3p-hint is-err" data-role="folders-note" hidden>${esc(T('newkey.folders_wrong'))}</div>
        <div data-program>${field(T('newkey.addresses'), `<tf-tag-input data-role="addresses" placeholder="${escapeAttr(T('newkey.addresses_any'))}"></tf-tag-input>`)}</div>
        <div data-program>${setting(toggle('admin', false, T('newkey.admin')), T('newkey.admin'), '')}</div>
        <div data-program>${setting(toggle('create', false, T('newkey.create')), T('newkey.create'), '')}</div>`)}`,
    footer: cancelBtn() + btn(T('newkey.do'), { variant: 'primary', act: 'make', main: true }),
    wire(w) {
      const list = w.role('buckets');
      const offer = () => {
        const names = offered(w).map((b) => b.name).sort((a, b) => a.localeCompare(b));
        const kept = chosen(w).filter((n) => names.includes(n));
        list.options = names.map((n) => ({ value: n, label: n }));
        list.value = kept;
        list.setAttribute('placeholder', T(kindOf(w) === 'user' ? 'newkey.buckets_all' : 'newkey.buckets_pick'));
      };
      offer();
      if (bucket) list.value = [bucket];
      w.role('kind').addEventListener('change', () => { offer(); sync(w); });
      w.role('project').addEventListener('change', () => { offer(); sync(w); });
      for (const role of ['buckets', 'what', 'folders']) w.role(role).addEventListener('change', () => sync(w));
      sync(w);
    },
    ready(w) {
      const kind = kindOf(w);
      // A key for "every bucket I may use" is a person's; a program and a project name theirs.
      const enough = chosen(w).length > 0 || kind === 'user' || (kind === 'service' && on(w, 'create'));
      return value(w, 'name').trim() !== '' && enough && w.role('until').valid && !keyPrefixes(chosen(w), folders(w)).wrong.length && (!folders(w).length || chosen(w).length > 0);
    },
    dirty: (w) => value(w, 'name').trim() !== '',
    on: {
      async make(w) {
        const until = w.role('until').value;
        const kind = kindOf(w);
        const { key, secret } = await ctx.api.slow('KeyCreate', keyRequest({
          kind, name: value(w, 'name').trim(), projectId: value(w, 'project'), buckets: chosen(w), write: value(w, 'what') === 'w',
          folders: folders(w), addresses: kind === 'service' ? w.role('addresses').tags : [], admin: on(w, 'admin'), create: on(w, 'create'), expiresAtMs: until ? endOfDay(until) : null,
        }));
        const places = chosen(w);
        w.close();
        ctx.changedKeys?.();
        openSecret(ctx, { key, secret, store, buckets: places.length ? places : null, all: buckets });
      },
    },
  });
}

/**
 * "Klucz ... jest gotowy". `rotated` is the sentence about the old key after
 * an exchange: then there is nothing to connect, only a value to replace.
 */
export function openSecret(ctx, { key, secret, store, buckets = null, all = [], rotated = null, onDone = null }) {
  const home = all.find((b) => b.name === buckets?.[0])?.homeNode;
  const address = addressFor(store, home);
  const keep = (e) => { e.preventDefault(); e.returnValue = ''; };
  window.addEventListener('beforeunload', keep);
  const kept = (w) => w.role('kept').hasAttribute('checked');
  const w = openWindow({
    title: T('secret.title', { name: key.name }), icon: 'key',
    body: `${note(`<b>${esc(T('secret.once'))}</b> ${esc(T('secret.once_more'))}`)}
      ${copyRow(T('secret.id'), key.accessKeyId)}${copyRow(T('secret.secret'), secret, { role: 'secret' })}${rotated ? text(rotated.text) : ''}
      ${check('kept', T('secret.kept'))}`,
    footer: btn(T('secret.file'), { icon: 'download', act: 'file' }) + spacer + btn(T(rotated ? 'secret.done' : 'ready.program'), { variant: 'primary', act: 'next', main: true }),
    ready: kept,
    // Closing without the box ticked is how a secret gets lost: it is asked about in a window of its own.
    close(win) {
      if (kept(win)) return false;
      openUnsaved(ctx, { key, rotated, leave: () => win.close() });
      return true;
    },
    onClosed() {
      window.removeEventListener('beforeunload', keep);
      ctx.holds = null;
      onDone?.();
    },
    on: {
      file: () => downloadText(`${key.name.replace(/[^\p{L}\p{N}._-]+/gu, '-')}.txt`, keyFile({ name: key.name, accessKeyId: key.accessKeyId, secret, url: address?.url, region: address?.region })),
      next(win) {
        win.close();
        if (!rotated) openConnect(ctx, { key, buckets, all, store });
      },
    },
  });
  // The browser's Back button leaves the page without closing the window first.
  ctx.holds = async () => kept(w) || confirmDialog({
    title: T('unsaved.title'), lead: rotated ? rotated.unsaved : T('unsaved.text'), confirmLabel: T(rotated ? 'unsaved.close' : 'unsaved.leave'), cancelLabel: T('unsaved.back'), variant: 'danger',
  });
  return w;
}

/** "Hasło nie jest zapisane": the last chance to go back to it. */
function openUnsaved(ctx, { key, rotated, leave }) {
  openWindow({
    title: T('unsaved.title'), subtitle: key.name, icon: 'alert', width: 520,
    body: text(rotated ? rotated.unsaved : T('unsaved.text')),
    footer: (rotated ? btn(T('unsaved.close'), { variant: 'ghost', act: 'leave' }) : btn(T('unsaved.delete'), { variant: 'danger', act: 'delete' }) + btn(T('unsaved.leave'), { variant: 'ghost', act: 'leave' })) + spacer + btn(T('unsaved.back'), { variant: 'primary', act: 'cancel' }),
    // The first button of the row deletes the key; Enter must not.
    wire: (w) => w.$('[data-act="cancel"] button')?.focus(),
    on: {
      leave(w) { w.close(); leave(); },
      async delete(w) {
        await ctx.api.slow('KeyDelete', { accessKeyId: key.accessKeyId });
        w.close();
        leave();
        ctx.said(T('key.deleted', { name: key.name }));
        ctx.changedKeys?.();
      },
    },
  });
}

/** "Podłącz program": the values to type into it, and whether it has come through. */
export function openConnect(ctx, { key, buckets, all, store, later = false }) {
  const since = Date.now();
  const before = key.lastUsedAtMs == null ? 0 : Number(key.lastUsedAtMs);
  const names = buckets || [];
  const home = all.find((b) => b.name === names[0])?.homeNode;
  const address = addressFor(store, home);
  let timer = null;
  let seen = null;

  const waiting = () => `<div class="s3p-wait" role="status">${ico('clock')}<div><b>${esc(T('connect.waiting'))}</b> ${esc(T(names.length ? 'connect.waiting_file' : 'connect.waiting_any'))}</div></div>`;
  const result = (title, what) => `<div class="s3p-wait is-ok" role="status">${ico('check-circle')}<div><b>${esc(title)}</b> ${esc(what)}</div></div>`;

  /** The newest file sent since the window opened: the proof the program writes where it should. */
  async function newest() {
    for (const bucket of names.slice(0, BUCKETS_SHOWN)) {
      const { objects } = await ctx.api.objects(bucket, { limit: 200 });
      const file = objects.filter((o) => Number(o.modifiedAtMs) >= since).sort((a, b) => Number(b.modifiedAtMs) - Number(a.modifiedAtMs))[0];
      if (file) return { bucket, key: file.key, at: Number(file.modifiedAtMs) };
    }
    return null;
  }

  async function look(w) {
    try {
      const [keys, file] = await Promise.all([ctx.api.keys(), newest().catch(() => null)]);
      if (!w.open) return;
      const at = keys.find((k) => k.accessKeyId === key.accessKeyId)?.lastUsedAtMs;
      // Every node knows only the uses it has served, so this page may hear of the file alone: it is then said as what it is.
      const used = at != null && Number(at) > before;
      const what = file ? { name: file.key, time: fmtTime(file.at) } : null;
      const says = file ? (used ? result(T('connect.works'), T('connect.wrote', what)) : result(T('connect.arrived'), T('connect.arrived_text', what)))
        : used && !seen ? result(T('connect.works'), T('connect.came', { time: fmtTime(Number(at)) })) : '';
      if (says) patchHtml(w.role('state'), says);
      if (file && !seen) w.footer(closeBtn() + btn(T('connect.see'), { variant: 'primary', act: 'see' }));
      seen = file || seen;
    } catch {
      // The next look may get through; the values above are right either way.
    }
    if (w.open) timer = setTimeout(() => look(w), LOOK_MS);
  }

  openWindow({
    title: T('ready.program'), subtitle: key.name, icon: 'link',
    body: `${text(T(later ? 'connect.text_later' : 'connect.text'))}${address ? copyRow(T('connect.address'), address.url) : text(T('connect.no_address'))}
      ${names.slice(0, BUCKETS_SHOWN).map((b) => copyRow(T('connect.bucket'), b)).join('')}${names.length > BUCKETS_SHOWN ? text(T('connect.more_buckets', { n: names.length - BUCKETS_SHOWN })) : ''}${copyRow(T('secret.id'), key.accessKeyId)}
      ${address ? disclosure(T('connect.more'), vrows(
    vrow(T('connect.region'), mono(address.region)), vrow(T('connect.path_style'), esc(T(store.pathStyle ? 'connect.on' : 'connect.off'))),
    vrow(T('connect.certificate'), btn(T('connect.certificate_get'), { size: 'sm', icon: 'download', act: 'certificate' })), vrow(T('connect.signature'), 'Signature V4'),
  )) : ''}<div data-role="state">${waiting()}</div>`,
    footer: closeBtn(),
    wire(w) { timer = setTimeout(() => look(w), LOOK_MS); },
    onClosed: () => { clearTimeout(timer); ctx.changedKeys?.(); },
    on: {
      async certificate() {
        const { pem } = await ctx.api.ask('CertificateGet', { nodeId: address.nodeId });
        downloadText(`${address.name || 's3'}.pem`, pem, 'application/x-pem-file');
      },
      see(w) {
        w.close();
        ctx.go({ bucket: seen.bucket, key: seen.key });
      },
    },
  });
}
