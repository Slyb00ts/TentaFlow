// ===== File: modules/s3/files.js - the files of a bucket or a folder, and sending new ones =====

import { patchKeyedList, setAttr, setRowsIfChanged, setText } from '/js/lib/dom-patch.js';
import { T, fileIcon, fileName, fmtList, fmtNumber, fmtSize, fmtWhen, folderName, folderOf, pathOf } from '/js/modules/s3/format.js';
import { errorText } from '/js/modules/s3/errors.js';
import { kindCell } from '/js/modules/s3/describe-model.js';
import { allowedAt, guardOf, guardText } from '/js/modules/s3/rights.js';
import { openNewKey } from '/js/modules/s3/key-new.js';
import { partsLeft } from '/js/modules/s3/names-model.js';
import { openPlace } from '/js/modules/s3/names-window.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { canReplace } from '/js/modules/s3/uploads.js';
import { bar, btn, emptyState, errorBox, esc, ico, loading, table, text, warning } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-file-input.js';

/** Rows of transfers drawn at once; a person who picks a thousand files needs the number, not the rows. */
const TRANSFERS_SHOWN = 8;

const lockIcon = (why) => `<span class="s3p-lock" title="${escapeAttr(why)}" role="img" aria-label="${escapeAttr(why)}">${ico('lock')}</span>`;

/** Where a person who may not read the whole bucket can go: folders and single files named in their rights. */
export function placesOf(right) {
  const places = (right?.folders || []).map((f) => (/[*?]/.test(f) ? folderOf(f.slice(0, f.search(/[*?]/))) : f)).filter(Boolean);
  return [...new Set(places)];
}

export function filesSection(ctx, view, first, page) {
  const { prefix } = view;
  const readings = createReadings();
  let bucket = first;
  let query = '';
  let cursors = [null];
  let list = null;
  let unsubscribe = null;
  let dragging = 0;
  /** Sent files that the list does not show yet. */
  let arriving = 0;
  /** Sends that met a file of somebody else under their name; each makes the page read anew once. */
  const met = new Set();
  const place = { instanceId: ctx.api.instanceId, bucket: bucket.name, prefix };
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const canRead = () => allowedAt(bucket.rights.read, prefix);
  const canSend = () => allowedAt(bucket.rights.write, prefix);
  const keepsVersions = () => bucket.info.versioning !== 'off';
  const gone = () => canSend() && keepsVersions() && ctx.showDeleted === true;

  const folderRow = (f, label = folderName(f)) => ({
    name: `<div class="s3p-file">${ico('folder', 'is-dir')}<a href="${escapeAttr(ctx.href({ bucket: bucket.name, prefix: f }))}">${esc(label)}</a></div>`, kind: '', size: '', time: '',
  });
  const fileRow = (o) => {
    const name = fileName(o.key) || o.key;
    const why = guardText(guardOf(o));
    const when = fmtWhen(Number(o.modifiedAtMs));
    return {
      name: `<div class="s3p-file${o.deleted ? ' is-gone' : ''}">${ico(fileIcon(name))}<a href="${escapeAttr(ctx.href({ bucket: bucket.name, key: o.key }))}">${esc(name)}</a>${why ? lockIcon(why) : ''}</div>`,
      kind: o.deleted ? '' : kindCell(o.kind),
      size: esc(fmtSize(o.size)),
      time: esc(o.deleted ? T('files.deleted_at', { when }) : when),
    };
  };
  const columns = () => table('files', [['name', T('files.col_name'), { width: '50%' }], ['kind', T('what.kind')], ['size', T('files.col_size')], ['time', T('files.col_time')]], { empty: T('common.nothing_found') });

  // ---- the way in for somebody with a right to a part of the bucket ----

  function drawPlaces() {
    const places = placesOf(bucket.rights.read);
    if (places.length === 1 && !prefix && places[0].endsWith('/')) { ctx.go({ bucket: bucket.name, prefix: places[0] }, { replace: true }); return; }
    ctx.draw('places', () => `<div class="s3p-bar">${text(places.length ? T('files.places') : T(canSend() ? 'files.write_only' : bucket.manage ? 'files.no_right_manage' : 'files.no_right'))}<span class="s3p-space"></span>${canSend() ? sendButton() : ''}</div>${canSend() ? picker() : ''}<div class="s3p-sends" data-role="sends"></div>${places.length ? columns() : ''}`);
    if (places.length) setRowsIfChanged(at('files'), places.map((p) => (p.endsWith('/') ? folderRow(p, p.slice(0, -1)) : { name: `<div class="s3p-file">${ico(fileIcon(p))}<a href="${escapeAttr(ctx.href({ bucket: bucket.name, key: p }))}">${esc(p)}</a></div>`, kind: '', size: '', time: '' })));
    wire();
  }

  // ---- the list ----

  const sendButton = () => btn(T('files.send'), { variant: 'primary', icon: 'upload', act: 'send' });
  const picker = () => `<tf-file-input multiple hidden data-role="picker" label="${escapeAttr(T('files.send'))}"></tf-file-input>`;

  function skeleton() {
    const path = bucket.manage && prefix
      ? `<nav class="s3p-path" aria-label="${escapeAttr(T('files.path'))}">${[{ name: bucket.name, prefix: '' }, ...pathOf(prefix)].map((f, i, all) => (i === all.length - 1 ? `<b>${esc(f.name)}</b>` : `<a href="${escapeAttr(ctx.href({ bucket: bucket.name, prefix: f.prefix }))}">${esc(f.name)}</a>${ico('chevron-right')}`)).join('')}</nav>` : '';
    return `<div class="s3p-bar"><tf-searchbox data-role="search" value="${escapeAttr(query)}" placeholder="${escapeAttr(T('files.search'))}"></tf-searchbox><span class="s3p-space"></span>
        ${canSend() && keepsVersions() ? `<span class="s3-switch"><tf-toggle data-role="deleted"${ctx.showDeleted ? ' checked' : ''} aria-label="${escapeAttr(T('files.show_deleted'))}"></tf-toggle><span>${esc(T('files.show_deleted'))}</span></span>` : ''}${canSend() ? sendButton() : ''}</div>
      ${canSend() ? picker() : ''}${path}
      <div class="s3p-sends" data-role="sends"></div>
      <div data-role="list">${loading()}</div>
      <nav class="s3p-pager" data-role="pager" aria-label="${escapeAttr(T('pager.label'))}" hidden>${btn(T('pager.prev'), { act: 'prev', size: 'sm', variant: 'ghost', icon: 'chevron-left' })}<span data-role="page-no" aria-live="polite"></span>${btn(T('pager.next'), { act: 'next', size: 'sm', variant: 'ghost' })}</nav>`;
  }

  function wire() {
    const search = at('search');
    if (search && !search.__wired) {
      search.__wired = true;
      search.addEventListener('search', (e) => { query = e.detail.value || ''; cursors = [null]; load(); });
      at('deleted')?.addEventListener('change', (e) => { ctx.showDeleted = e.detail.checked; cursors = [null]; load(); });
    }
    const pick = at('picker');
    if (pick && !pick.__wired) {
      pick.__wired = true;
      pick.addEventListener('change', (e) => { send([...(e.detail?.files || [])]); pick.clear(); });
    }
    drawSends();
  }

  function drawList() {
    const host = at('list');
    const empty = !list.folders.length && !list.objects.length;
    // S3 has no folders of their own: one is listed as a file whose name ends with "/". It is the folder we are in.
    const objects = list.objects.filter((o) => o.key !== prefix);
    if (empty && !query && cursors.length === 1) {
      // The first file is on its way: an invitation to send one would say that it is not.
      const shown = transfers().length || arriving ? 'sending' : 'empty';
      if (host.__shown !== shown) {
        host.__shown = shown;
        host.innerHTML = shown === 'sending' ? '' : emptyState('folder', T('files.none_title'), canSend() ? T('files.none_text') : '', canSend() && bucket.admin && !prefix ? btn(T('ready.program'), { act: 'connect' }) : '');
      }
    } else {
      if (host.__shown !== 'table') { host.__shown = 'table'; host.innerHTML = columns(); }
      setRowsIfChanged(at('files'), [...list.folders.map((f) => folderRow(f)), ...objects.map(fileRow)]);
    }
    const pager = at('pager');
    pager.hidden = cursors.length === 1 && !list.nextCursor;
    setAttr(pager.querySelector('[data-act="prev"]'), 'disabled', cursors.length === 1);
    setAttr(pager.querySelector('[data-act="next"]'), 'disabled', !list.nextCursor);
    setText(at('page-no'), T('pager.page', { n: fmtNumber(cursors.length) }));
  }

  async function load() {
    try {
      const asked = { prefix: prefix + query, view: gone() ? 'latest' : 'current', cursor: cursors.at(-1) };
      const pageNo = cursors.length;
      await readings.read(() => ctx.api.objects(bucket.name, asked), (next) => {
        list = { ...next, pageNo };
        ctx.notice('');
        drawList();
      });
    } catch (err) {
      // What is on the screen stays readable when a later reading fails, unless it is not for this person any more.
      if (list) {
        if (!ctx.lost(err)) ctx.refused(err);
        return;
      }
      const host = at('list');
      host.__shown = 'error';
      host.innerHTML = `<div class="section-card">${errorBox(err, btn(T('common.retry'), { act: 'retry', size: 'sm', icon: 'refresh' }))}</div>`;
    }
  }

  // ---- sending ----

  function send(files) {
    if (!files.length) return;
    const { base, left } = partsLeft(bucket.naming, prefix);
    if (!left.length) { ctx.uploads.add(place, files); return; }
    openPlace({
      bucket: bucket.name, base, left, count: files.length,
      go(to) {
        ctx.uploads.add({ ...place, prefix: to }, files);
        ctx.go({ bucket: bucket.name, prefix: to });
      },
    });
  }

  const transfers = () => ctx.uploads.list({ instanceId: place.instanceId, bucket: place.bucket, prefix });
  const STATE_TEXT = { waiting: 'send.waiting', checking: 'send.checking', finishing: 'send.finishing' };
  const sendKey = (i) => `${i.id}:${i.state}:${i.there?.etag || ''}:${i.restarted}`;

  /** Whose file stands under the name, and what becomes of it when the person agrees. */
  function thereText(i) {
    const { there } = i;
    if (there.hidden) return T('send.exists_hidden');
    const what = { who: there.by, when: fmtWhen(there.when), size: fmtSize(there.size) };
    const { versioning } = bucket.info;
    // Where versions are switched off again only the ones made before that are kept.
    const stays = versioning === 'enabled' || (versioning === 'suspended' && there.versionId !== 'null');
    return [T(there.by ? 'send.exists_by' : 'send.exists', what), there.met ? T('send.met') : '', T(stays ? 'send.old_stays' : 'send.old_goes')].filter(Boolean).join(' ');
  }

  function sendHtml(i) {
    const main = `<div class="s3p-main"><div class="s3p-name">${esc(i.name)}</div>`;
    if (i.state === 'exists') {
      return `<div class="s3p-send" role="group">${ico('warning', 'is-warn')}${main}<div class="s3p-sub">${esc(thereText(i))}</div></div><div class="s3p-act">${canReplace(i) ? btn(T('send.replace'), { act: 'send-go', id: i.id, size: 'sm' }) : ''}${btn(T('send.skip'), { act: 'send-cancel', id: i.id, size: 'sm', variant: 'ghost' })}</div></div>`;
    }
    if (i.state === 'failed') {
      return `<div class="s3p-send" role="group">${ico('alert', 'is-err')}${main}<div class="s3p-sub" role="alert">${esc(errorText(i.error))}</div></div><div class="s3p-act">${i.plan ? btn(T('send.again'), { act: 'send-go', id: i.id, size: 'sm', icon: 'refresh' }) : ''}${btn('', { act: 'send-cancel', id: i.id, size: 'sm', variant: 'ghost', icon: 'close', aria: T('send.forget_what', { name: i.name }), title: T('send.forget') })}</div></div>`;
    }
    return `<div class="s3p-send" role="group">${ico('upload')}${main}<div class="s3p-sub" data-sent="${i.id}"></div>${i.restarted ? `<div class="s3p-sub">${esc(T('send.restarted'))}</div>` : ''}${bar(0, 'accent', { id: i.id })}</div>${btn(T('send.cancel'), { act: 'send-cancel', id: i.id, size: 'sm', aria: T('send.cancel_what', { name: i.name }) })}</div>`;
  }

  function drawSends() {
    const host = at('sends');
    if (!host) return;
    const mine = transfers();
    const open = mine.filter((i) => i.state !== 'done');
    // What needs the person stands first; the rest in the order it was picked.
    const asks = open.filter((i) => i.state === 'exists' || i.state === 'failed');
    const shown = [...asks, ...open.filter((i) => !asks.includes(i))].slice(0, TRANSFERS_SHOWN);
    const rows = shown.map((i) => ({ key: sendKey(i), html: sendHtml(i) }));
    // A file that came under the same name meanwhile: the list and the room show it, not what was there at the opening.
    const came = open.filter((i) => i.state === 'exists' && i.there?.met && !met.has(i.id));
    if (came.length) {
      for (const i of came) met.add(i.id);
      page.changed();
      if (list && at('list')) load();
    }
    const existing = open.filter((i) => i.state === 'exists').length;
    const replaceable = open.filter(canReplace).length;
    if (existing > 1) rows.unshift({ key: `all:${existing}:${replaceable}`, html: `<div class="s3p-act">${replaceable > 1 ? btn(T('send.replace_all', { n: replaceable }), { act: 'send-all', size: 'sm' }) : ''}${btn(T('send.skip_all'), { act: 'skip-all', size: 'sm', variant: 'ghost' })}</div>` });
    if (open.length > shown.length) rows.push({ key: 'more', html: `<div class="s3p-sub">${esc(T('send.more', { n: open.length - shown.length }))}</div>` });
    patchKeyedList(host, rows);
    host.hidden = rows.length === 0;
    for (const i of shown) {
      setAttr(host.querySelector(`[data-bar="${i.id}"]`), 'value', String(i.size ? Math.floor((i.sent / i.size) * 100) : 0));
      setText(host.querySelector(`[data-sent="${i.id}"]`), STATE_TEXT[i.state] ? T(STATE_TEXT[i.state]) : T('send.sent_of', { sent: fmtSize(i.sent), size: fmtSize(i.size) }));
    }
    const done = mine.filter((i) => i.state === 'done');
    if (done.length) {
      ctx.said(done.length === 1 ? T('send.done_one', { name: done[0].name }) : T('send.done', { n: done.length }));
      // The room the bucket takes has changed with the list.
      arriving += 1;
      page.changed().finally(() => { arriving -= 1; if (readings.open && list && at('list')) drawList(); });
      ctx.uploads.forget({ instanceId: place.instanceId, bucket: place.bucket, prefix });
      return;
    }
    if (list && at('list')) drawList();
  }

  const item = (id) => ctx.uploads.list({ id: Number(id) })[0];
  const acts = {
    send: () => at('picker')?.open(),
    connect: () => openNewKey(ctx, { bucket: bucket.name }),
    prev: () => { cursors = cursors.slice(0, -1); load(); },
    next: () => { if (list?.nextCursor && list.pageNo === cursors.length) { cursors = [...cursors, list.nextCursor]; load(); } },
    'send-go': (b) => { const i = item(b.dataset.id); if (i) ctx.uploads.go(i); },
    'send-cancel': (b) => { const i = item(b.dataset.id); if (i) ctx.uploads.cancel(i); },
    'send-all': () => transfers().filter(canReplace).forEach((i) => ctx.uploads.go(i)),
    'skip-all': () => transfers().filter((i) => i.state === 'exists').forEach((i) => ctx.uploads.cancel(i)),
  };
  const onClick = (e) => {
    const b = e.target.closest?.('[data-act]');
    if (b && !b.hasAttribute('disabled')) acts[b.dataset.act]?.(b);
  };

  // ---- files dropped on the page ----

  const carriesFiles = (e) => canSend() && [...(e.dataTransfer?.types || [])].includes('Files');
  const overlay = (on) => ctx.root.classList.toggle('is-dropping', on);
  const onDragEnter = (e) => { if (carriesFiles(e)) { e.preventDefault(); dragging += 1; overlay(true); } };
  const onDragOver = (e) => { if (carriesFiles(e)) e.preventDefault(); };
  const onDragLeave = (e) => { if (carriesFiles(e)) { dragging = Math.max(0, dragging - 1); if (!dragging) overlay(false); } };
  const onDrop = (e) => {
    if (!carriesFiles(e)) return;
    e.preventDefault();
    dragging = 0;
    overlay(false);
    // A dropped folder arrives as a file without content; sending it would make an empty file of that name.
    const entries = [...e.dataTransfer.items].filter((i) => i.kind === 'file').map((i) => ({ dir: i.webkitGetAsEntry?.()?.isDirectory === true, file: i.getAsFile() }));
    const folders = entries.filter((x) => x.dir).map((x) => x.file?.name).filter(Boolean);
    ctx.notice(folders.length ? warning(T('send.no_folders', { n: folders.length, list: fmtList(folders) })) : '');
    send(entries.filter((x) => !x.dir && x.file).map((x) => x.file));
  };
  const onRoot = [['dragenter', onDragEnter], ['dragover', onDragOver], ['dragleave', onDragLeave], ['drop', onDrop]];

  function open() {
    if (!canRead()) { drawPlaces(); return undefined; }
    ctx.draw('files', skeleton);
    wire();
    return load();
  }

  return {
    start() {
      ctx.body.addEventListener('click', onClick);
      for (const [name, cb] of onRoot) ctx.root.addEventListener(name, cb);
      unsubscribe = ctx.uploads.subscribe(drawSends);
      return open();
    },
    update(next) {
      const same = JSON.stringify([next.rights, next.info.versioning]) === JSON.stringify([bucket.rights, bucket.info.versioning]);
      bucket = next;
      if (same) return;
      if (!canRead()) list = null;
      ctx.redraw();
      open();
    },
    async refresh() {
      if (list && canRead()) await load();
    },
    stop() {
      readings.stop();
      unsubscribe?.();
      overlay(false);
      ctx.body.removeEventListener('click', onClick);
      for (const [name, cb] of onRoot) ctx.root.removeEventListener(name, cb);
    },
  };
}
