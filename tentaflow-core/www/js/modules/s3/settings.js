// ===== File: modules/s3/settings.js - "Ustawienia" of a bucket: its limit, cleanup, labels, the advanced ones, and deleting it =====

import { T, fmtList, fmtNumber, fmtSize, limitText, limitUnit, parseSize } from '/js/modules/s3/format.js';
import { roomOf, roomText, nodeOf } from '/js/modules/s3/bucket-model.js';
import { cleanupChanges, cleanupOf, parseDays, withDays } from '/js/modules/s3/cleanup-model.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { openPolicy } from '/js/modules/s3/access.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { bar, btn, cancelBtn, common, copyText, dangerZone, disclosure, dzRow, esc, field, input, mark, metBox, mono, openWindow, retype, retyped, select, tag, text, vrow, vrows } from '/js/modules/s3/ui.js';
import '/js/components/tf-tag-input.js';

const BUCKET_TAGS_MAX = 50;
const READ_METHODS = ['GET', 'HEAD'];
const WRITE_METHODS = ['GET', 'HEAD', 'PUT', 'POST', 'DELETE'];
const CORS_EXPOSED = ['ETag', 'Content-Length', 'x-amz-version-id'];

/** "niedokończone wysyłki po 7 dniach, pliki po 30 dniach" */
export function cleanupText(rules) {
  const c = cleanupOf(rules);
  return [
    c.abortUploadsDays != null ? T('cleanup.uploads', { n: c.abortUploadsDays }) : '',
    c.expireDays != null ? T('cleanup.files', { n: c.expireDays }) : '',
    c.others ? T('cleanup.others', { n: c.others }) : '',
  ].filter(Boolean).join(', ') || T('cleanup.none');
}

const daysText = (n) => (n == null ? T('cleanup.never') : T('lock.days', { n }));
const CHANGED = { noncurrentDays: 'cleanup.changed_versions', abortUploadsDays: 'cleanup.changed_uploads', expireDays: 'cleanup.changed_files' };
/** What somebody else has changed in the cleanup, one sentence each. */
export const cleanupDifferences = (before, after) => cleanupChanges(before, after).map((c) => (c.field === 'others' ? T('cleanup.changed_others', { n: c.after }) : T(CHANGED[c.field], { before: daysText(c.before), after: daysText(c.after) })));

export function settingsSection(ctx, view, first, page) {
  const name = first.name;
  const readings = createReadings();
  let bucket = first;
  let config = null;
  let extra = {};

  const address = () => {
    const url = bucket.store.addresses.find((a) => a.nodeId === bucket.info.homeNode)?.url;
    return url ? `${url.replace(/\/$/, '')}/${name}` : '';
  };
  const change = (act, label) => btn(T('common.change'), { size: 'sm', act, aria: T('common.change_what', { what: label }) });
  const pub = () => {
    const s = extra.security;
    const open = s.policyIsPublic && !s.effectivePublicAccessBlock.restrictPublicBuckets;
    return T(open ? 'settings.keyless_open' : 'settings.keyless_closed');
  };

  function draw() {
    const { info } = bucket;
    const { used, limit, share } = roomOf(info);
    // Only the store's administrator is told the limit and the project; for anybody else they are not "none".
    const told = info.quota !== undefined;
    const room = !told ? T('common.unknown') : !limit ? [roomText(info), T('limit.none')].filter(Boolean).join(', ') : used == null ? fmtSize(limit) : roomText(info);
    const statements = extra.access?.policy ? [].concat(JSON.parse(extra.access.policy).Statement).length : 0;
    const none = esc(T('common.none'));
    const open = ctx.body.querySelector('[data-role="advanced"]')?.hasAttribute('open');
    const rows = [
      vrow(T('limit.room'), `${esc(room)}${share != null ? bar(Math.min(100, share * 100), share >= 0.9 ? 'warning' : 'accent') : ''}`, { hint: told ? '' : T('limit.untold'), action: bucket.admin ? change('limit', T('limit.room')) : '' }),
      vrow(T('cleanup.title'), esc(cleanupText(config.cleanup)), { hint: cleanupOf(config.cleanup).expireDays == null ? T('cleanup.files_stay') : '', action: change('cleanup', T('cleanup.title')) }),
      vrow(T('tags.title'), config.tags.length ? config.tags.map((t) => tag(`${t.name}: ${t.value}`)).join('') : none, { action: change('tags', T('tags.title')) }),
      vrow(T('bucket.node'), esc(nodeOf(info.homeNode, bucket.store).name || T('common.unknown'))),
    ];
    const advanced = [
      extra.access ? vrow(T('bucket.owner'), esc(extra.access.ownerName || T('who.gone'))) : '',
      told ? vrow(T('bucket.project'), esc(info.projectId ? bucket.projects.find((p) => p.id === info.projectId)?.name || info.projectId : T('bucket.no_project')), { action: bucket.admin ? change('project', T('bucket.project')) : '' }) : '',
      extra.access ? vrow(T('policy.title'), esc(statements ? T('policy.count', { n: statements }) : T('common.none')), { action: btn(T('common.open'), { size: 'sm', act: 'policy', aria: T('policy.title') }) }) : '',
      extra.security ? vrow(T('settings.encryption'), esc(T(extra.security.encryption === 'none' ? 'common.off' : 'common.on'))) : '',
      vrow(T('cors.title'), config.cors.length ? esc(fmtList([...new Set(config.cors.flatMap((r) => r.origins))])) : none, { action: change('cors', T('cors.title')) }),
      extra.events ? vrow(T('settings.events'), esc(extra.events.events ? T('settings.events_to', { topic: extra.events.events.topic }) : T('common.off_plural'))) : '',
      extra.security ? vrow(T('settings.keyless'), esc(pub())) : '',
      vrow(T('settings.archive'), esc(T(config.complianceArchive ? 'common.yes' : 'common.no'))),
      address() ? vrow(T('settings.address'), mono(address()), { action: btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-address', aria: T('common.copy_what', { what: T('settings.address') }) }) }) : '',
      info.bucketId ? vrow(T('settings.id'), mono(info.bucketId)) : '',
    ];
    const danger = bucket.admin ? dangerZone(T('remove.title'), removeRow()) : '';
    ctx.draw(`settings:${rows.join('')}${advanced.join('')}${danger}`, () => `<div class="section-card">${vrows(...rows)}${disclosure(T('settings.advanced'), vrows(...advanced), { role: 'advanced', open })}</div>${danger}`);
  }

  /** What stands in the way is known only when the bucket's node has said it; otherwise the server says when asked. */
  function removeRow() {
    const number = (v) => (v == null ? null : Number(v));
    const n = number(bucket.info.objects);
    if (n) {
      // Counted are all versions; a person sees only the files, and the rest by other names.
      const seen = number(bucket.info.used?.objects) ?? n;
      return dzRow(esc(seen ? T('remove.not_empty', { n: seen, count: fmtNumber(seen) }) : T('remove.unseen')), btn(T('remove.title'), { size: 'sm', off: T('remove.only_empty') }));
    }
    return dzRow(esc(T(n === 0 ? 'remove.empty' : 'remove.only_empty')), btn(T('remove.title'), { size: 'sm', variant: 'danger', act: 'remove' }));
  }

  async function load() {
    const read = () => Promise.allSettled([ctx.api.config(name), ctx.api.access(name), ctx.api.ask('BucketSecurityGet', { bucket: name }), ctx.api.ask('BucketEventsGet', { bucket: name })]);
    await readings.read(read, ([c, access, security, events]) => {
      if (c.status === 'rejected') throw c.reason;
      config = c.value;
      // A row whose setting could not be read is left out, never shown as "none".
      extra = { access: access.value, security: security.value?.security, events: events.value };
      draw();
    });
  }
  const saved = async (message) => {
    ctx.said(message);
    await page.changed();
  };

  // ---- the windows ----

  /**
   * Saves what was made on `seen`. When somebody has changed the same thing
   * meanwhile (the server compares the marks), `met` gets the settings that
   * are there now, shows them and lets the person save once more. Answers
   * whether it was saved.
   */
  async function save(w, request, fields, code, met) {
    try {
      await ctx.api.slow(request, { bucket: name, ...fields });
    } catch (err) {
      if (reasonCode(err) !== code) throw err;
      met(snapshot(await ctx.api.config(name)));
      return false;
    }
    w?.close();
    await saved(T('settings.saved'));
    return true;
  }

  function openLimit() {
    const info = snapshot(bucket.info);
    const { used, limit } = roomOf(info);
    const node = nodeOf(info.homeNode, bucket.store);
    const unit = limitUnit(limit || 0);
    const was = limit ? limitText(limit, unit) : '';
    const typed = (w) => parseSize(w.role('limit').value, unit);
    openWindow({
      title: T('limit.room'), subtitle: name, icon: 'database', width: 460,
      body: `${input('limit', T('limit.title'), was, { suffix: unit, hint: [used != null ? T('limit.used', { used: fmtSize(used) }) : '', node.free != null ? T('limit.free', { name: node.name, size: fmtSize(node.free) }) : '', T('limit.empty')].filter(Boolean).join(' ') })}<div class="s3p-hint is-warn" data-role="below" hidden>${esc(T('limit.below'))}</div>`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        w.role('limit').addEventListener('input', () => { const b = typed(w); w.role('below').hidden = !(used != null && b && b < used); });
        w.role('limit').addEventListener('change', () => mark(w.role('limit'), Number.isNaN(typed(w)) ? T('limit.wrong') : ''));
      },
      ready: (w) => w.role('limit').value.trim() !== was && !Number.isNaN(typed(w)),
      dirty: (w) => w.role('limit').value.trim() !== was,
      on: {
        async save(w) {
          await ctx.api.slow('BucketQuotaSet', { bucket: name, limits: { bytes: typed(w), objects: info.quota?.objects ?? null }, projectId: null });
          w.close();
          await saved(T('limit.saved'));
        },
      },
    });
  }

  function openCleanup() {
    let seen = snapshot(config);
    const FIELDS = ['abortUploadsDays', 'expireDays'];
    const wasIn = (held) => { const c = cleanupOf(held.cleanup); return Object.fromEntries(FIELDS.map((f) => [f, String(c[f] ?? '')])); };
    let was = wasIn(seen);
    const asked = (w, f) => w.role(f).value.trim();
    const typed = (w, f) => parseDays(asked(w, f));
    const touched = (w) => FIELDS.filter((f) => was[f] !== asked(w, f));
    const others = () => { const n = cleanupOf(seen.cleanup).others; return n ? T('cleanup.others_stay', { n }) : ''; };
    openWindow({
      title: T('cleanup.title'), subtitle: name, icon: 'trash', width: 520,
      body: `${input('abortUploadsDays', T('cleanup.uploads_field'), was.abortUploadsDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T('cleanup.uploads_hint') })}
        ${input('expireDays', T('cleanup.files_field'), was.expireDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T(seen.versioning === 'enabled' ? 'cleanup.files_hint_versions' : 'cleanup.files_hint') })}
        <p class="s3p-text" data-role="others">${esc(others())}</p>`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) { for (const f of FIELDS) w.role(f).addEventListener('change', () => mark(w.role(f), Number.isNaN(typed(w, f)) ? T('error.invalid_field', { field: T('field.days') }) : '')); },
      ready: (w) => touched(w).length > 0 && !FIELDS.some((f) => Number.isNaN(typed(w, f))),
      dirty: (w) => touched(w).length > 0,
      on: {
        async save(w) {
          const mine = touched(w);
          const rules = mine.reduce((all, f) => withDays(all, f, typed(w, f)), seen.cleanup);
          await save(w, 'BucketCleanupSet', { rules, revision: seen.cleanupRevision }, 'cleanup_changed', (now) => {
            const said = cleanupDifferences(seen.cleanup, now.cleanup);
            seen = now;
            was = wasIn(now);
            // A field nobody touched here shows what is there now; a touched one waits as it was typed.
            for (const f of FIELDS) if (!mine.includes(f)) w.role(f).value = was[f];
            w.role('others').textContent = others();
            w.met(metBox(T('cleanup.met'), said, T('cleanup.met_again')));
          });
        },
      },
    });
  }

  function openProject() {
    const was = bucket.info.projectId || '';
    ctx.projects().then((projects) => {
      const options = projects.map((p) => [p.id, p.name]);
      if (was && !options.some(([id]) => id === was)) options.push([was, was]);
      openWindow({
        title: T('bucket.project'), subtitle: name, icon: 'folder', width: 460,
        body: select('project', T('bucket.project'), [['', T('bucket.no_project')], ...options], was, { hint: T('bucket.project_hint') }),
        footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
        ready: (w) => w.role('project').value !== was,
        on: {
          async save(w) {
            await ctx.api.slow('BucketQuotaSet', { bucket: name, projectId: w.role('project').value });
            w.close();
            await saved(T('settings.saved'));
          },
        },
      });
    });
  }

  function openCors() {
    // One rule is a list of pages and what they may do; more of them were made by a program that knows why.
    let seen = snapshot(config);
    const single = seen.cors.length <= 1;
    const writesIn = (held) => (held.cors[0]?.methods || []).some((m) => !READ_METHODS.includes(m));
    const originsIn = (held) => held.cors[0]?.origins || [];
    const corsText = (held) => held.cors.map((r) => `${fmtList(r.origins)}: ${r.methods.join(', ')}`);
    const wrong = (list) => list.filter((o) => !/^https?:\/\/[^\s/]+$/.test(o) && o !== '*');
    const asked = (w) => ({ origins: w.role('origins').tags, writes: w.role('level').value === 'write' });
    const changed = (w) => { const a = asked(w); return a.writes !== writesIn(seen) || JSON.stringify(a.origins) !== JSON.stringify(originsIn(seen)); };
    openWindow({
      title: T('cors.title'), subtitle: name, icon: 'globe',
      body: single ? `${field(T('cors.pages'), '<tf-tag-input data-role="origins" placeholder="https://"></tf-tag-input>', T('cors.hint'))}
        ${select('level', T('cors.what'), [['read', T('cors.read')], ['write', T('cors.write')]], writesIn(seen) ? 'write' : 'read')}`
        : `${text(T('cors.many', { n: seen.cors.length }))}${vrows(...seen.cors.map((r) => vrow(r.methods.join(', '), esc(r.origins.join(', ')))))}`,
      footer: single ? cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }) : cancelBtn(common('close')),
      wire(w) {
        if (!single) return;
        w.role('origins').tags = originsIn(seen);
        w.role('origins').addEventListener('change', () => { w.role('origins').invalid = wrong(w.role('origins').tags); w.sync(); });
      },
      ready: (w) => single && changed(w) && !wrong(asked(w).origins).length,
      dirty: (w) => single && changed(w),
      on: {
        async save(w) {
          const a = asked(w);
          const rule = seen.cors[0];
          const rules = a.origins.length ? [{ id: null, allowedHeaders: ['*'], exposeHeaders: CORS_EXPOSED, maxAgeSecs: 3600, ...rule, origins: a.origins, methods: a.writes === writesIn(seen) && rule ? rule.methods : a.writes ? WRITE_METHODS : READ_METHODS }] : [];
          await save(w, 'BucketCorsSet', { rules, revision: seen.corsRevision }, 'cors_changed', (now) => {
            // Rules of a program that came meanwhile are not for this form to replace.
            if (now.cors.length > 1) { w.close(); openCors(); return; }
            seen = now;
            w.met(metBox(T('cors.met'), now.cors.length ? corsText(now) : [T('cors.met_none')], T('cors.met_again')));
          });
        },
      },
    });
  }

  function openRemove() {
    openWindow({
      title: T('remove.ask'), subtitle: name, icon: 'trash', width: 500,
      body: `${text(T('remove.text'))}${retype(name)}`,
      footer: cancelBtn() + btn(T('remove.title'), { variant: 'danger', act: 'remove', main: true }),
      ready: (w) => retyped(w, name),
      on: {
        async remove(w) {
          await ctx.api.slow('BucketDelete', { name });
          w.close();
          ctx.buckets.delete(name);
          ctx.said(T('remove.done', { name }));
          ctx.go({ tab: 'buckets' }, { replace: true });
        },
      },
    });
  }

  const acts = {
    limit: openLimit,
    cleanup: openCleanup,
    tags() {
      let seen = snapshot(config);
      openTags({
        subtitle: name, tags: seen.tags, max: BUCKET_TAGS_MAX - seen.systemTags.length,
        async save(tags) {
          const done = await save(null, 'BucketTagsSet', { tags, revision: seen.tagsRevision }, 'tags_changed', (now) => { seen = now; });
          return done ? null : seen.tags;
        },
      });
    },
    project: openProject,
    policy: () => openPolicy(ctx, bucket, { onSaved: () => page.changed() }),
    cors: openCors,
    'copy-address': () => copyText(address()),
    remove: openRemove,
  };
  const onClick = (e) => {
    const b = e.target.closest?.('[data-act]');
    if (b && !b.hasAttribute('disabled') && config) acts[b.dataset.act]?.();
  };

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      ctx.busy();
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    update(next) {
      bucket = next;
      if (config) draw();
    },
    async refresh() {
      if (!config) return;
      try { await load(); } catch (err) { ctx.refused(err); }
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
