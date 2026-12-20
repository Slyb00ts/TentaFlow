// ===== File: modules/s3/file-page.js - one file: a look at it, its protection, its versions and what can be done with it =====

import { T, fileIcon, fileName, fmtDay, fmtSize, fmtTimeAmong, fmtWhen, fmtWhenAmong, folderOf, isPicture, isUnreachable, pathOf } from '/js/modules/s3/format.js';
import { localError, reasonCode } from '/js/modules/s3/errors.js';
import { fileButtons, guardOf, guardText } from '/js/modules/s3/rights.js';
import { readBucket } from '/js/modules/s3/bucket-page.js';
import { linkToShown, openDelete, openLink, openProtection, openPurge } from '/js/modules/s3/file-windows.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { btn, card, chip, common, copyText, disclosure, esc, ico, item, list, mono, tag, text, textHtml, vrow, vrows, warning, whyOff } from '/js/modules/s3/ui.js';

const OBJECT_TAGS_MAX = 10;
const GONE = new Set(['no_such_key', 'no_such_version', 'no_such_bucket', 'object_deleted']);

export function filePage(ctx, view) {
  const { bucket: bucketName, key, version } = view;
  const name = fileName(key) || key;
  const folder = folderOf(key);
  const readings = createReadings();
  let bucket = null;
  let file = null;
  let versions = null;
  let picture = null;
  let pictureOf = '';

  const home = { bucket: bucketName, prefix: folder };

  async function read() {
    const next = {};
    next.bucket = ctx.buckets.get(bucketName) || await readBucket(ctx, bucketName);
    ctx.buckets.set(bucketName, next.bucket);
    const [head, all] = await Promise.allSettled([ctx.api.head(bucketName, key, version), ctx.api.versions(bucketName, key)]);
    // Somebody who may not see versions still sees the file.
    next.versions = all.status === 'fulfilled' ? all.value : null;
    if (head.status === 'fulfilled') return { ...next, file: head.value };
    throw head.reason;
  }

  // ---- drawing ----

  const entry = () => file.entry;
  const isOld = () => Boolean(version) && !entry().latest && !entry().deleted;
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

  function details() {
    const e = entry();
    const canTag = buttons().tags;
    const pairs = (all) => all.map((m) => `${m.name}: ${m.value}`);
    return disclosure(T('common.tech'), vrows(
      vrow(T('tech.type'), esc(file.contentType || T('common.none'))),
      file.tags ? vrow(T('tech.tags'), file.tags.length ? pairs(file.tags).map(tag).join('') : esc(T('common.none')), { action: canTag ? btn(T('common.change'), { size: 'sm', act: 'tags', aria: T('tags.title') }) : '' }) : '',
      file.metadata.length ? vrow(T('tech.metadata'), file.metadata.map((m) => `<div>${mono(`x-amz-meta-${m.name}: ${m.value}`)}</div>`).join('')) : '',
      file.checksumHex ? vrow(T('tech.checksum', { name: file.checksumAlgorithm }), mono(file.checksumHex)) : '',
      file.encryption ? vrow(T('tech.encryption'), esc(T('tech.encrypted'))) : '',
      file.expiresAtMs ? vrow(T('tech.expires'), esc(fmtDay(Number(file.expiresAtMs)))) : '',
      vrow(T('tech.version'), mono(e.versionId)),
      vrow(T('tech.address'), mono(`s3://${bucketName}/${key}`), { action: btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-address', aria: T('common.copy_what', { what: T('tech.address') }) }) }),
    ), { role: 'details' });
  }

  function draw() {
    const open = ctx.body.querySelector('[data-role="details"]')?.hasAttribute('open');
    frame();
    const e = entry();
    const drawn = ctx.draw(JSON.stringify([file, versions, bucket.info.objectLock]), () => (e.deleted ? deletedCard()
      : `<div class="s3p-two is-file"><div class="section-card"><div class="s3-preview" data-role="preview"></div>${details()}</div>
        <div class="tb-overview">${protectionCard()}${isOld() ? '' : versionsCard()}</div></div>`));
    if (!drawn) return;
    if (open) ctx.body.querySelector('[data-role="details"]')?.setAttribute('open', '');
    if (!e.deleted) preview();
  }

  // ---- the look at a picture ----

  const noPreview = () => `<div class="s3p-no-preview">${ico(fileIcon(name))}<span>${esc(T(isUnreachable(key) ? 'error.unreachable_name' : 'file.no_preview'))}</span></div>`;
  async function preview() {
    const host = ctx.body.querySelector('[data-role="preview"]');
    const e = entry();
    if (!buttons().download || isUnreachable(key) || !isPicture(file.contentType, e.size)) { host.innerHTML = noPreview(); return; }
    const of = `${e.versionId}:${e.etag}`;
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

  // ---- doing ----

  const bareFrame = () => ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [bucketName, { bucket: bucketName }], ...pathOf(folder).map((f) => [f.name, { bucket: bucketName, prefix: f.prefix }]), [name]], title: esc(name) });

  async function load() {
    try {
      return await readings.read(read, (next) => { ({ bucket, file, versions } = next); draw(); });
    } catch (err) {
      if (!file || !GONE.has(reasonCode(err))) throw err;
      // It was here a moment ago and is not any more: its picture and its buttons would say otherwise.
      file = null;
      bareFrame();
      ctx.failed(err);
      return true;
    }
  }

  /** What a window or a link is about: the file as it is on the screen now, whatever the page reads later. */
  const what = () => ({ api: ctx.api, ctx, bucket, key, name, old: isOld(), ...snapshot({ entry: entry(), file }) });
  /** Somebody was first: the page shows the state that is there now, under the sentence that says nothing was done. */
  const metOther = async (err) => {
    await load();
    ctx.refused(err);
  };
  const acts = {
    async download() {
      const { links } = await linkToShown(what(), { downloadName: name });
      const a = document.createElement('a');
      a.href = links[0].url;
      // In a tab of its own: an answer that is no file (a certificate the browser asks about) must not replace this page.
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      a.click();
    },
    link: () => openLink(what()),
    protect: () => openProtection({ ...what(), onSaved: () => act(load) }),
    remove: () => (isOld() ? openPurge({ ...what(), versionIds: [version], onDone: () => ctx.go({ bucket: bucketName, key }, { replace: true }), onLeft: purgeLeft })
      : openDelete({ ...what(), onDone: () => ctx.go(home, { replace: true }), onMet: (err) => act(() => metOther(err)) })),
    purge: () => openPurge({ ...what(), versionIds: [], onDone: () => ctx.go(home, { replace: true }), onLeft: purgeLeft }),
    async restore() {
      const answer = await ctx.api.slow('ObjectRestore', { bucket: bucketName, key, versionId: isOld() ? version : null });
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
          const now = await ctx.api.head(bucketName, key, version);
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
      if (!file || busy || versions?.versions.length > 100) return;
      try {
        await load();
      } catch (err) {
        ctx.refused(err);
      }
    },
    stop() {
      readings.stop();
      dropPicture();
      ctx.root.removeEventListener('click', onClick);
    },
  };
}
