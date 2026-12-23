// ===== File: modules/s3/file-page.js - one file: a look at it, its protection, its versions and what can be done with it =====

import { I18n } from '/js/i18n.js';
import { assess, assessFormer, assessmentChip, assessmentLink, entryOf, seesAssessments } from '/js/modules/data-assessment.js';
import { T, fileIcon, fileName, fmtDay, fmtNumber, fmtSize, fmtTimeAmong, fmtWhen, fmtWhenAmong, folderOf, isPicture, isText, isUnreachable, pathOf, TEXT_MAX } from '/js/modules/s3/format.js';
import { errorText, isClosed, localError, reasonCode } from '/js/modules/s3/errors.js';
import { fileButtons, guardOf, guardText } from '/js/modules/s3/rights.js';
import { readBucket, readRights } from '/js/modules/s3/bucket-page.js';
import { linkToShown, openDelete, openLink, openProtection, openPurge } from '/js/modules/s3/file-windows.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { KEEP_DAYS, fieldLabel, fits, kindText, kindWhy, valueOf, valueText } from '/js/modules/s3/describe-model.js';
import { openDescription, openHistory } from '/js/modules/s3/describe-window.js';
import { fileText } from '/js/modules/s3/keep-model.js';
import { openFileTerm } from '/js/modules/s3/keep-window.js';
import { btn, card, chip, common, copyText, disclosure, esc, hint, ico, item, list, mono, tag, text, textHtml, vrow, vrows, warning, whyOff } from '/js/modules/s3/ui.js';

const OBJECT_TAGS_MAX = 10;
/** How long the storage may take to give a short text. */
const TEXT_MS = 20_000;

/** The bytes of an answer, `null` when there are more than `max`: a file kept packed is unpacked by the browser, to any size. */
async function bytesUpTo(answer, max) {
  const reader = answer.body.getReader();
  const bytes = new Uint8Array(max);
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return bytes.subarray(0, size);
    if (size + value.length > max) { await reader.cancel(); return null; }
    bytes.set(value, size);
    size += value.length;
  }
}

/** UTF-8 as text with the line ends of a page, `null` for bytes that are anything else. */
function plainText(bytes) {
  try {
    const content = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    return content.includes('\0') ? null : content.replace(/\r\n?/g, '\n');
  } catch {
    return null;
  }
}

export function filePage(ctx, view) {
  const { bucket: bucketName, key, version, write } = view;
  const name = fileName(key) || key;
  const folder = folderOf(key);
  const readings = createReadings();
  let bucket = null;
  let file = null;
  let versions = null;
  let picture = null;
  let pictureOf = '';
  /** What a click has read: `{ of, content }`, or `{ of, why }` when it is no text to show. Kept by this page alone. */
  let look = null;
  let account = null;

  const home = { bucket: bucketName, prefix: folder };

  const readFile = () => ctx.api.head(bucketName, key, version, write);
  /** The bucket may be known from a page before this one; what may be done in it is asked every time. */
  async function readPlace() {
    const known = ctx.buckets.get(bucketName);
    return known ? { ...known, ...await readRights(ctx, bucketName) } : readBucket(ctx, bucketName);
  }
  /** A list opened further than its first page stays so for as long as that page is the same. */
  function longest(first) {
    const page = first.versions.length;
    const further = first.nextCursor && versions?.versions.length > page;
    return further && JSON.stringify(versions.versions.slice(0, page)) === JSON.stringify(first.versions) ? versions : first;
  }
  async function read() {
    const [place, head, all, who] = await Promise.allSettled([readPlace(), readFile(), ctx.api.versions(bucketName, key), ctx.account()]);
    for (const needed of [place, head]) if (needed.status === 'rejected') throw needed.reason;
    return {
      bucket: place.value,
      file: head.value,
      // Somebody who may not see versions still sees the file.
      versions: all.status === 'fulfilled' ? longest(all.value) : null,
      account: who.status === 'fulfilled' ? who.value : null,
    };
  }

  // ---- drawing ----

  const entry = () => file.entry;
  /** Which content an entry stands for. */
  const contentOf = (e) => `${e.versionId}:${e.etag}`;
  const isOld = () => Boolean(version || write) && !entry().latest && !entry().deleted;
  const buttons = () => {
    const all = fileButtons(bucket.rights, entry(), { old: isOld() });
    // Only a program can ask for a name a browser folds away.
    const off = isUnreachable(key) ? T('error.unreachable_name') : '';
    for (const b of ['download', 'link']) if (all[b] && off) all[b] = { off };
    return all;
  };

  function frame() {
    const e = entry();
    const b = buttons();
    const when = Number(e.modifiedAtMs);
    // Two versions of one minute are told apart by their seconds, here as on the list.
    const times = (versions?.versions || []).filter((v) => !v.deleted).map((v) => Number(v.modifiedAtMs));
    const why = [];
    const button = (what, label, o) => { if (!b[what]) return ''; why.push(b[what].off); return btn(label, { act: what, off: b[what].off, ...o }); };
    const actions = e.deleted
      ? button('restore', T('file.restore'), { variant: 'primary', icon: 'restore' }) + button('purge', T('file.purge'), { icon: 'trash' })
      : isOld()
        ? button('restore', T('file.restore_version'), { variant: 'primary', icon: 'restore' }) + button('download', T('file.download'), { icon: 'download' }) + button('remove', T('file.remove_version'), { icon: 'trash' })
        : button('download', T('file.download'), { variant: 'primary', icon: 'download' }) + button('link', T('file.link'), { icon: 'link' }) + button('remove', common('delete'), { icon: 'trash' });
    // A greyed button says why beside it: a phone has no tooltip.
    ctx.frame({
      crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [bucketName, { bucket: bucketName }], ...pathOf(folder).map((f) => [f.name, { bucket: bucketName, prefix: f.prefix }]),
        ...(isOld() ? [[name, { bucket: bucketName, key }], [T('file.version_from', { time: fmtTimeAmong(when, times) })]] : [[name]])],
      title: `${esc(name)}${e.deleted ? ` ${chip('neutral', T('file.deleted'))}` : isOld() ? ` ${chip('neutral', T('file.old_version'))}` : ''}`,
      sub: esc((e.deleted ? [fmtSize(e.size)] : [fmtSize(e.size), fmtWhenAmong(when, times), e.byName]).filter(Boolean).join(', ')),
      actions: actions + whyOff(why),
    });
  }

  function deletedCard() {
    const e = entry();
    const d = e.deleted;
    const said = [
      d.byName ? T('gone.who', { name: d.byName }) : '',
      !d.lastVersionId ? T('gone.nothing_left') : d.restorableUntilMs ? T('gone.until', { day: fmtDay(Number(d.restorableUntilMs)) }) : T('gone.any_time'),
    ].filter(Boolean).join(' ');
    return card('trash', T('gone.title', { when: fmtWhen(Number(e.modifiedAtMs)) }), text(said));
  }

  function protectionCard() {
    const guard = guardOf(entry());
    const canChange = buttons().protect && bucket.info.objectLock;
    const says = guardText(guard);
    const body = says ? `<p class="s3p-text s3p-lockline">${ico('lock')}<b>${esc(says)}</b></p>`
      : !guard.known ? text(T('protect.unknown'))
        : textHtml(`${esc(T(isOld() ? 'protect.none_version' : 'protect.none'))}${bucket.manage && !bucket.info.objectLock ? ` <a class="s3p-link" href="${ctx.href({ bucket: bucketName, section: 'protection' })}">${esc(T('protect.where'))}</a>` : ''}`);
    return card('shield', T('protect.card'), body, canChange ? btn(T('common.change'), { size: 'sm', act: 'protect', aria: T('protect.title') }) : '');
  }

  /** How long the file stays. An earlier version has no time of its own: the bucket says how long those are kept. */
  function keepCard() {
    if (isOld()) return '';
    const { keeping, expiresAtMs } = file;
    if (!keeping) {
      const where = bucket.manage && !expiresAtMs ? ` <a class="s3p-link" href="${ctx.href({ bucket: bucketName, section: 'settings' })}">${esc(T('keep.where'))}</a>` : '';
      return card('clock', T('keep.card'), textHtml(esc(expiresAtMs ? T('keep.file_delete', { day: fmtDay(Number(expiresAtMs)) }) : T('keep.file_forever')) + where));
    }
    const late = keeping.dueMs != null && Number(keeping.dueMs) <= Date.now();
    const why = late && keeping.problem ? `<div class="s3p-hint is-warn">${esc(errorText({ reason: keeping.problem }))}</div>` : '';
    return card('clock', T('keep.card'), text(fileText(keeping)) + why, buttons().describe ? btn(T('common.change'), { size: 'sm', act: 'keep', aria: T('keep.title') }) : '');
  }

  /** What the file is, told from its content, and what people and programs say about it. */
  function describeCard() {
    const { kind } = entry();
    const filled = file.fields.map((f) => [f, valueOf(file.metadata, f)]).filter(([, v]) => v);
    const can = buttons().describe;
    const rows = [
      kind ? vrow(T('what.kind'), esc(kindText(kind)), { hint: kindWhy(kind) }) : '',
      ...filled.map(([f, v]) => vrow(fieldLabel(f), esc(valueText(f, v)), { hint: fits(f, v) ? '' : T('describe.odd') })),
    ].filter(Boolean);
    const none = file.fields.length && !filled.length ? text(T('describe.none')) : '';
    if (!rows.length && !none) return '';
    return card('tag', T('describe.card'), `${rows.length ? vrows(...rows) : ''}${none}${file.fields.length ? `<div class="s3p-act">${btn(T('describe.history'), { size: 'sm', variant: 'ghost', act: 'history' })}</div>` : ''}`,
      can && file.fields.length ? btn(T('common.change'), { size: 'sm', act: 'describe', aria: T('describe.title') }) : '');
  }

  function versionsCard() {
    if (!versions) return '';
    const kept = versions.versions.filter((v) => !v.deleted);
    const times = kept.map((v) => Number(v.modifiedAtMs));
    const old = kept.filter((v) => !v.latest);
    const more = versions.nextCursor ? `<div class="s3p-act">${btn(T('file.more_versions'), { size: 'sm', variant: 'ghost', act: 'more-versions' })}</div>` : '';
    if (!old.length && !more) return '';
    return card('history', T('file.versions'), list(...old.map((v) => item({
      name: fmtWhenAmong(Number(v.modifiedAtMs), times),
      sub: [fmtSize(v.size), v.byName, guardText(guardOf(v)) || (v.removedAtMs ? T('file.gone_on', { day: fmtDay(Number(v.removedAtMs)) }) : '')].filter(Boolean).join(', '),
      href: ctx.href({ bucket: bucketName, key, version: v.versionId }),
    }))) + more);
  }

  /** Only for whoever may read the data catalogue; nobody else learns that there is an assessment. */
  const assessed = () => Boolean(file.catalogue) && seesAssessments(account);
  const assessmentCard = () => (assessed() ? card('database', I18n.t('data_assessment.column'), '<div data-role="assessment"></div>') : '');
  async function showAssessment() {
    if (!assessed()) return;
    const { bucketId, nativeId, sourceVersion } = file.catalogue;
    const former = isOld();
    const asked = { id: nativeId, version: sourceVersion };
    const known = former ? await assessFormer(account, 's3_object', bucketId, asked)
      : entryOf(await assess(account, 's3_object', bucketId, [asked]), nativeId);
    const host = ctx.body.querySelector('[data-role="assessment"]');
    // The file may have been written anew, or the page left, while the catalogue answered.
    if (!readings.open || !host || file?.catalogue?.sourceVersion !== sourceVersion || isOld() !== former) return;
    const key = JSON.stringify(known);
    if (host.dataset.shown === key) return;
    host.dataset.shown = key;
    host.innerHTML = `<div class="s3p-act">${assessmentChip(known)}</div>${former && known.state === 'absent' ? hint(I18n.t('data_assessment.former')) : ''}`;
    const link = assessmentLink(account, () => known, { labelled: true });
    if (link) host.firstElementChild.append(link);
  }

  function details() {
    const e = entry();
    const canTag = buttons().tags;
    const pairs = (all) => all.map((m) => `${m.name}: ${m.value}`);
    return disclosure(T('common.tech'), vrows(
      vrow(T('tech.type'), esc(file.contentType || T('common.none'))),
      file.tags ? vrow(T('tech.tags'), file.tags.length ? pairs(file.tags).map(tag).join('') : esc(T('common.none')), { action: canTag ? btn(T('common.change'), { size: 'sm', act: 'tags', aria: T('tags.title') }) : '' }) : '',
      file.metadata.length ? vrow(T('tech.metadata'), file.metadata.map((m) => `<div>${mono(`x-amz-meta-${m.name}: ${m.value}`)}</div>`).join('')) : '',
      file.sha256 ? vrow(T('tech.checksum', { name: 'SHA-256' }), mono(file.sha256)) : '',
      file.checksumHex && file.checksumHex !== file.sha256 ? vrow(T('tech.checksum', { name: file.checksumAlgorithm }), mono(file.checksumHex)) : '',
      file.encryption ? vrow(T('tech.encryption'), esc(T('tech.encrypted'))) : '',
      vrow(T('tech.version'), mono(e.versionId)),
      vrow(T('tech.address'), mono(`s3://${bucketName}/${key}`), { action: btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-address', aria: T('common.copy_what', { what: T('tech.address') }) }) }),
    ), { role: 'details' });
  }

  function draw() {
    const open = ctx.body.querySelector('[data-role="details"]')?.hasAttribute('open');
    frame();
    const e = entry();
    if (look?.of !== contentOf(e)) look = null;
    const drawn = ctx.draw(JSON.stringify([file, versions, buttons(), bucket.manage, bucket.info.objectLock, !e.deleted && assessed()]), () => (e.deleted ? deletedCard()
      : `<div class="s3p-two is-file"><div class="section-card"><div class="s3-preview" data-role="preview"></div>${details()}</div>
        <div class="tb-overview">${keepCard()}${describeCard()}${protectionCard()}${assessmentCard()}${isOld() ? '' : versionsCard()}</div></div>`));
    if (!e.deleted) showAssessment();
    if (!drawn) return;
    if (open) ctx.body.querySelector('[data-role="details"]')?.setAttribute('open', '');
    if (!e.deleted) preview();
  }

  // ---- the look at a picture ----

  const nothing = (inside) => `<div class="s3p-no-preview">${ico(fileIcon(name))}${inside}</div>`;
  const saying = (message) => nothing(`<span>${esc(message)}</span>`);
  const noPreview = () => saying(T(isUnreachable(key) ? 'error.unreachable_name' : 'file.no_preview'));
  async function preview() {
    const host = ctx.body.querySelector('[data-role="preview"]');
    const e = entry();
    const readable = buttons().download && !isUnreachable(key);
    if (!readable || !isPicture(file.contentType, e.size)) {
      if (readable && isText(file.contentType, name)) drawText(host); else host.innerHTML = noPreview();
      return;
    }
    const of = contentOf(e);
    if (pictureOf !== of) {
      try {
        const { links } = await linkToShown(what(), { origin: location.origin });
        const answer = await fetch(links[0].url, { credentials: 'omit' });
        // A picture of another file than the one described beside it is worse than none.
        const etag = answer.headers?.get('ETag')?.replace(/"/g, '');
        if (!answer.ok || (etag && etag !== e.etag)) throw new Error(`preview ${answer.status}`);
        const blob = await answer.blob();
        if (!readings.open || entry().etag !== e.etag) return;
        dropPicture();
        picture = URL.createObjectURL(blob);
        pictureOf = of;
      } catch {
        // The storage's address may not be open to this browser; everything else on the page works.
        if (readings.open && host.isConnected) host.innerHTML = noPreview();
        return;
      }
    }
    if (!host.isConnected) return;
    const img = document.createElement('img');
    img.alt = T('file.preview_of', { name });
    img.src = picture;
    img.addEventListener('error', () => { host.innerHTML = noPreview(); });
    host.replaceChildren(img);
  }
  function dropPicture() {
    if (picture) URL.revokeObjectURL(picture);
    picture = null;
    pictureOf = '';
  }

  // ---- the look at a text ----

  /** Sizes are rounded: a file a few bytes over the limit would read as large as the limit itself, so those are told in bytes. */
  function tooBig(size) {
    const limit = fmtSize(TEXT_MAX);
    return fmtSize(size) === limit ? T('file.text_just_too_big', { size: fmtNumber(size), n: size, max: fmtNumber(TEXT_MAX), limit })
      : T('file.text_too_big', { size: fmtSize(size), limit });
  }
  /** A text is read only after a click, and put on the page as text alone: nothing in it becomes markup or a link. */
  function drawText(host) {
    const size = Number(entry().size);
    if (look?.content == null) {
      host.innerHTML = look ? saying(look.why)
        : !size ? saying(T('file.empty'))
          : size > TEXT_MAX ? saying(tooBig(size))
            : nothing(btn(T('file.show_text'), { act: 'show-text' }));
      return;
    }
    host.innerHTML = `<div class="s3-text">${btn(T('file.hide_text'), { size: 'sm', act: 'hide-text' })}<pre tabindex="0" role="region"></pre></div>`;
    const shown = host.querySelector('pre');
    shown.setAttribute('aria-label', T('file.text_of', { name }));
    shown.textContent = look.content;
  }
  /** Reads the very content the page describes; the storage checks the right to it once more. */
  async function readText() {
    const { etag } = entry();
    // The name makes the server write the link down as it does a download: here a person reads the content.
    const { links } = await linkToShown(what(), { origin: location.origin, downloadName: name });
    let status;
    let bytes;
    try {
      const answer = await fetch(links[0].url, { credentials: 'omit', cache: 'no-store', signal: AbortSignal.timeout(TEXT_MS) });
      status = answer.status;
      if (answer.ok) {
        if (answer.headers.get('ETag')?.replace(/"/g, '') !== etag) status = 404;
        else bytes = await bytesUpTo(answer, TEXT_MAX);
      }
    } catch {
      throw localError('storage_unreachable');
    }
    if (status === 403) throw localError('access_denied');
    if (status === 404) throw localError('object_changed');
    if (bytes === undefined) throw localError('internal', {}, `the storage answered ${status}`);
    if (!bytes) return { why: T('file.text_unpacked', { limit: fmtSize(TEXT_MAX) }) };
    const content = plainText(bytes);
    return content === null ? { why: T('file.not_text') } : { content };
  }
  /** What was read under a right that may be gone leaves the screen; the next click asks the storage again. */
  function hideText() {
    if (!look) return;
    look = null;
    if (file) preview();
  }
  /** The button that was pressed is gone with what stood there: the keyboard stays in the same place. */
  function toPreview() {
    const host = ctx.body.querySelector('[data-role="preview"]');
    if (!host) return;
    host.tabIndex = -1;
    host.focus({ preventScroll: true });
  }

  // ---- doing ----

  const bareFrame = () => ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [bucketName, { bucket: bucketName }], ...pathOf(folder).map((f) => [f.name, { bucket: bucketName, prefix: f.prefix }]), [name]], title: esc(name) });

  async function load() {
    try {
      return await readings.read(read, (next) => {
        ({ bucket, file, versions, account } = next);
        ctx.buckets.set(bucketName, bucket);
        draw();
      });
    } catch (err) {
      hideText();
      if (!file || !ctx.lost(err)) throw err;
      // A new page stands in the place of this one.
      file = null;
      return true;
    }
  }

  /** What a window or a link is about: the file as it is on the screen now, whatever the page reads later. */
  const what = () => ({ api: ctx.api, ctx, bucket, key, name, old: isOld(), ...snapshot({ entry: entry(), file }) });
  const acts = {
    async download() {
      // Where no versions are kept a link follows the name, so the content the catalogue sent here to is looked for once more.
      if (write) await load();
      if (!file) return;
      const { links } = await linkToShown(what(), { downloadName: name });
      const a = document.createElement('a');
      a.href = links[0].url;
      // In a tab of its own: an answer that is no file (a certificate the browser asks about) must not replace this page.
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      a.click();
    },
    async 'show-text'() {
      const of = contentOf(entry());
      const got = await readText();
      if (!readings.open || !file || contentOf(entry()) !== of) return;
      look = { of, ...got };
      await preview();
      toPreview();
    },
    'hide-text'() {
      hideText();
      toPreview();
    },
    link: () => openLink(what()),
    protect: () => openProtection({ ...what(), onSaved: () => act(load) }),
    remove: () => (isOld() ? openPurge({ ...what(), versionIds: [entry().versionId], onDone: () => ctx.go({ bucket: bucketName, key }, { replace: true }), onLeft: purgeLeft })
      : openDelete({ ...what(), onDone: () => ctx.go(home, { replace: true }), onMet: (err) => act(() => { throw err; }) })),
    purge: () => openPurge({ ...what(), versionIds: [], onDone: () => ctx.go(home, { replace: true }), onLeft: purgeLeft }),
    async restore() {
      const answer = await ctx.api.slow('ObjectRestore', { bucket: bucketName, key, versionId: isOld() ? entry().versionId : null });
      ctx.said(answer.done ? T('file.restored', { name }) : T('file.restoring', { name }));
      ctx.go(isOld() ? { bucket: bucketName, key } : home, { replace: true });
    },
    tags() {
      const seen = what();
      const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
      let was = seen.file.tags;
      openTags({
        subtitle: name, tags: was, max: OBJECT_TAGS_MAX,
        async save(tags) {
          const now = await readFile();
          // Labels say what is in a file, so those made for one file are never put on another.
          if (now.entry.versionId !== seen.entry.versionId || now.entry.etag !== seen.entry.etag) { act(load); throw localError('object_changed'); }
          if (!same(now.tags, was)) { was = now.tags; return was; }
          await ctx.api.slow('ObjectTagsSet', { bucket: bucketName, key, versionId: seen.entry.versionId, expectedEtag: seen.entry.etag, tags });
          act(load);
          return null;
        },
        kept: () => { ctx.said(T('met.kept_theirs')); act(load); },
      });
    },
    describe() {
      const seen = what();
      const { fields } = seen.file;
      const filled = (f) => new Map(fields.map((x) => [x.name, valueOf(f.metadata, x)]).filter(([, v]) => v));
      let was = filled(seen.file);
      openDescription({
        subtitle: name, fields, values: was,
        async save(set) {
          const now = await readFile();
          if (now.entry.versionId !== seen.entry.versionId || now.entry.etag !== seen.entry.etag) { act(load); throw localError('object_changed'); }
          const there = filled(now);
          if (JSON.stringify([...there]) !== JSON.stringify([...was])) { was = there; return was; }
          await ctx.api.slow('ObjectDescribe', { bucket: bucketName, key, versionId: seen.entry.versionId, set, expectedEtag: seen.entry.etag });
          act(load);
          return null;
        },
        kept: () => { ctx.said(T('met.kept_theirs')); act(load); },
      });
    },
    keep() {
      const { entry: e, file: seen } = what();
      openFileTerm({
        subtitle: name, keeping: seen.keeping, writtenMs: Number(e.modifiedAtMs),
        async save(days) {
          const value = days == null ? null : days ? String(days) : 'forever';
          await ctx.api.slow('ObjectDescribe', { bucket: bucketName, key, versionId: e.versionId, set: [{ name: KEEP_DAYS, value }], expectedEtag: e.etag });
          act(load);
        },
      });
    },
    async history() {
      openHistory({ subtitle: name, fields: file.fields, changes: await ctx.api.described(bucketName, key) });
    },
    'copy-address': () => copyText(`s3://${bucketName}/${key}`),
    'more-versions': () => readings.read(() => ctx.api.versions(bucketName, key, versions.nextCursor), (next) => {
      versions = { versions: [...versions.versions, ...next.versions], nextCursor: next.nextCursor };
      draw();
    }),
  };
  /** Part of a file stays after a deletion for good: what is left is shown, under what was done. */
  const purgeLeft = (message) => act(async () => {
    await load();
    ctx.notice(warning(message));
  });

  /** One thing at a time, and no reading in the background while a person waits for theirs. */
  let busy = false;
  async function act(work) {
    busy = true;
    try {
      ctx.notice('');
      await work();
    } catch (err) {
      // Somebody was first: the page shows the state that is there now, under the sentence that says nothing was done.
      if (file && (isClosed(err) || reasonCode(err) === 'object_changed')) await load().catch(() => {});
      ctx.refused(err);
    } finally {
      busy = false;
    }
  }
  const onClick = async (e) => {
    const b = e.target.closest?.('[data-act]');
    if (!b || b.hasAttribute('disabled') || busy || !file || !acts[b.dataset.act]) return;
    b.setAttribute('disabled', '');
    await act(acts[b.dataset.act]);
    b.removeAttribute('disabled');
  };

  return {
    async start() {
      ctx.root.addEventListener('click', onClick);
      bareFrame();
      ctx.busy();
      try {
        await load();
      } catch (err) {
        ctx.failed(err);
      }
    },
    async refresh() {
      if (!file || busy) return;
      try {
        await load();
      } catch (err) {
        ctx.refused(err);
      }
    },
    /** The account may see the catalogue's decision now, or no more. */
    reader(me) {
      account = me;
      if (file) draw();
    },
    stop() {
      readings.stop();
      look = null;
      dropPicture();
      ctx.root.removeEventListener('click', onClick);
    },
  };
}
