// ===== File: modules/s3/file-page.js - one file: a look at it, its protection, its versions and what can be done with it =====

import { T, fileIcon, fileName, fmtDay, fmtSize, fmtTime, fmtWhen, folderOf, isPicture, isUnreachable, pathOf } from '/js/modules/s3/format.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { fileButtons, guardOf, guardText } from '/js/modules/s3/rights.js';
import { readBucket } from '/js/modules/s3/bucket-page.js';
import { openDelete, openLink, openProtection, openPurge } from '/js/modules/s3/file-windows.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { btn, card, chip, common, copyText, disclosure, esc, ico, item, list, mono, tag, text, textHtml, vrow, vrows } from '/js/modules/s3/ui.js';

const OBJECT_TAGS_MAX = 10;

export function filePage(ctx, view) {
  const { bucket: bucketName, key, version } = view;
  const name = fileName(key) || key;
  const folder = folderOf(key);
  let alive = true;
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
    const [file_, versions_] = await Promise.allSettled([ctx.api.head(bucketName, key, version), ctx.api.versions(bucketName, key)]);
    // Somebody who may not see versions still sees the file.
    next.versions = versions_.status === 'fulfilled' ? versions_.value : null;
    if (file_.status === 'fulfilled') return { ...next, file: file_.value };
    const top = next.versions?.versions[0];
    if (reasonCode(file_.reason) === 'object_deleted' && !version && top?.deleted) return { ...next, file: { entry: top } };
    throw file_.reason;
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
    const act = (what, label, o) => (b[what] ? btn(label, { act: what, off: b[what].off, ...o }) : '');
    const actions = e.deleted
      ? act('restore', T('file.restore'), { variant: 'primary', icon: 'restore' }) + act('purge', T('file.purge'), { icon: 'trash' })
      : isOld()
        ? act('restore', T('file.restore_version'), { variant: 'primary', icon: 'restore' }) + act('download', T('file.download'), { icon: 'download' }) + act('remove', common('delete'), { icon: 'trash' })
        : act('download', T('file.download'), { variant: 'primary', icon: 'download' }) + act('link', T('file.link'), { icon: 'link' }) + act('remove', common('delete'), { icon: 'trash' });
    ctx.frame({
      crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [bucketName, { bucket: bucketName }], ...pathOf(folder).map((f) => [f.name, { bucket: bucketName, prefix: f.prefix }]),
        ...(isOld() ? [[name, { bucket: bucketName, key }], [T('file.version_from', { time: fmtTime(when) })]] : [[name]])],
      title: `${esc(name)}${e.deleted ? ` ${chip('neutral', T('file.deleted'))}` : isOld() ? ` ${chip('neutral', T('file.old_version'))}` : ''}`,
      sub: esc(e.deleted ? fmtSize(e.size) : `${fmtSize(e.size)}, ${fmtWhen(when)}`),
      actions,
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
        : textHtml(`${esc(T('protect.none'))}${bucket.manage && !bucket.info.objectLock ? ` <a class="s3p-link" href="${ctx.href({ bucket: bucketName, section: 'protection' })}">${esc(T('protect.where'))}</a>` : ''}`);
    return card('shield', T('protect.card'), body, canChange ? btn(T('common.change'), { size: 'sm', act: 'protect', aria: T('protect.title') }) : '');
  }

  function versionsCard() {
    if (!versions) return '';
    const old = versions.versions.filter((v) => !v.latest && !v.deleted);
    const more = versions.nextCursor ? `<div class="s3p-act">${btn(T('file.more_versions'), { size: 'sm', variant: 'ghost', act: 'more-versions' })}</div>` : '';
    if (!old.length && !more) return '';
    return card('history', T('file.versions'), list(...old.map((v) => item({
      name: fmtWhen(Number(v.modifiedAtMs)),
      sub: [fmtSize(v.size), guardText(guardOf(v)) || (v.removedAtMs ? T('file.gone_on', { day: fmtDay(Number(v.removedAtMs)) }) : '')].filter(Boolean).join(', '),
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
        const { links } = await ctx.api.presign(bucketName, key, { versionId: version, origin: location.origin });
        const answer = await fetch(links[0].url, { credentials: 'omit' });
        if (!answer.ok) throw new Error(`preview ${answer.status}`);
        const blob = await answer.blob();
        if (!alive) return;
        dropPicture();
        picture = URL.createObjectURL(blob);
        pictureOf = of;
      } catch {
        // The storage's address may not be open to this browser; everything else on the page works.
        if (alive && host.isConnected) host.innerHTML = noPreview();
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

  async function load() {
    const next = await read();
    if (!alive) return;
    ({ bucket, file, versions } = next);
    draw();
  }

  const what = () => ({ api: ctx.api, bucket, key, name, version: isOld() ? version : null, entry: entry(), file });
  const acts = {
    async download() {
      const { links } = await ctx.api.presign(bucketName, key, { versionId: isOld() ? version : null, downloadName: name });
      const a = document.createElement('a');
      a.href = links[0].url;
      // In a tab of its own: an answer that is no file (a certificate the browser asks about) must not replace this page.
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      a.click();
    },
    link: () => openLink(what()),
    protect: () => openProtection({ ...what(), onSaved: () => load() }),
    remove: () => (isOld() ? openPurge({ ...what(), versionIds: [version], onDone: () => ctx.go({ bucket: bucketName, key }, { replace: true }), ctx })
      : openDelete({ ...what(), ctx, onDone: () => ctx.go(home, { replace: true }) })),
    purge: () => openPurge({ ...what(), versionIds: [], marks: versions?.versions.filter((v) => v.deleted).length, ctx, onDone: () => ctx.go(home, { replace: true }) }),
    async restore() {
      const answer = await ctx.api.slow('ObjectRestore', { bucket: bucketName, key, versionId: isOld() ? version : null });
      ctx.said(answer.done ? T('file.restored', { name }) : T('file.restoring', { name }));
      ctx.go(isOld() ? { bucket: bucketName, key } : home, { replace: true });
    },
    tags: () => openTags({
      subtitle: name, tags: file.tags, max: OBJECT_TAGS_MAX,
      async save(tags) {
        await ctx.api.slow('ObjectTagsSet', { bucket: bucketName, key, versionId: entry().versionId, tags });
        await load();
      },
    }),
    'copy-address': () => copyText(`s3://${bucketName}/${key}`),
    async 'more-versions'() {
      const next = await ctx.api.versions(bucketName, key, versions.nextCursor);
      versions = { versions: [...versions.versions, ...next.versions], nextCursor: next.nextCursor };
      draw();
    },
  };
  let busy = false;
  const onClick = async (e) => {
    const b = e.target.closest?.('[data-act]');
    if (!b || b.hasAttribute('disabled') || busy || !file || !acts[b.dataset.act]) return;
    busy = true;
    b.setAttribute('disabled', '');
    try {
      ctx.notice('');
      await acts[b.dataset.act]();
    } catch (err) {
      if (alive) ctx.refused(err);
    } finally {
      busy = false;
      b.removeAttribute('disabled');
    }
  };

  return {
    async start() {
      ctx.root.addEventListener('click', onClick);
      ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [bucketName, { bucket: bucketName }], ...pathOf(folder).map((f) => [f.name, { bucket: bucketName, prefix: f.prefix }]), [name]], title: esc(name) });
      ctx.busy();
      try {
        await load();
      } catch (err) {
        if (alive) ctx.failed(err);
      }
    },
    async refresh() {
      if (!file || versions?.versions.length > 100) return;
      try {
        await load();
      } catch (err) {
        if (alive) ctx.refused(err);
      }
    },
    stop() {
      alive = false;
      dropPicture();
      ctx.root.removeEventListener('click', onClick);
    },
  };
}
