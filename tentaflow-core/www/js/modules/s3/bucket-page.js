// ===== File: modules/s3/bucket-page.js - the frame of one bucket: its name, state and tabs =====

import { T, folderName, pathOf } from '/js/modules/s3/format.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { byAction } from '/js/modules/s3/rights.js';
import { SECTIONS } from '/js/modules/s3/routes.js';
import { kindOf, roomText, stateOf } from '/js/modules/s3/bucket-model.js';
import { bucketNote, stateChip } from '/js/modules/s3/buckets.js';
import { filesSection } from '/js/modules/s3/files.js';
import { accessSection, openRepair } from '/js/modules/s3/access.js';
import { protectionSection } from '/js/modules/s3/protection.js';
import { settingsSection } from '/js/modules/s3/settings.js';
import { btn, errorBox, esc } from '/js/modules/s3/ui.js';

const DRAW = { files: filesSection, access: accessSection, protection: protectionSection, settings: settingsSection };

/** `{ name, info, rights, manage, admin, store, projects }` of one bucket, as the server lets this person see it. */
export async function readBucket(ctx, name) {
  const [store, rights, own] = await Promise.all([ctx.store(), ctx.api.rights(name), ctx.api.buckets()]);
  const mine = own.find((b) => b.name === name);
  const info = mine || (await ctx.api.shared()).buckets.find((b) => b.name === name) || { name, homeNode: '', versioning: 'off' };
  const may = byAction(rights.rights);
  const manage = may.settings?.allowed === true;
  const projects = info.projectId ? await ctx.projects() : [];
  if (manage && !ctx.kinds.has(name)) ctx.kinds.set(name, kindOf(await ctx.api.config(name).catch(() => null)));
  return { name, info, rights: may, manage, admin: store.admin, store, projects };
}

/** The frame around every section of a bucket. A reader has no tabs: a folder is then the page itself. */
export function bucketFrame(ctx, bucket, view) {
  const { name, info } = bucket;
  if (bucket.manage) {
    ctx.frame({
      crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [name]],
      title: `${esc(name)} ${stateChip(stateOf(info, bucket.store))}`,
      sub: [bucketNote(ctx, info, bucket.projects), roomText(info)].filter(Boolean).map((s) => `<span>${esc(s)}</span>`).join('<span aria-hidden="true">·</span>'),
      tabs: SECTIONS.map((id) => [id, T(`section.${id}`)]), active: view.section,
    });
    return;
  }
  const path = pathOf(view.prefix);
  const here = path.at(-1);
  ctx.frame({
    crumbs: [[T('tab.buckets'), { tab: 'buckets' }], ...(here ? [[name, { bucket: name }], ...path.slice(0, -1).map((f) => [f.name, { bucket: name, prefix: f.prefix }]), [here.name]] : [[name]])],
    title: esc(here ? folderName(view.prefix) : name),
    sub: esc(here ? T('files.folder_in', { bucket: name }) : bucketNote(ctx, info)),
  });
}

export function bucketPage(ctx, view) {
  let alive = true;
  let section = null;
  let bucket = null;
  const onClick = (e) => {
    if (e.target.closest?.('[data-act="repair"]')) openRepair(ctx, view.bucket);
  };

  async function read() {
    const next = await readBucket(ctx, view.bucket);
    ctx.buckets.set(view.bucket, next);
    return next;
  }

  function open() {
    bucketFrame(ctx, bucket, view);
    const name = bucket.manage ? view.section : 'files';
    section = DRAW[name](ctx, { ...view, section: name }, bucket, {
      /** After a change of the bucket itself: its header, limit and rights are read anew. */
      async changed() {
        try {
          const next = await read();
          if (!alive) return;
          bucket = next;
          bucketFrame(ctx, bucket, view);
          await section.refresh?.(bucket);
        } catch (err) {
          if (alive) ctx.refused(err);
        }
      },
    });
    return section.start();
  }

  async function failed(err) {
    const { admin } = await ctx.store().catch(() => ({ admin: false }));
    if (!alive) return;
    ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [view.bucket]], title: esc(view.bucket) });
    // Rules that do not read let nobody in; the way out of that stands right here.
    if (admin && reasonCode(err) === 'settings_unreadable' && err.reason.params?.part === 'policy') {
      ctx.draw('broken', `<div class="section-card">${errorBox(err, btn(T('repair.open'), { act: 'repair', size: 'sm' }))}</div>`);
      return;
    }
    ctx.failed(err);
  }

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      bucket = ctx.buckets.get(view.bucket) || null;
      if (bucket) {
        // Known from a moment ago: the page is drawn at once, and put right when the answer comes.
        const drawn = open();
        try {
          const next = await read();
          if (!alive) return;
          const same = next.manage === bucket.manage;
          bucket = next;
          if (same) bucketFrame(ctx, bucket, view);
          else { section.stop?.(); ctx.redraw(); await open(); }
        } catch (err) {
          if (alive) { section.stop?.(); section = null; await failed(err); }
        }
        await drawn;
        return;
      }
      ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [view.bucket]], title: esc(view.bucket) });
      ctx.busy();
      try {
        bucket = await read();
        if (alive) await open();
      } catch (err) {
        if (alive) await failed(err);
      }
    },
    async refresh() {
      if (section?.refresh && bucket) await section.refresh(bucket);
    },
    unsaved: () => section?.unsaved?.() || false,
    stop() {
      alive = false;
      section?.stop?.();
      ctx.body.removeEventListener('click', onClick);
    },
  };
}
