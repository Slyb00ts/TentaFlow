// ===== File: modules/s3/key-new.js - a new key, its secret, and connecting a program with it =====
//
// The secret arrives once, in the answer that made the key. It is held by the
// open window only: in its field and in the functions of its buttons. Nothing
// of it goes to the page's state, to storage or to the log.

import { T, endOfDay, fmtTime, folderPath, folderShown, isOddFolder, isoDay } from '/js/modules/s3/format.js';
import { isPattern } from '/js/modules/s3/access-model.js';
import { allowedAt, byAction } from '/js/modules/s3/rights.js';
import { keyFile, keyRequest, limitFits, suggestedEnd } from '/js/modules/s3/key-model.js';
import { btn, cancelBtn, check, closeBtn, copyRow, dateField, disclosure, esc, field, ico, input, mark, mono, note, openWindow, seg, select, setting, spacer, text, toggle, vrow, vrows } from '/js/modules/s3/ui.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { downloadText } from '/js/lib/download.js';
import { patchHtml } from '/js/lib/dom-patch.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-multiselect.js';
import '/js/components/tf-tag-input.js';

const LOOK_MS = 3000;
const BUCKETS_SHOWN = 5;
/** Folders opened in one look for the file of a program: it may well write into folders, and a large bucket has many. */
const FOLDERS_A_LOOK = 12;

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
    buckets = await ctx.api.buckets(store.admin);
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
  /** The folders typed for a bucket that the key is not to get into whole, as they were typed. */
  const limits = new Map();
  const places = (w) => chosen(w).map((name) => ({ bucket: name, folders: limits.has(name) ? limits.get(name).filter((f) => f !== '') : null }));
  const on = (w, role) => w.role(role).hasAttribute('checked');
  const offered = (w) => (kindOf(w) === 'project' ? buckets.filter((b) => !store.admin || !b.projectId || b.projectId === value(w, 'project')) : buckets);

  function sync(w) {
    const kind = kindOf(w);
    const program = kind === 'service';
    w.role('project-field').hidden = kind !== 'project';
    for (const el of w.el.querySelectorAll('[data-program]')) el.hidden = !program;
    w.role('what-hint').textContent = T(value(w, 'what') === 'w' ? 'newkey.write_hint' : 'newkey.read_hint');
    warn(w);
    w.sync();
  }

  const exactText = (typed) => (isOddFolder(folderPath(typed)) ? T('where.saved_as', { name: folderShown(folderPath(typed)) }) : '');
  /** One line for every chosen bucket: what a key gets of it is said beside its name, also when it is all. */
  function drawLimits(w) {
    const names = chosen(w);
    w.role('limits').innerHTML = !names.length ? text(T('newkey.folders_none')) : names.map((name) => `<div class="s3p-limit" data-bucket="${escapeAttr(name)}">
      ${select('limit', name, [['all', T('where.whole')], ['some', T('newkey.some_folders')]], limits.has(name) ? 'some' : 'all')}
      ${limits.has(name) ? `${limits.get(name).map((f, i) => `<div><div class="s3p-folder">${input('limit-folder', '', f, { aria: T('newkey.folder_in', { bucket: name }), placeholder: T('where.folder_example') })}${btn('', { act: 'drop-folder', id: String(i), icon: 'trash', variant: 'ghost', aria: T('newkey.folder_remove'), title: T('newkey.folder_remove') })}</div><div class="s3p-hint s3p-exact" data-role="exact" aria-live="polite">${esc(exactText(f))}</div></div>`).join('')}
      <div class="s3p-act">${btn(T('newkey.folder_add'), { act: 'add-folder', size: 'sm', variant: 'ghost', icon: 'plus' })}</div>` : ''}</div>`).join('');
  }
  const bucketOf = (el) => el.closest('[data-bucket]').dataset.bucket;
  function onLimit(w, e) {
    const el = e.target.closest?.('[data-role="limit"], [data-role="limit-folder"]');
    if (!el) return;
    const name = bucketOf(el);
    if (el.dataset.role === 'limit') {
      if (e.type !== 'change' || (el.value === 'some') === limits.has(name)) return;
      if (el.value === 'some') limits.set(name, ['']); else limits.delete(name);
      drawLimits(w);
      return;
    }
    const line = el.closest('.s3p-folder');
    const at = [...line.parentElement.parentElement.querySelectorAll('.s3p-folder')].indexOf(line);
    limits.get(name)[at] = el.value;
    line.nextElementSibling.textContent = exactText(el.value);
    mark(el, e.type === 'change' && isPattern(el.value) ? T('where.folder_wrong') : '');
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
      <div class="field"><label>${esc(T('newkey.what'))}</label>${seg('what', T('newkey.what'), [['r', T('grant.read')], ['w', T('grant.write')]], 'w')}<div class="s3p-hint" data-role="what-hint" aria-live="polite"></div></div>
      <div data-role="narrow" hidden></div>
      ${dateField('until', T('newkey.until'), suggestedEnd(), { min: isoDay(Date.now()), hint: T('newkey.until_hint') })}
      ${disclosure(T('common.more_settings'), `${field(T('newkey.folders'), '<div class="stack" data-role="limits"></div>')}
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
        drawLimits(w);
      };
      offer();
      if (bucket) { list.value = [bucket]; drawLimits(w); }
      w.role('kind').addEventListener('change', () => { offer(); sync(w); });
      w.role('project').addEventListener('change', () => { offer(); sync(w); });
      list.addEventListener('change', () => { drawLimits(w); sync(w); });
      w.role('what').addEventListener('change', () => sync(w));
      for (const type of ['change', 'input']) w.role('limits').addEventListener(type, (e) => onLimit(w, e));
      sync(w);
    },
    ready(w) {
      const kind = kindOf(w);
      // A key for "every bucket I may use" is a person's; a program and a project name theirs.
      const enough = chosen(w).length > 0 || kind === 'user' || (kind === 'service' && on(w, 'create'));
      return value(w, 'name').trim() !== '' && enough && w.role('until').valid && places(w).every(limitFits);
    },
    dirty: (w) => value(w, 'name').trim() !== '',
    on: {
      'add-folder': (w, b) => {
        const name = bucketOf(b);
        limits.get(name).push('');
        drawLimits(w);
        const bucketEl = [...w.el.querySelectorAll('[data-bucket]')].find((x) => x.dataset.bucket === name);
        [...bucketEl.querySelectorAll('.s3p-folder input')].at(-1)?.focus();
      },
      'drop-folder': (w, b) => {
        const name = bucketOf(b);
        limits.get(name).splice(Number(b.dataset.id), 1);
        // Without its last folder the bucket is not open whole: it waits for another one.
        if (!limits.get(name).length) limits.set(name, ['']);
        drawLimits(w);
      },
      async make(w) {
        const until = w.role('until').value;
        const kind = kindOf(w);
        const { key, secret } = await ctx.api.slow('KeyCreate', keyRequest({
          kind, name: value(w, 'name').trim(), projectId: value(w, 'project'), places: places(w), write: value(w, 'what') === 'w',
          addresses: kind === 'service' ? w.role('addresses').tags : [], admin: on(w, 'admin'), create: on(w, 'create'), expiresAtMs: until ? endOfDay(until) : null,
        }));
        const names = chosen(w);
        const writes = value(w, 'what') === 'w';
        w.close();
        ctx.changedKeys?.();
        openSecret(ctx, { key, secret, store, buckets: names.length ? names : null, writes, all: buckets });
      },
    },
  });
}

/** An address that works only on the server itself: a program on another computer will not get through it. */
export function isLoopback(url) {
  let host;
  try { host = new URL(url).hostname; } catch { return false; }
  return host === 'localhost' || host === '[::1]' || host === '::1' || /^127\./.test(host);
}

/**
 * "Klucz ... jest gotowy". `rotated` is the sentence about the old key after
 * an exchange: then there is nothing to connect, only a value to replace.
 */
export function openSecret(ctx, { key, secret, store, buckets = null, writes = true, all = [], rotated = null, onDone = null }) {
  const home = all.find((b) => b.name === buckets?.[0])?.homeNode;
  const address = addressFor(store, home);
  const keep = (e) => { e.preventDefault(); e.returnValue = ''; };
  window.addEventListener('beforeunload', keep);
  const kept = (w) => w.role('kept').hasAttribute('checked');
  const w = openWindow({
    title: T('secret.title', { name: key.name }), icon: 'key',
    body: `${note(`<b>${esc(T('secret.once'))}</b> ${esc(T('secret.once_more'))}`)}
      ${copyRow(T('secret.id'), key.accessKeyId)}${copyRow(T('secret.secret'), secret, { role: 'secret', copy: T('secret.copy_all') })}${rotated ? text(rotated.text) : ''}
      ${check('kept', T('secret.kept'))}<div class="s3p-why" data-role="kept-why">${esc(T('secret.kept_first'))}</div>`,
    footer: btn(T('secret.file'), { icon: 'download', act: 'file' }) + spacer + btn(T(rotated ? 'secret.done' : 'ready.program'), { variant: 'primary', act: 'next', main: true }),
    // The main button waits for the box, and says so in words beside it.
    wire(win) { win.el.addEventListener('change', () => { win.role('kept-why').hidden = kept(win); }); },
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
        if (!rotated) openConnect(ctx, { key, buckets, writes, all, store });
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

/**
 * "Podłącz program": the values to type into it, and what has been seen since.
 * Two facts are watched and neither is taken for the other: the key was used,
 * and a file came. A file of a program bears the name of its key; one sent
 * with a person's key bears the person's, who may have sent it another way.
 */
export function openConnect(ctx, { key, buckets, writes, all, store, later = false }) {
  const since = Date.now();
  const before = key.lastUsedAtMs == null ? 0 : Number(key.lastUsedAtMs);
  const names = buckets || [];
  const home = all.find((b) => b.name === names[0])?.homeNode;
  const address = addressFor(store, home);
  const program = key.kind === 'service';
  let timer = null;
  let seen = null;

  const line = (icon, cls, html) => `<div class="s3p-wait${cls}" role="status">${ico(icon)}<div>${html}</div></div>`;
  const waiting = (first) => line('clock', '', `${first ? `<b>${esc(T('connect.waiting'))}</b> ` : ''}${esc(T(!names.length ? 'connect.waiting_any' : writes ? 'connect.waiting_file' : 'connect.waiting_read'))}`);

  // The store's clock dates both the key and the file; this computer's may differ.
  const ours = (o) => (program ? o.byName === key.name && Number(o.modifiedAtMs) >= Number(key.createdAtMs ?? 0) : Number(o.modifiedAtMs) >= since);
  /** The newest file that came, `file`, and whether the buckets were looked through to the end, `whole`. */
  async function newest() {
    let whole = true;
    for (const bucket of writes ? names.slice(0, BUCKETS_SHOWN) : []) {
      const folders = [''];
      for (let i = 0; i < folders.length && i < FOLDERS_A_LOOK; i += 1) {
        const part = await ctx.api.objects(bucket, { prefix: folders[i] });
        const file = part.objects.filter(ours).sort((a, b) => Number(b.modifiedAtMs) - Number(a.modifiedAtMs))[0];
        if (file) return { file: { bucket, key: file.key, at: Number(file.modifiedAtMs) }, whole };
        folders.push(...part.folders);
        whole &&= !part.nextCursor;
      }
      whole &&= folders.length <= FOLDERS_A_LOOK;
    }
    return { file: null, whole };
  }

  async function look(w) {
    try {
      const [keys, rights, { file, whole }] = await Promise.all([ctx.api.keys(), ctx.api.keyRights([key.accessKeyId]).catch(() => null), newest().catch(() => ({ file: null, whole: false }))]);
      if (!w.open) return;
      const used = Math.max(Number(keys.find((k) => k.accessKeyId === key.accessKeyId)?.lastUsedAtMs ?? 0), rights?.used.get(key.accessKeyId) ?? 0);
      const came = used > before;
      if (file && !seen) w.footer(closeBtn() + btn(T('connect.see'), { variant: 'primary', act: 'see' }));
      seen = file || seen;
      patchHtml(w.role('state'), [
        came ? line('check-circle', ' is-ok', `<b>${esc(T('connect.used', { time: fmtTime(used) }))}</b>`) : '',
        seen ? line(program ? 'check-circle' : 'file', program ? ' is-ok' : '', `<b>${esc(T(program ? 'connect.file_came' : 'connect.file_new', { bucket: seen.bucket, name: seen.key, time: fmtTime(seen.at) }))}</b>${program ? '' : ` ${esc(T('connect.file_maybe'))}`}`) : '',
        // A file that may stand where nobody has looked is not promised to show up here.
        seen || (came && !(writes && names.length && whole)) ? '' : waiting(!came),
      ].join(''));
    } catch {
      // The next look may get through; the values above are right either way.
    }
    if (w.open) timer = setTimeout(() => look(w), LOOK_MS);
  }

  openWindow({
    title: T('ready.program'), subtitle: key.name, icon: 'link',
    body: `${text(T(later ? 'connect.text_later' : 'connect.text'))}${address ? copyRow(T('connect.address'), address.url, { hint: isLoopback(address.url) ? T('connect.loopback') : '' }) : text(T('connect.no_address'))}
      ${names.slice(0, BUCKETS_SHOWN).map((b) => copyRow(T('connect.bucket'), b)).join('')}${names.length > BUCKETS_SHOWN ? text(T('connect.more_buckets', { n: names.length - BUCKETS_SHOWN })) : ''}${copyRow(T('secret.id'), key.accessKeyId)}
      ${address ? disclosure(T('connect.more'), vrows(
    vrow(T('connect.region'), mono(address.region)), vrow(T('connect.path_style'), esc(T(store.pathStyle ? 'connect.on' : 'connect.off'))),
    vrow(T('connect.certificate'), btn(T('connect.certificate_get'), { size: 'sm', icon: 'download', act: 'certificate' })), vrow(T('connect.signature'), 'Signature V4'),
  )) : ''}<div class="stack" data-role="state">${waiting(true)}</div>`,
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
