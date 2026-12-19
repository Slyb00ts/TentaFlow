// ===== File: modules/s3/bucket-new.js - the window that makes a bucket, and the one that says it is ready =====

import { T, fmtSize, limitText, limitUnit, parseSize, tailOf, twins } from '/js/modules/s3/format.js';
import { KINDS, PATIENT_KINDS, isBucketName, kindText, nodeOf, overFree, placeOf } from '/js/modules/s3/bucket-model.js';
import { openNewKey } from '/js/modules/s3/key-new.js';
import { btn, cancelBtn, closeBtn, disclosure, field, hint, input, mark, openWindow, select, setting, text, toggle } from '/js/modules/s3/ui.js';
import { whoBox } from '/js/modules/s3/who-box.js';
import { escapeAttr } from '/js/utils.js';
import '/js/components/tf-choice-card.js';

export const LOCK_YEARS = [1, 5, 20];
export const yearsText = (n) => T('lock.years', { n });

/** Opens "Nowy bucket" with what it can offer: kinds of data, nodes, projects and programs. */
export async function openNewBucket(ctx, { onMade }) {
  const [{ templates }, store, projects, keys] = await Promise.all([
    ctx.api.ask('SpaceTemplateList'), ctx.store(), ctx.projects(), ctx.api.keys().catch(() => []),
  ]).catch((err) => { ctx.refused(err); return [{ templates: null }]; });
  if (!templates) return;
  const kinds = KINDS.filter((k) => templates.some((t) => t.id === k));
  const suggested = (kind) => Number(templates.find((t) => t.id === kind).quotaBytes || 0);
  const nodes = store.addresses.map((a) => ({ id: a.nodeId, ...nodeOf(a.nodeId, store) })).filter((n) => !n.down);
  const DISK = { encrypted: 'bucket.disk_encrypted', not_encrypted: 'bucket.disk_plain', unknown: 'bucket.disk_unknown' };
  const nodeText = (n) => [n.free == null ? n.name : T('bucket.node_free', { name: n.name, size: fmtSize(n.free) }), DISK[n.encryption] ? T(DISK[n.encryption]) : ''].filter(Boolean).join(', ');
  const programs = keys.filter((k) => k.kind === 'service' && k.status === 'active');
  // Two programs of one name are told apart by the end of their identifiers, as on the list of keys.
  const doubled = twins(programs.map((k) => k.name));
  const programName = (k) => (doubled.has(k.name) ? `${k.name}, ${tailOf(k.accessKeyId)}` : k.name);
  let limitTouched = false;
  let unit = 'TiB';
  let group = null;
  const kind = kinds[0];
  const limitOf = (w) => parseSize(w.role('limit').value, unit);
  const place = (w) => placeOf(nodes, w.role('kind').value, w.role('node')?.value || '');
  /** "wybierz za mnie" says when it takes only encrypted disks: for patients' data, when there is one to take. */
  const nodeOptions = (k) => [['', T(PATIENT_KINDS.includes(k) && nodes.some((n) => n.encryption === 'encrypted') ? 'bucket.node_any_encrypted' : 'bucket.node_any')], ...nodes.map((n) => [n.id, nodeText(n)])];
  /** Says, beside the kind of data, which disk patients' data will be on. */
  const showPlace = (w) => {
    const p = place(w);
    w.role('place').textContent = p.warn || p.say;
    w.role('place').classList.toggle('is-warn', Boolean(p.warn));
    w.role('place').hidden = !(p.warn || p.say);
    // The node the bucket goes to; with "wybierz za mnie" the roomiest one, so a warning is never wrong.
    const target = nodes.find((n) => n.id === p.nodeId) || nodes.reduce((best, n) => (n.free != null && (best?.free == null || n.free > best.free) ? n : best), null);
    const over = overFree(limitOf(w), 0, target?.free ?? null);
    w.role('over').textContent = over ? T('limit.over_free', { size: fmtSize(target.free) }) : '';
    w.role('over').hidden = !over;
  };

  const showLimit = (w) => {
    const bytes = suggested(w.role('kind').value);
    unit = limitUnit(bytes);
    const field = w.role('limit');
    field.value = bytes ? limitText(bytes, unit) : '';
    field.setAttribute('suffix', unit);
  };

  openWindow({
    title: T('bucket.new'), icon: 'database',
    body: `${select('kind', T('bucket.kind'), kinds.map((k) => [k, kindText(k)]), kind)}
      <div class="s3p-hint" data-role="place" aria-live="polite" hidden></div>
      ${input('name', T('bucket.name'), '', { hint: T('bucket.name_hint'), maxlength: 63 })}
      <div class="form-grid-2">${input('limit', T('limit.room'), '', { suffix: 'TiB', hint: T('limit.room_hint') })}
        ${field(T('bucket.who'), `<tf-combobox data-role="group" clearable aria-label="${escapeAttr(T('bucket.who'))}" placeholder="${escapeAttr(T('bucket.only_me'))}"></tf-combobox><div class="s3p-hint" data-role="group-line" aria-live="polite"></div>`)}</div>
      <div class="s3p-hint is-warn" data-role="over" hidden></div>
      ${disclosure(T('common.more_settings'), `${nodes.length > 1 ? select('node', T('bucket.node'), nodeOptions(kind), '', { hint: T('bucket.node_hint') }) : ''}
        ${setting(toggle('lock', false, T('lock.new_title')), T('lock.new_title'), `<div class="s3p-line" data-role="lock-line" hidden>${T('lock.new_for', { select: select('years', '', LOCK_YEARS.map((n) => [String(n), yearsText(n)]), '1', { aria: T('lock.how_long') }) })}</div>${hint(T('lock.new_hint'))}`)}
        <div class="form-grid-2">${select('project', T('bucket.project'), [['', T('bucket.no_project')], ...projects.map((p) => [p.id, p.name])], '')}
          ${select('owner', T('bucket.owner'), [['', T('bucket.owner_me')], ...programs.map((k) => [k.accessKeyId, T('bucket.owner_program', { name: programName(k) })])], '', { hint: T('bucket.owner_hint') })}</div>`)}`,
    footer: cancelBtn() + btn(T('bucket.create'), { variant: 'primary', act: 'create', main: true }),
    wire(w) {
      showLimit(w);
      const line = (message) => { w.role('group-line').textContent = message; };
      group = whoBox(w.role('group'), { api: ctx.api, say: line, onPick(picked) { if (picked) line(T('bucket.who_hint')); w.sync(); } });
      group.start('group');
      w.role('kind').addEventListener('change', () => {
        if (!limitTouched) showLimit(w);
        w.role('node')?.setOptions(nodeOptions(w.role('kind').value).map(([value, label]) => ({ value, label })), w.role('node').value);
      });
      showPlace(w);
      w.el.addEventListener('change', () => showPlace(w));
      w.role('limit').addEventListener('input', () => { limitTouched = true; showPlace(w); });
      w.role('lock').addEventListener('change', (e) => { w.role('lock-line').hidden = !e.detail.checked; });
      w.el.addEventListener('change', () => check(w));
    },
    ready: (w) => isBucketName(w.role('name').value.trim()) && !Number.isNaN(limitOf(w)) && !group?.undecided,
    dirty: (w) => w.role('name').value.trim() !== '',
    onClosed: () => group.stop(),
    on: {
      async create(w) {
        const value = (role) => w.role(role)?.value || null;
        const name = w.role('name').value.trim();
        const template = value('kind');
        await ctx.api.slow('SpaceCreate', { spec: {
          template, name, projectId: value('project'), quotaBytes: limitOf(w) ?? 0, groupId: group.picked?.id ?? null, ownerAccessKeyId: value('owner'), nodeId: place(w).nodeId,
          objectLock: w.role('lock').hasAttribute('checked'),
          defaultRetention: w.role('lock').hasAttribute('checked') ? { mode: 'GOVERNANCE', days: null, years: Number(value('years')) } : null,
        } });
        w.close();
        onMade();
        openReady(ctx, name);
      },
    },
  });

  /** A wrong value is marked once the person leaves the field, not while they type. */
  function check(w) {
    const name = w.role('name').value.trim();
    mark(w.role('name'), name && !isBucketName(name) ? T('bucket.name_wrong') : '');
    const limit = limitOf(w);
    mark(w.role('limit'), Number.isNaN(limit) ? T('limit.wrong') : '');
    w.sync();
  }
}

function openReady(ctx, name) {
  const card = (value, icon, heading, description) => `<tf-choice-card value="${value}" icon="${icon}" heading="${escapeAttr(heading)}" description="${escapeAttr(description)}"></tf-choice-card>`;
  openWindow({
    title: T('ready.title', { name }), icon: 'check-circle',
    body: `${text(T('ready.what_now'))}<tf-choice-group columns="2" data-role="next" aria-label="${escapeAttr(T('ready.next'))}">${card('program', 'key', T('ready.program'), T('ready.program_text'))}${card('files', 'upload', T('ready.files'), T('ready.files_text'))}</tf-choice-group>`,
    footer: closeBtn(),
    wire(w) {
      w.role('next').addEventListener('change', (e) => {
        w.close();
        if (e.detail.value === 'files') ctx.go({ bucket: name });
        else openNewKey(ctx, { bucket: name });
      });
    },
  });
}
