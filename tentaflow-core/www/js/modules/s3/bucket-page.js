// ===== File: modules/s3/bucket-page.js - the frame of one bucket: its name, state and tabs =====

import { T, folderName, pathOf } from '/js/modules/s3/format.js';
import { brokenRules } from '/js/modules/s3/errors.js';
import { byAction } from '/js/modules/s3/rights.js';
import { SECTIONS } from '/js/modules/s3/routes.js';
import { roomText, stateOf } from '/js/modules/s3/bucket-model.js';
import { bucketNote, stateChip } from '/js/modules/s3/buckets.js';
import { filesSection } from '/js/modules/s3/files.js';
import { sentSection } from '/js/modules/s3/sent.js';
import { accessSection, openRepair } from '/js/modules/s3/access.js';
import { protectionSection } from '/js/modules/s3/protection.js';
import { settingsSection } from '/js/modules/s3/settings.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { btn, errorBox, esc } from '/js/modules/s3/ui.js';

const DRAW = { files: filesSection, transfers: sentSection, access: accessSection, protection: protectionSection, settings: settingsSection };

/** `{ rights, manage, naming }`: what this person may do in a bucket now, and how files they send have to be named. */
export async function readRights(ctx, name) {
  const { rights: list, naming } = await ctx.api.rights(name);
  const rights = byAction(list);
  return { rights, manage: rights.settings?.allowed === true, naming };
}

/**
 * `{ name, info, rights, manage, naming, admin, store, projects }` of one bucket, as the server lets this person see it.
 * A section draws from it until `update` gives it a newer one.
 */
export async function readBucket(ctx, name) {
  const [store, may, own] = await Promise.all([ctx.store(), readRights(ctx, name), ctx.api.bucketList()]);
  const mine = own.buckets.find((b) => b.name === name);
  const info = mine || (await ctx.api.shared()).buckets.find((b) => b.name === name) || { name, homeNode: '', versioning: 'off' };
  const projects = info.projectId ? await ctx.projects() : [];
  return { name, info, ...may, admin: store.admin, store, projects };
}

/** The frame around every section of a bucket. A reader has no tabs: a folder is then the page itself. */
export function bucketFrame(ctx, bucket, view) {
  const { name, info } = bucket;
  if (bucket.manage) {
    ctx.frame({
      crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [name]],
      title: `${esc(name)} ${stateChip(stateOf(info, bucket.store), bucket.store.admin)}`,
      sub: [bucketNote(info, bucket.projects), roomText(info)].filter(Boolean).map((s) => `<span>${esc(s)}</span>`).join('<span aria-hidden="true">·</span>'),
      tabs: SECTIONS.map((id) => [id, T(`section.${id}`)]), active: view.section,
    });
    return;
  }
  const path = pathOf(view.prefix);
  const here = path.at(-1);
  ctx.frame({
    crumbs: [[T('tab.buckets'), { tab: 'buckets' }], ...(here ? [[name, { bucket: name }], ...path.slice(0, -1).map((f) => [f.name, { bucket: name, prefix: f.prefix }]), [here.name]] : [[name]])],
    title: esc(here ? folderName(view.prefix) : name),
    sub: esc(here ? T('files.folder_in', { bucket: name }) : bucketNote(info)),
  });
}

export function bucketPage(ctx, view) {
  const readings = createReadings();
  let section = null;
  let bucket = null;
  const onClick = (e) => {
    if (e.target.closest?.('[data-act="repair"]')) openRepair(ctx, view.bucket);
  };

  /** Reads the bucket and hands it to `use`, unless a newer reading began or the page was left. */
  const read = (use) => readings.read(() => readBucket(ctx, view.bucket), (next) => {
    ctx.buckets.set(view.bucket, next);
    use(next);
  });

  function open() {
    bucketFrame(ctx, bucket, view);
    const name = bucket.manage ? view.section : 'files';
    section = DRAW[name](ctx, { ...view, section: name }, bucket, {
      /** After a change of the bucket itself: its header, limit and rights are read anew. */
      changed: () => ctx.reread(async () => { if (await renew()) await section.refresh?.(); }),
    });
    return section.start();
  }
  const take = (next) => { bucket = next; bucketFrame(ctx, bucket, view); };
  /** The bucket read anew; who may no longer manage it, or may from now on, gets the page drawn for them. */
  async function renew() {
    const { manage } = bucket;
    if (!(await read(take))) return false;
    if (bucket.manage === manage) section.update?.(bucket);
    else {
      section.stop?.();
      if (manage) ctx.closeWindows();
      ctx.redraw();
      await open();
    }
    return true;
  }

  async function failed(err) {
    ctx.buckets.delete(view.bucket);
    const { admin } = await ctx.store().catch(() => ({ admin: false }));
    ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [view.bucket]], title: esc(view.bucket) });
    // Rules that do not read let nobody in; the way out of that stands right here.
    if (admin && brokenRules(err)) {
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
          await renew();
        } catch (err) {
          section.stop?.();
          section = null;
          await failed(err);
        }
        await drawn;
        return;
      }
      ctx.frame({ crumbs: [[T('tab.buckets'), { tab: 'buckets' }], [view.bucket]], title: esc(view.bucket) });
      ctx.busy();
      try {
        if (await read((next) => { bucket = next; })) await open();
      } catch (err) {
        await failed(err);
      }
    },
    async refresh() {
      if (!section) return;
      const read = await ctx.reread(async () => {
        // Rights come and go while the page is open, and the page is drawn by them.
        const known = ctx.buckets.has(view.bucket);
        const told = ({ rights, naming }) => JSON.stringify([rights, naming]);
        const same = known && told(await readRights(ctx, view.bucket)) === told(bucket);
        if (!same && readings.open) await renew();
      });
      if (read && readings.open) await section.refresh?.();
    },
    unsaved: () => section?.unsaved?.() || false,
    stop() {
      readings.stop();
      section?.stop?.();
      ctx.body.removeEventListener('click', onClick);
    },
  };
}
