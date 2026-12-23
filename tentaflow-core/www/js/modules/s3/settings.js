// ===== File: modules/s3/settings.js - "Ustawienia" of a bucket: its limit, cleanup, labels, the advanced ones, and deleting it =====

import { T, fmtList, fmtNumber, fmtSize, fmtWhenIn, limitText, limitUnit, parseSize } from '/js/modules/s3/format.js';
import { nodeOf, overFree, roomOf, roomText } from '/js/modules/s3/bucket-model.js';
import { cleanupChanges, cleanupOf, parseDays, withDays } from '/js/modules/s3/cleanup-model.js';
import { errorText, reasonCode } from '/js/modules/s3/errors.js';
import { decide, mergeSet, mergeValue } from '/js/modules/s3/merge.js';
import { openPolicy } from '/js/modules/s3/access.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { openTags } from '/js/modules/s3/tags-window.js';
import { fieldLabel } from '/js/modules/s3/describe-model.js';
import { openFields } from '/js/modules/s3/fields-window.js';
import { checksText, openChecks, openSums } from '/js/modules/s3/checks-window.js';
import { IMAGE_KINDS, namesText } from '/js/modules/s3/names-model.js';
import { openNames } from '/js/modules/s3/names-window.js';
import { goesAny, keepText, kindsText, whenText } from '/js/modules/s3/keep-model.js';
import { openKeeping, openStaying } from '/js/modules/s3/keep-window.js';
import { bar, btn, cancelBtn, choicesIn, common, copyText, dangerZone, disclosure, dzRow, esc, field, input, mark, meetingBox, mono, openWindow, resultHtml, retype, retyped, select, tag, text, vrow, vrows, warning } from '/js/modules/s3/ui.js';
import '/js/components/tf-tag-input.js';

const BUCKET_TAGS_MAX = 50;
const READ_METHODS = ['GET', 'HEAD'];
const WRITE_METHODS = ['GET', 'HEAD', 'PUT', 'POST', 'DELETE'];
const CORS_EXPOSED = ['ETag', 'Content-Length', 'x-amz-version-id'];

/** "niedokończone wysyłki po 7 dniach, pliki po 30 dniach"; no rule takes a file away where its time is set. */
export function cleanupText({ cleanup, keeping }) {
  const c = cleanupOf(cleanup);
  return [
    c.abortUploadsDays != null ? T('cleanup.uploads', { n: c.abortUploadsDays }) : '',
    c.expireDays != null && !keeping ? T('cleanup.files', { n: c.expireDays }) : '',
    c.others ? T('cleanup.others', { n: c.others }) : '',
  ].filter(Boolean).join(', ') || T('cleanup.none');
}

const daysText = (n) => (n == null ? T('cleanup.never') : T('lock.days', { n }));
const CHANGED = { noncurrentDays: 'cleanup.changed_versions', abortUploadsDays: 'cleanup.changed_uploads', expireDays: 'cleanup.changed_files' };
/** What somebody else has changed in the cleanup, one sentence each; `skip` are fields a form says in its own words. */
export const cleanupDifferences = (before, after, skip = []) => cleanupChanges(before, after).filter((c) => !skip.includes(c.field)).map((c) => (c.field === 'others' ? T('cleanup.changed_others', { n: c.after }) : T(CHANGED[c.field], { before: daysText(c.before), after: daysText(c.after) })));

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
    const room = !limit ? [roomText(info), T('limit.none')].filter(Boolean).join(', ') : used == null ? fmtSize(limit) : roomText(info);
    const statements = extra.access?.policy ? [].concat(JSON.parse(extra.access.policy).Statement).length : 0;
    const none = esc(T('common.none'));
    const open = ctx.body.querySelector('[data-role="advanced"]')?.hasAttribute('open');
    const free = nodeOf(info.homeNode, bucket.store).free;
    const rows = [
      vrow(T('limit.room'), `${esc(room)}${share != null ? bar(Math.min(100, share * 100), share >= 0.9 ? 'warning' : 'accent') : ''}`, { hint: overFree(limit, used, free) ? T('limit.free_left', { size: fmtSize(free) }) : '', action: `${btn(T('held.see'), { size: 'sm', variant: 'ghost', act: 'occupancy' })}${bucket.admin ? change('limit', T('limit.room')) : ''}` }),
      vrow(T('keep.title'), esc(keepText(config)), { hint: kindsText(config) || T('keep.hint'), action: change('keep', T('keep.title')) }),
      goneRow(),
      vrow(T('cleanup.title'), esc(cleanupText(config)), { hint: config.keeping ? T('cleanup.files_keep') : cleanupOf(config.cleanup).expireDays == null ? T('cleanup.files_stay') : '', action: change('cleanup', T('cleanup.title')) }),
      vrow(T('tags.title'), config.tags.length ? config.tags.map((t) => tag(`${t.name}: ${t.value}`)).join('') : none, { action: change('tags', T('tags.title')) }),
      vrow(T('fields.title'), config.fields.length ? config.fields.map((f) => tag(fieldLabel(f))).join('') : none, { hint: T('fields.what'), action: change('fields', T('fields.title')) }),
      vrow(T('names.title'), esc(namesText(config.naming)), { hint: T('names.hint'), action: change('names', T('names.title')) }),
      vrow(T('checks.title'), esc(checksText(config.transfer)), { hint: T('checks.hint'), action: change('checks', T('checks.title')) }),
      // Which machine holds it matters to the one who runs the store, and says nothing to anybody else.
      bucket.store.admin ? vrow(T('bucket.node'), esc(nodeOf(info.homeNode, bucket.store).name || T('common.unknown'))) : '',
    ];
    const advanced = [
      extra.access ? vrow(T('bucket.owner'), esc(extra.access.ownerName || T('who.gone')), { hint: T('settings.owner_hint') }) : '',
      vrow(T('bucket.project'), esc(info.projectId ? bucket.projects.find((p) => p.id === info.projectId)?.name || info.projectId : T('bucket.no_project')), { action: bucket.admin ? change('project', T('bucket.project')) : '' }),
      extra.access ? vrow(T('policy.title'), esc(statements ? T('policy.count', { n: statements }) : T('common.none')), { action: btn(T('common.open'), { size: 'sm', act: 'policy', aria: T('policy.title') }) }) : '',
      extra.security ? vrow(T('settings.encryption'), esc(T(extra.security.encryption === 'none' ? 'common.off' : 'common.on')), { hint: T('settings.ro_admin') }) : '',
      vrow(T('cors.title'), config.cors.length ? esc(fmtList([...new Set(config.cors.flatMap((r) => r.origins))])) : none, { action: change('cors', T('cors.title')) }),
      extra.events ? vrow(T('settings.events'), esc(extra.events.events ? T('settings.events_to', { topic: extra.events.events.topic }) : T('common.off_plural')), { hint: T('settings.ro_admin') }) : '',
      extra.security ? vrow(T('settings.keyless'), esc(pub()), { hint: T('settings.keyless_hint') }) : '',
      sumsRow(),
      vrow(T('settings.archive'), esc(T(config.complianceArchive ? 'common.yes' : 'common.no')), { hint: T('settings.ro_admin') }),
      address() ? vrow(T('settings.address'), mono(address()), { action: btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-address', aria: T('common.copy_what', { what: T('settings.address') }) }) }) : '',
      info.bucketId ? vrow(T('settings.id'), mono(info.bucketId)) : '',
    ];
    const danger = bucket.admin ? dangerZone(T('remove.title'), removeRow()) : '';
    ctx.draw(`settings:${rows.join('')}${advanced.join('')}${danger}`, () => `<div class="section-card">${vrows(...rows)}${disclosure(T('settings.advanced'), vrows(...advanced), { role: 'advanced', open })}</div>${danger}`);
  }

  /** How many files went when their time was over, and what the others wait for. */
  function goneRow() {
    const { keeping } = config;
    if (!keeping) return '';
    const p = extra.keeping?.progress;
    const [title, none, gone] = keeping.archive ? ['keep.archive_name', 'keep.none_moved', 'keep.p_moved'] : ['keep.removal', 'keep.none_deleted', 'keep.p_deleted'];
    const said = p ? [[gone, p.gone], ['keep.p_waiting', p.waiting], ['keep.p_staying', p.staying]].filter(([, n]) => Number(n)).map(([key, n]) => T(key, { n: Number(n), count: fmtNumber(Number(n)) })) : [];
    // One file may have a time in a bucket where the others have none.
    if (!goesAny(keeping, []) && !said.length) return '';
    if (!p && Number(keeping.startsMs) > Date.now()) return vrow(T(title), esc(T('keep.first_check', { when: whenText(Number(keeping.startsMs)) })));
    const rests = Number(p?.restsUntilMs);
    const warnings = [rests > Date.now() ? T('keep.rests', { when: whenText(rests) }) : '', p?.problem ? errorText({ reason: p.problem }) : ''];
    const trouble = warnings.filter(Boolean).map((text) => `<div class="s3p-hint is-warn">${esc(text)}</div>`).join('');
    return vrow(T(title), esc(said.join(', ') || T(none)) + trouble, {
      hint: p ? T('keep.checked', { when: fmtWhenIn(Number(p.ranMs)) }) : '', action: Number(p?.staying) ? btn(T('keep.see'), { size: 'sm', act: 'staying' }) : '',
    });
  }

  /** Nothing is said of older files once each of them has its checksum. */
  function sumsRow() {
    const { sums } = extra;
    if (!Number(sums?.files)) return '';
    const size = fmtSize(sums.bytes);
    return vrow(T('sums.title'), esc(sums.running ? T('sums.running', { size }) : T('sums.left', { n: Number(sums.files), size })), {
      hint: T('sums.hint'), action: btn(T(sums.running ? 'sums.stop' : 'sums.start'), { size: 'sm', act: sums.running ? 'sums-stop' : 'sums' }),
    });
  }

  /** What stands in the way is known only when the bucket's node has said it; otherwise the server says when asked. */
  function removeRow() {
    const { used, objects } = bucket.info;
    const all = used ? Number(used.objects) : null;
    if (all) {
      // An old version is in the way like a file is, and a person does not see it on the list.
      const n = Number(objects);
      return dzRow(esc(n ? T('remove.not_empty', { n, count: fmtNumber(n) }) : T('remove.unseen')), btn(T('remove.title'), { size: 'sm', off: T('remove.only_empty') }));
    }
    return dzRow(esc(T(all === 0 ? 'remove.empty' : 'remove.only_empty')), btn(T('remove.title'), { size: 'sm', variant: 'danger', act: 'remove' }));
  }

  async function load() {
    const read = () => Promise.allSettled([ctx.api.config(name), ctx.api.access(name), ctx.api.ask('BucketSecurityGet', { bucket: name }), ctx.api.ask('BucketEventsGet', { bucket: name }), ctx.api.unsummed(name), ctx.api.keeping(name)]);
    await readings.read(read, ([c, access, security, events, sums, keeping]) => {
      if (c.status === 'rejected') throw c.reason;
      config = c.value;
      // A row whose setting could not be read is left out, never shown as "none".
      extra = { access: access.value, security: security.value?.security, events: events.value, sums: sums.value, keeping: keeping.value };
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
      body: `${input('limit', T('limit.title'), was, { suffix: unit, hint: [used != null ? T('limit.used', { used: fmtSize(used) }) : '', node.free != null ? T('limit.free', { name: node.name, size: fmtSize(node.free) }) : '', T('limit.empty')].filter(Boolean).join(' ') })}<div class="s3p-hint is-warn" data-role="below" hidden>${esc(T('limit.below'))}</div>
        <div class="s3p-hint is-warn" data-role="over" hidden>${esc(node.free != null ? T('limit.over_free', { size: fmtSize(node.free) }) : '')}</div>`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) {
        const show = () => { const b = typed(w); w.role('below').hidden = !(used != null && b && b < used); w.role('over').hidden = !overFree(b, used, node.free); };
        w.role('limit').addEventListener('input', show);
        show();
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
    // Where the time of files is set no rule takes them away, so there is nothing to say about them here.
    const FIELDS = seen.keeping ? ['abortUploadsDays'] : ['abortUploadsDays', 'expireDays'];
    const wasIn = (held) => { const c = cleanupOf(held.cleanup); return Object.fromEntries(FIELDS.map((f) => [f, String(c[f] ?? '')])); };
    let was = wasIn(seen);
    const asked = (w, f) => w.role(f).value.trim();
    const typed = (w, f) => parseDays(asked(w, f));
    const touched = (w) => FIELDS.filter((f) => was[f] !== asked(w, f));
    const others = () => { const n = cleanupOf(seen.cleanup).others; return n ? T('cleanup.others_stay', { n }) : ''; };
    const LABEL = { abortUploadsDays: 'cleanup.result_uploads', expireDays: 'cleanup.result_files' };
    const WHAT = { abortUploadsDays: 'cleanup.what_uploads', expireDays: 'cleanup.what_files' };
    const words = (typedDays) => (typedDays === '' ? T('cleanup.kept') : T('cleanup.after_days', { n: Number(typedDays) }));
    let clashes = [];
    /**
     * Somebody saved other rules first. A field changed only here keeps its
     * value, one changed only there shows theirs, one changed on both sides
     * waits for the person's choice; then "Po zapisie będzie tak" says all.
     */
    function meet(w, now) {
      const said = cleanupDifferences(seen.cleanup, now.cleanup);
      const theirs = wasIn(now);
      const mine = Object.fromEntries(FIELDS.map((f) => [f, asked(w, f)]));
      const merged = Object.fromEntries(FIELDS.map((f) => [f, mergeValue(was[f], mine[f], theirs[f])]));
      clashes = FIELDS.filter((f) => merged[f].from === 'clash').map((f) => ({ id: f, field: f, what: T(WHAT[f]), theirs: words(theirs[f]), mine: words(mine[f]), chosen: '' }));
      seen = now;
      was = theirs;
      for (const f of FIELDS) if (merged[f].from !== 'clash') w.role(f).value = merged[f].value;
      w.role('others').textContent = others();
      const result = () => FIELDS.filter((f) => !clashes.some((c) => c.field === f && !c.chosen)).map((f) => {
        const from = clashes.some((c) => c.field === f) ? (clashes.find((c) => c.field === f).chosen === 'mine' ? 'mine' : 'theirs') : merged[f].from;
        const line = T(LABEL[f], { value: words(asked(w, f)) });
        return from === 'mine' ? T('met.by_mine', { line }) : from === 'theirs' ? T('met.by_theirs', { line }) : line;
      });
      w.met(meetingBox({ title: T('cleanup.met'), theirs: said, clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
      const box = w.role('met');
      box.onchange = () => {
        const chosen = choicesIn(box, clashes);
        for (const c of clashes) {
          c.chosen = chosen[c.id];
          if (c.chosen) w.role(c.field).value = decide(merged[c.field], c.chosen).value;
        }
        box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result());
        w.sync();
      };
    }
    openWindow({
      title: T('cleanup.title'), subtitle: name, icon: 'trash', width: 520,
      body: `${input('abortUploadsDays', T('cleanup.uploads_field'), was.abortUploadsDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T('cleanup.uploads_hint') })}
        ${seen.keeping ? text(T('cleanup.files_keep')) : input('expireDays', T('cleanup.files_field'), was.expireDays, { type: 'number', min: 1, suffix: T('cleanup.days'), hint: T(seen.versioning === 'enabled' ? 'cleanup.files_hint_versions' : 'cleanup.files_hint') })}
        <p class="s3p-text" data-role="others">${esc(others())}</p>`,
      footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
      wire(w) { for (const f of FIELDS) w.role(f).addEventListener('change', () => mark(w.role(f), Number.isNaN(typed(w, f)) ? T('error.invalid_field', { field: T('field.days') }) : '')); },
      ready: (w) => (touched(w).length > 0 || clashes.length > 0) && !FIELDS.some((f) => Number.isNaN(typed(w, f))) && !clashes.some((c) => !c.chosen),
      dirty: (w) => touched(w).length > 0,
      on: {
        async save(w) {
          const mine = touched(w);
          // Every clash went the other person's way: there is nothing of this person's to save.
          if (!mine.length) { w.close(); await saved(T('met.kept_theirs')); return; }
          const rules = mine.reduce((all, f) => withDays(all, f, typed(w, f)), seen.cleanup);
          await save(w, 'BucketCleanupSet', { rules, revision: seen.cleanupRevision }, 'cleanup_changed', (now) => meet(w, now));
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
    const wrong = (list) => list.filter((o) => !/^https?:\/\/[^\s/]+$/.test(o) && o !== '*');
    const asked = (w) => ({ origins: w.role('origins').tags, writes: w.role('level').value === 'write' });
    const changed = (w) => { const a = asked(w); return a.writes !== writesIn(seen) || JSON.stringify(a.origins) !== JSON.stringify(originsIn(seen)); };
    const levelWords = (writes) => T(writes ? 'cors.write' : 'cors.read');
    let clashes = [];
    let refresh = () => {};
    /** Pages added or taken away here are added or taken away on what is there now; what the pages may do is chosen when both changed it. */
    function meet(w, now) {
      const before = seen;
      const a = asked(w);
      const said = [
        ...originsIn(now).filter((o) => !originsIn(before).includes(o)).map((o) => T('cors.added', { page: o })),
        ...originsIn(before).filter((o) => !originsIn(now).includes(o)).map((o) => T('cors.removed', { page: o })),
        ...(now.cors.length && writesIn(now) !== writesIn(before) ? [T('cors.now_can', { what: levelWords(writesIn(now)) })] : []),
      ];
      const level = mergeValue(writesIn(before), a.writes, writesIn(now));
      seen = now;
      w.role('origins').tags = mergeSet(originsIn(before), a.origins, originsIn(now));
      clashes = level.from === 'clash' ? [{ id: 'level', what: T('cors.what'), theirs: levelWords(level.theirs), mine: levelWords(level.mine), chosen: '' }] : [];
      if (!clashes.length) w.role('level').value = level.value ? 'write' : 'read';
      const result = () => { const b = asked(w); return [b.origins.length ? `${T('cors.pages')}: ${fmtList(b.origins)}` : T('cors.met_none'), ...(b.origins.length && !clashes.some((c) => !c.chosen) ? [`${T('cors.what')}: ${levelWords(b.writes)}`] : [])]; };
      w.met(meetingBox({ title: T('cors.met'), theirs: said, clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
      const box = w.role('met');
      refresh = () => { box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result()); };
      box.onchange = () => {
        const chosen = choicesIn(box, clashes);
        for (const c of clashes) { c.chosen = chosen[c.id]; if (c.chosen) w.role('level').value = decide(level, c.chosen).value ? 'write' : 'read'; }
        refresh();
        w.sync();
      };
    }
    openWindow({
      title: T('cors.title'), subtitle: name, icon: 'globe',
      body: single ? `${field(T('cors.pages'), '<tf-tag-input data-role="origins" placeholder="https://"></tf-tag-input>', T('cors.hint'))}
        ${select('level', T('cors.what'), [['read', T('cors.read')], ['write', T('cors.write')]], writesIn(seen) ? 'write' : 'read')}`
        : `${text(T('cors.many', { n: seen.cors.length }))}${vrows(...seen.cors.map((r) => vrow(r.methods.join(', '), esc(r.origins.join(', ')))))}`,
      footer: single ? cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }) : cancelBtn(common('close')),
      wire(w) {
        if (!single) return;
        w.role('origins').tags = originsIn(seen);
        w.role('origins').addEventListener('change', () => { w.role('origins').invalid = wrong(w.role('origins').tags); refresh(); w.sync(); });
        w.role('level').addEventListener('change', () => refresh());
      },
      ready: (w) => single && (changed(w) || clashes.length > 0) && !wrong(asked(w).origins).length && !clashes.some((c) => !c.chosen),
      dirty: (w) => single && changed(w),
      on: {
        async save(w) {
          if (!changed(w)) { w.close(); await saved(T('met.kept_theirs')); return; }
          const a = asked(w);
          const rule = seen.cors[0];
          const rules = a.origins.length ? [{ id: null, allowedHeaders: ['*'], exposeHeaders: CORS_EXPOSED, maxAgeSecs: 3600, ...rule, origins: a.origins, methods: a.writes === writesIn(seen) && rule ? rule.methods : a.writes ? WRITE_METHODS : READ_METHODS }] : [];
          await save(w, 'BucketCorsSet', { rules, revision: seen.corsRevision }, 'cors_changed', (now) => {
            // Rules of a program that came meanwhile are not for this form to replace.
            if (now.cors.length > 1) { w.close(); openCors(); return; }
            meet(w, now);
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

  /** Makes the same change in the other buckets that `fits` lets through, and says where it could not be made. */
  async function spread(request, fieldsOf, done, fits = () => true) {
    const others = (await ctx.api.bucketList()).buckets.filter((b) => b.name !== name && fits(b)).map((b) => b.name);
    const left = [];
    for (const other of others) {
      try {
        await ctx.api.slow(request, { bucket: other, ...fieldsOf(await ctx.api.config(other)) });
      } catch {
        left.push(other);
      }
    }
    if (left.length) ctx.notice(warning(T('fields.not_everywhere', { list: fmtList(left), n: left.length })));
    else ctx.said(done);
  }

  function openFieldList() {
    let seen = snapshot(config);
    openFields({
      subtitle: name, fields: seen.fields, everywhere: bucket.admin,
      async save(fields, everywhere) {
        const same = JSON.stringify(fields) === JSON.stringify(seen.fields.map(({ name: header, label, holds, options }) => ({ name: header, label, holds, options })));
        const done = same || await save(null, 'BucketFieldsSet', { fields, revision: seen.fieldsRevision }, 'fields_changed', (now) => { seen = now; });
        if (!done) return seen.fields;
        if (everywhere) await spread('BucketFieldsSet', (there) => ({ fields, revision: there.fieldsRevision }), T('fields.everywhere_done'));
        return null;
      },
      kept: () => saved(T('met.kept_theirs')),
    });
  }

  /** What is in the bucket now is counted first: the window says how many files the setting reaches. */
  async function openKeep() {
    const seen = snapshot(config);
    const [held, buckets] = await Promise.all([ctx.api.keeping(name, true), ctx.api.buckets(bucket.admin)]);
    if (!readings.open) return;
    openKeeping(ctx, name, seen, {
      held, buckets, saved: () => page.changed(),
      serverOf: (b) => (b.homeNode && b.homeNode !== bucket.info.homeNode ? nodeOf(b.homeNode, bucket.store).name : ''),
    });
  }

  function openNaming() {
    let seen = snapshot(config);
    const isImages = (info) => IMAGE_KINDS.includes(info.template);
    openNames({
      subtitle: name, naming: seen.naming, kind: bucket.info.template, everywhere: bucket.admin && isImages(bucket.info),
      async save(naming, everywhere) {
        const done = await save(null, 'BucketNamingSet', { naming, revision: seen.namingRevision }, 'naming_changed', (now) => { seen = now; });
        if (!done) return seen.naming;
        if (everywhere) await spread('BucketNamingSet', (there) => ({ naming, revision: there.namingRevision }), T('names.everywhere_done'), isImages);
        return null;
      },
    });
  }

  const acts = {
    limit: openLimit,
    occupancy: () => ctx.go({ tab: 'occupancy', of: `bucket:${name}` }),
    cleanup: openCleanup,
    tags() {
      let seen = snapshot(config);
      openTags({
        subtitle: name, tags: seen.tags, max: BUCKET_TAGS_MAX - seen.systemTags.length,
        async save(tags) {
          const done = await save(null, 'BucketTagsSet', { tags, revision: seen.tagsRevision }, 'tags_changed', (now) => { seen = now; });
          return done ? null : seen.tags;
        },
        kept: () => saved(T('met.kept_theirs')),
      });
    },
    fields: openFieldList,
    names: openNaming,
    keep: () => ctx.reread(openKeep),
    staying: () => openStaying({ name, ...snapshot(extra.keeping.progress), hrefOf: (key) => ctx.href({ bucket: name, key }) }),
    checks: () => openChecks(ctx, name, snapshot(config), { saved: () => page.changed() }),
    sums: () => openSums(ctx, name, extra.sums, fmtSize, () => ctx.reread(load)),
    'sums-stop': () => ctx.reread(async () => { await ctx.api.slow('BucketSums', { bucket: name, run: false }); await load(); }),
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
      await ctx.reread(load);
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
