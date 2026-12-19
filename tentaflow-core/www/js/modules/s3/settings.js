// ===== File: modules/s3/settings.js - "Ustawienia" of a bucket: its limit, cleanup, labels, the advanced ones, and deleting it =====

import { T, fmtList, fmtNumber, fmtSize, limitText, limitUnit, parseSize } from '/js/modules/s3/format.js';
import { roomOf, roomText, nodeOf } from '/js/modules/s3/bucket-model.js';
import { cleanupOf, parseDays, withDays } from '/js/modules/s3/cleanup-model.js';
import { openPolicy } from '/js/modules/s3/access.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { bar, btn, cancelBtn, common, copyText, dangerZone, disclosure, dzRow, esc, field, input, mark, mono, openWindow, retype, retyped, select, tag, text, vrow, vrows } from '/js/modules/s3/ui.js';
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

export function settingsSection(ctx, view, first, page) {
  const name = first.name;
  let bucket = first;
  let alive = true;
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

  /** How many files stand in the way is known only of a bucket on the answering node; of any other the server says when asked. */
  function removeRow() {
    const n = bucket.info.objects == null ? null : Number(bucket.info.objects);
    if (n) return dzRow(esc(T('remove.not_empty', { n: n, count: fmtNumber(n) })), btn(T('remove.title'), { size: 'sm', off: T('remove.only_empty') }));
    return dzRow(esc(T(n === 0 ? 'remove.empty' : 'remove.only_empty')), btn(T('remove.title'), { size: 'sm', variant: 'danger', act: 'remove' }));
  }

  async function load() {
    const [c, access, security, events] = await Promise.allSettled([ctx.api.config(name), ctx.api.access(name), ctx.api.ask('BucketSecurityGet', { bucket: name }), ctx.api.ask('BucketEventsGet', { bucket: name })]);
    if (!alive) return;
    if (c.status === 'rejected') throw c.reason;
    config = c.value;
    // A row whose setting could not be read is left out, never shown as "none".
    extra = { access: access.value, security: security.value?.security, events: events.value };
    draw();
  }
  const saved = async (message) => {
    ctx.said(message);
    await page.changed();
  };

  // ---- the windows ----

  function openLimit() {
    const { used, limit } = roomOf(bucket.info);
    const unit = limitUnit(limit || 0);
    const was = limit ? limitText(limit, unit) : '';
    const typed = (w) => parseSize(w.role('limit').value, unit);
    openWindow({
      title: T('limit.room'), subtitle: name, icon: 'database', width: 460,
      body: `${input('limit', T('limit.title'), was, { suffix: unit, hint: [used != null ? T('limit.used', { used: fmtSize(used) }) : '', T('limit.empty')].filter(Boolean).join(' ') })}<div class="s3p-hint is-warn" data-role="below" hidden>${esc(T('limit.below'))}</div>`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        w.role('limit').addEventListener('input', () => { const b = typed(w); w.role('below').hidden = !(used != null && b && b < used); });
        w.role('limit').addEventListener('change', () => mark(w.role('limit'), Number.isNaN(typed(w)) ? T('limit.wrong') : ''));
      },
      ready: (w) => w.role('limit').value.trim() !== was && !Number.isNaN(typed(w)),
      dirty: (w) => w.role('limit').value.trim() !== was,
      on: {
        async save(w) {
          await ctx.api.slow('BucketQuotaSet', { bucket: name, limits: { bytes: typed(w), objects: bucket.info.quota?.objects ?? null }, projectId: null });
          w.close();
          await saved(T('limit.saved'));
        },
      },
    });
  }

  function openCleanup() {
    const now = cleanupOf(config.cleanup);
    const was = { abortUploadsDays: now.abortUploadsDays ?? '', expireDays: now.expireDays ?? '' };
    const typed = (w, f) => parseDays(w.role(f).value);
    const changed = (w) => Object.keys(was).some((f) => String(was[f]) !== w.role(f).value.trim());
    openWindow({
      title: T('cleanup.title'), subtitle: name, icon: 'trash', width: 520,
      body: `${input('abortUploadsDays', T('cleanup.uploads_field'), was.abortUploadsDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T('cleanup.uploads_hint') })}
        ${input('expireDays', T('cleanup.files_field'), was.expireDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T(config.versioning === 'enabled' ? 'cleanup.files_hint_versions' : 'cleanup.files_hint') })}
        ${now.others ? text(T('cleanup.others_stay', { n: now.others })) : ''}`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) { for (const f of Object.keys(was)) w.role(f).addEventListener('change', () => mark(w.role(f), Number.isNaN(typed(w, f)) ? T('error.invalid_field', { field: T('field.days') }) : '')); },
      ready: (w) => changed(w) && !Object.keys(was).some((f) => Number.isNaN(typed(w, f))),
      dirty: changed,
      on: {
        async save(w) {
          let rules = config.cleanup;
          for (const f of Object.keys(was)) if (String(was[f]) !== w.role(f).value.trim()) rules = withDays(rules, f, typed(w, f));
          await ctx.api.slow('BucketCleanupSet', { bucket: name, rules });
          w.close();
          await saved(T('settings.saved'));
        },
      },
    });
  }

  function openProject() {
    ctx.projects().then((projects) => {
      const was = bucket.info.projectId || '';
      const options = projects.map((p) => [p.id, p.name]);
      if (was && !options.some(([id]) => id === was)) options.push([was, was]);
      openWindow({
        title: T('bucket.project'), subtitle: name, icon: 'folder', width: 460,
        body: select('project', T('bucket.project'), [['', T('bucket.no_project')], ...options], was, { hint: T('bucket.project_hint') }),
        footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
        ready: (w) => w.role('project').value !== was,
        on: {
          async save(w) {
            const limits = { bytes: bucket.info.quota?.bytes ?? null, objects: bucket.info.quota?.objects ?? null };
            await ctx.api.slow('BucketQuotaSet', { bucket: name, limits, projectId: w.role('project').value });
            w.close();
            await saved(T('settings.saved'));
          },
        },
      });
    });
  }

  function openCors() {
    // One rule is a list of pages and what they may do; more of them were made by a program that knows why.
    const single = config.cors.length <= 1;
    const rule = config.cors[0] || null;
    const origins = rule?.origins || [];
    const writes = rule ? rule.methods.some((m) => !READ_METHODS.includes(m)) : false;
    const wrong = (list) => list.filter((o) => !/^https?:\/\/[^\s/]+$/.test(o) && o !== '*');
    const asked = (w) => ({ origins: w.role('origins').tags, writes: w.role('level').value === 'write' });
    const changed = (w) => { const a = asked(w); return a.writes !== writes || JSON.stringify(a.origins) !== JSON.stringify(origins); };
    openWindow({
      title: T('cors.title'), subtitle: name, icon: 'globe',
      body: single ? `${field(T('cors.pages'), '<tf-tag-input data-role="origins" placeholder="https://"></tf-tag-input>', T('cors.hint'))}
        ${select('level', T('cors.what'), [['read', T('cors.read')], ['write', T('cors.write')]], writes ? 'write' : 'read')}`
        : `${text(T('cors.many', { n: config.cors.length }))}${vrows(...config.cors.map((r) => vrow(r.methods.join(', '), esc(r.origins.join(', ')))))}`,
      footer: single ? cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }) : cancelBtn(common('close')),
      wire(w) {
        if (!single) return;
        w.role('origins').tags = origins;
        w.role('origins').addEventListener('change', () => { w.role('origins').invalid = wrong(w.role('origins').tags); w.sync(); });
      },
      ready: (w) => single && changed(w) && !wrong(asked(w).origins).length,
      dirty: (w) => single && changed(w),
      on: {
        async save(w) {
          const a = asked(w);
          const rules = a.origins.length ? [{ id: null, allowedHeaders: ['*'], exposeHeaders: CORS_EXPOSED, maxAgeSecs: 3600, ...rule, origins: a.origins, methods: a.writes === writes && rule ? rule.methods : a.writes ? WRITE_METHODS : READ_METHODS }] : [];
          await ctx.api.slow('BucketCorsSet', { bucket: name, rules });
          w.close();
          await saved(T('settings.saved'));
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
          ctx.kinds.delete(name);
          ctx.said(T('remove.done', { name }));
          ctx.go({ tab: 'buckets' }, { replace: true });
        },
      },
    });
  }

  const acts = {
    limit: openLimit,
    cleanup: openCleanup,
    tags: () => openTags({
      subtitle: name, tags: config.tags, max: BUCKET_TAGS_MAX - config.systemTags.length,
      async save(tags) {
        await ctx.api.slow('BucketTagsSet', { bucket: name, tags });
        await saved(T('settings.saved'));
      },
    }),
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
      try { await load(); } catch (err) { if (alive) ctx.failed(err); }
    },
    async refresh(next) {
      if (!config) return;
      if (next) bucket = next;
      try { await load(); } catch (err) { if (alive) ctx.refused(err); }
    },
    stop() { alive = false; ctx.body.removeEventListener('click', onClick); },
  };
}
