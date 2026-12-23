// ===== File: modules/s3/search.js - "Szukaj": files of every bucket by name, date, size, kind and description =====
//
// The server answers with files this person may open and never says how many
// others there are. An answer has the way to the next one in it; one without
// files and with such a way means that the node looked as long as it may.

import { patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T, fileName, fmtList, fmtSize, fmtWhen, folderOf, pathOf } from '/js/modules/s3/format.js';
import { nodeAdvice, reasonCode } from '/js/modules/s3/errors.js';
import { FILE_KINDS, UNRECOGNISED, fieldInput, fieldLabel, kindCell, kindName, typedValue, valueOf, valueText } from '/js/modules/s3/describe-model.js';
import { SIZE_UNIT, asksMore, queryOf, readFind, writeFind, wrongIn } from '/js/modules/s3/search-model.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { btn, dateField, disclosure, emptyState, esc, input, loading, mark, nameCell, select, table, text, toggle, warning } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';

/** Files shown at first, and with each "Pokaż więcej". */
const PAGE = 50;
/** The most one answer brings. */
const MOST = 500;
/** How many times a node that found nothing yet is asked to look on, before the person is. */
const ASKS = 10;
/** A search that takes longer says so; a quick one would only flicker. */
const SLOW_MS = 400;
const WRONG = { size: 'find.wrong_size', less: 'find.wrong_less', earlier: 'find.wrong_earlier' };

export function searchPage(ctx, view) {
  const readings = createReadings();
  let find = readFind(view.find);
  /** Whether all the conditions are shown. */
  let wide = asksMore(find);
  /** What the files on the screen were looked for with. */
  let asked = writeFind(find);
  let store = null;
  let names = [];
  /** `{ files, next, fields, indexing, away, incomplete }` of everything shown. */
  let got = null;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);

  /** Asks from `after` until there are `count` files, or no more of them. */
  async function look(count, after = null) {
    const query = queryOf(find);
    const all = { files: [], next: after, fields: null, indexing: false, away: new Map(), incomplete: false };
    for (let i = 0; i < ASKS; i += 1) {
      const part = await ctx.api.find(query, Math.min(MOST, count - all.files.length), all.next);
      all.files.push(...part.files);
      all.fields ??= part.fields;
      all.indexing ||= part.indexing;
      all.incomplete ||= part.incomplete;
      for (const n of part.away) all.away.set(n.nodeId, n.name);
      all.next = part.next;
      if (!all.next || all.files.length >= count) break;
    }
    return { ...all, away: [...all.away.values()] };
  }

  // ---- the form ----

  /** The fields of the buckets that were looked in, and any other one something is asked of. */
  const fields = () => {
    const known = got?.fields || [];
    const others = Object.keys(find.fields).filter((name) => !known.some((f) => f.name === name));
    return [...known, ...others.map((name) => ({ name, label: null, holds: 'text', options: [] }))];
  };
  /** The beginning of a text is enough: the `*` that says so is the form's own. */
  const shownValue = (f) => { const v = find.fields[f.name] || ''; return f.holds === 'text' ? v.replace(/\*$/, '') : v; };
  const askedValue = (f, typed) => { const v = typedValue(f, typed); return v && f.holds === 'text' && !v.endsWith('*') ? `${v}*` : v; };

  const form = () => `${text(T('find.what'))}
    <div class="tf-toolbar"><tf-searchbox data-role="name" value="${escapeAttr(find.name)}" placeholder="${escapeAttr(T('find.name'))}"></tf-searchbox>
      ${select('kind', '', [['', T('find.any_kind')], ...FILE_KINDS.map((k) => [k, kindName(k)]), [UNRECOGNISED, T('what.unrecognised')]], find.kind, { aria: T('what.kind') })}</div>
    ${disclosure(T('find.more'), `<div class="s3p-find">${dateField('from', T('find.from'), find.from)}${dateField('to', T('find.to'), find.to)}
        ${input('min', T('find.min'), find.min, { suffix: SIZE_UNIT })}${input('max', T('find.max'), find.max, { suffix: SIZE_UNIT })}
        ${names.length > 1 ? select('bucket', T('find.bucket'), [['', T('find.any_bucket')], ...names.map((n) => [n, n])], find.bucket) : ''}
        <div data-role="fields"></div></div>
      <div class="s3p-bar"><span class="s3-switch">${toggle('versions', find.versions, T('find.versions'))}<span>${esc(T('find.versions'))}</span></span><span class="s3p-space"></span>${btn(T('find.clear'), { act: 'clear', size: 'sm', variant: 'ghost' })}</div>`, { role: 'more', open: wide })}
    <div data-role="warnings"></div>
    <div data-role="found">${loading()}</div>
    <div class="s3p-pager" data-role="rest"></div>`;

  function drawFields() {
    const host = at('fields');
    const all = fields();
    const key = JSON.stringify(all);
    if (host.__key === key) return;
    host.__key = key;
    host.innerHTML = all.map((f) => fieldInput(f, shownValue(f), { none: T('find.any_value') })).join('');
  }

  /** What the form holds now. */
  function readForm() {
    const value = (role) => String(at(role)?.value ?? '').trim();
    find = {
      ...Object.fromEntries(['name', 'kind', 'from', 'to', 'min', 'max', 'bucket'].map((k) => [k, value(k)])),
      versions: at('versions').checked,
      fields: Object.fromEntries(fields().map((f) => [f.name, askedValue(f, at(`f:${CSS.escape(f.name)}`)?.value)]).filter(([, v]) => v)),
    };
  }

  // ---- what was found ----

  const place = (f) => [f.bucket, ...pathOf(folderOf(f.key)).map((p) => p.name)].join(' / ');
  function row(f) {
    const about = got.fields.map((x) => [x, valueOf(f.metadata, x)]).filter(([, v]) => v);
    return {
      name: nameCell(fileName(f.key) || f.key, [place(f), f.latest ? '' : T('file.old_version')].filter(Boolean).join(', '), ctx.href({ bucket: f.bucket, key: f.key, version: f.latest ? null : f.versionId })),
      kind: kindCell(f.kind),
      about: `<span class="s3p-about" title="${escapeAttr(about.map(([x, v]) => `${fieldLabel(x)}: ${valueText(x, v)}`).join('\n'))}">${esc(about.map(([x, v]) => valueText(x, v)).join(', '))}</span>`,
      size: esc(fmtSize(f.size)),
      time: esc(fmtWhen(Number(f.modifiedAtMs))),
    };
  }

  function warnings() {
    const away = store.admin && got.away.length ? `${T('find.silent', { list: fmtList(got.away), n: got.away.length })} ${nodeAdvice()}` : got.away.length || got.incomplete ? T('find.incomplete') : '';
    return [away, got.indexing ? T('find.indexing') : ''].filter(Boolean).map(warning).join('');
  }

  function draw() {
    drawFields();
    patchHtml(at('warnings'), warnings());
    const { files, next } = got;
    patchHtml(at('found'), files.length
      ? table('files', [['name', T('files.col_name'), { width: '38%' }], ['kind', T('what.kind')], ['about', T('describe.card')], ['size', T('files.col_size')], ['time', T('find.col_time')]])
      : emptyState('search', T(next ? 'find.not_yet' : 'find.none_title'), next ? '' : T(asked ? 'find.none_text' : 'find.none_at_all')));
    setRowsIfChanged(at('files'), files.map(row));
    patchHtml(at('rest'), `${files.length ? `<span aria-live="polite">${esc(T(next ? 'find.first' : 'find.all', { n: files.length }))}</span>` : ''}${next ? btn(T(files.length ? 'find.next' : 'find.go_on'), { act: 'more', size: 'sm' }) : ''}`);
  }

  /** One search at a time counts: the newest. `work` gives what is shown after it. */
  async function run(work) {
    const slow = setTimeout(() => { if (readings.open && at('rest')) patchHtml(at('rest'), loading()); }, SLOW_MS);
    try {
      await readings.read(work, (next) => {
        got = next;
        ctx.notice('');
        draw();
      });
    } catch (err) {
      if (got && ctx.lost(err)) return;
      // The form stays, and the same search may be asked for again.
      asked = null;
      if (got) { ctx.refused(err); draw(); } else ctx.failed(err);
    } finally {
      clearTimeout(slow);
    }
  }

  function search() {
    readForm();
    const wrong = wrongIn(find);
    for (const role of ['min', 'max', 'to']) mark(at(role), wrong[role] ? T(WRONG[wrong[role]]) : '');
    if (Object.keys(wrong).length) return;
    const wanted = writeFind(find);
    if (wanted === asked) return;
    asked = wanted;
    ctx.address({ tab: 'search', find: asked });
    run(() => look(PAGE));
  }

  async function further() {
    const { files, next } = got;
    await run(async () => {
      try {
        const more = await look(PAGE, next);
        return { ...more, files: [...files, ...more.files], fields: got.fields };
      } catch (err) {
        // The node was started again since, or another one answers: the same files are looked for from the start.
        if (reasonCode(err) !== 'search_stale') throw err;
        return look(files.length + PAGE);
      }
    });
  }

  const acts = {
    more: further,
    clear() {
      find = readFind('');
      // The button stands among the conditions: they are filled in anew.
      wide = true;
      asked = '';
      ctx.address({ tab: 'search' });
      ctx.redraw();
      open();
      run(() => look(PAGE));
    },
  };
  const onClick = (e) => {
    const b = e.target.closest?.('[data-act]');
    if (b && got && !b.hasAttribute('disabled')) acts[b.dataset.act]?.();
  };

  function open() {
    ctx.mainFrame('search');
    ctx.draw('search', form);
    drawFields();
    at('name').addEventListener('search', search);
    at('kind').addEventListener('change', search);
    at('more').addEventListener('change', search);
    if (got) draw();
  }

  return {
    async start() {
      ctx.mainFrame('search');
      ctx.busy();
      ctx.body.addEventListener('click', onClick);
      try {
        store = await ctx.store();
        names = (await ctx.api.buckets(store.admin)).map((b) => b.name).sort((a, b) => a.localeCompare(b));
      } catch (err) {
        ctx.failed(err);
        return;
      }
      if (!readings.open) return;
      open();
      await run(() => look(PAGE));
    },
    /** What is on the screen, read anew; a long list that somebody walks through stays as it is. */
    async refresh() {
      if (got && got.files.length <= MOST) await run(() => look(Math.max(PAGE, got.files.length)));
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
