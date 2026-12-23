// ===== File: modules/s3/keep-window.js - "Czas przechowywania": of a bucket, of one file, and the files that did not go to the archive =====

import { T, fmtDay, fmtNumber } from '/js/modules/s3/format.js';
import { errorText, reasonCode } from '/js/modules/s3/errors.js';
import { FILE_KINDS, kindName, termText } from '/js/modules/s3/describe-model.js';
import { archivesFor, fileGoes, formOf, goesAny, keepText, keepingOf, kindsLeft, kindsText, stopsCleanup, termOptions, whatGoes, whenText } from '/js/modules/s3/keep-model.js';
import { btn, cancelBtn, check, closeBtn, common, esc, field, hint, ico, item, list, meetingBox, note, openWindow, radios, seg, select, text } from '/js/modules/s3/ui.js';

/** What will be deleted, in yellow; nothing is saved until the person has said yes to it. */
const deletes = (html, sure) => `<div class="s3p-warning" role="status">${ico('warning')}<div class="stack"><div>${html}</div>${check('sure', sure)}</div></div>`;
const counted = (key, n) => T(key, { n, count: fmtNumber(n) });

const rowHtml = (form, files) => (k, i) => {
  const kinds = [k.kind, ...kindsLeft(form, files, FILE_KINDS)];
  return `<div class="s3p-pair">${select(`kind-${i}`, '', kinds.map((x) => [x, kindName(x)]), k.kind, { aria: T('keep.kind') })}
    ${select(`term-${i}`, '', termOptions(), String(k.days), { aria: T('keep.how_long') })}
    ${btn('', { act: 'drop', id: i, icon: 'trash', variant: 'ghost', aria: T('keep.drop_what', { kind: kindName(k.kind) }), title: common('delete') })}</div>`;
};

/** What the setting does to the files that are here. */
function goesHtml(form, { files, startsMs }, config) {
  const goes = whatGoes(form, files, startsMs);
  const toArchive = form.then === 'archive';
  const rest = [
    goes.locked ? counted('keep.locked', goes.locked) : '',
    goes.sealed ? counted('keep.sealed', goes.sealed) : '',
    stopsCleanup(config) ? T('keep.cleanup_stops') : '',
  ];
  const say = (...all) => all.filter(Boolean).map(esc).join(' ');
  if (!goesAny(form, files)) return hint([T('keep.stay'), ...rest].filter(Boolean).join(' '));
  if (!goes.files) return rest.some(Boolean) ? note(say(...rest)) : '';
  const when = whenText(goes.first);
  if (toArchive) return note(say(counted('keep.moves', goes.files), T('keep.first_moved', { when }), ...rest));
  return form.then ? deletes(`<b>${esc(counted('keep.deletes', goes.files))}</b> ${say(T('keep.first_deleted', { when }), ...rest)}`, T('keep.sure')) : '';
}

/**
 * How long the files of a bucket stay. `held` is what the bucket holds now (`api.keeping`), `buckets` those this
 * person sees, `serverOf(bucket)` the name of its node when it is another one.
 */
export function openKeeping(ctx, name, config, { held, buckets, serverOf, saved }) {
  let seen = config;
  let told = held;
  let form = formOf(config);
  let was = '';
  const archives = archivesFor(name, buckets);
  // The bucket set already may be one this person does not see.
  if (form.archive && !archives.some((b) => b.name === form.archive)) archives.push({ name: form.archive });
  const nameOf = (b) => { const server = serverOf(b); return server ? T('keep.on_server', { name: b.name, server }) : b.name; };
  const deleting = () => form.then === 'remove' && whatGoes(form, told.files, told.startsMs).files > 0;
  const changed = () => JSON.stringify(keepingOf(form)) !== was;

  function drawKinds(w) { w.role('kinds').innerHTML = form.kinds.map(rowHtml(form, told.files)).join(''); }
  function draw(w) {
    const goes = goesAny(form, told.files);
    w.role('then-box').hidden = !goes;
    w.role('archive-box').hidden = !goes || form.then !== 'archive';
    const html = goesHtml(form, told, seen);
    const box = w.role('goes');
    // The yes was said to other numbers.
    if (box.__html !== html) { box.__html = html; box.innerHTML = html; }
    w.sync();
  }
  function read(w) {
    const days = w.role('days').value;
    const then = w.role('then').value || '';
    form = {
      days: days === '' || days == null ? form.days : Number(days),
      kinds: form.kinds.map((_, i) => ({ kind: w.role(`kind-${i}`).value, days: Number(w.role(`term-${i}`).value) })),
      then, archive: then === 'archive' ? w.role('archive').value : form.archive,
    };
  }

  /** Somebody saved first: theirs is told, what is chosen here stays in the window. */
  async function meet(w) {
    seen = await ctx.api.config(name);
    was = JSON.stringify(keepingOf(formOf(seen)));
    draw(w);
    w.met(meetingBox({ title: T('keep.met'), theirs: [keepText(seen), kindsText(seen)].filter(Boolean), then: T('met.then') }));
  }

  openWindow({
    title: T('keep.title'), subtitle: name, icon: 'clock', width: 560,
    body: `${field(T('keep.how_long'), seg('days', T('keep.how_long'), termOptions(), form.days == null ? '' : String(form.days)), form.days == null ? T('keep.odd', { now: keepText(config) }) : '')}
      <div data-role="then-box">${radios('then', T('keep.then'), form.then || (archives.length ? 'archive' : ''), [['remove', T('keep.delete')], ['archive', T('keep.archive'), archives.length ? '' : T('keep.archive_none'), { disabled: !archives.length }]])}</div>
      <div data-role="archive-box">${select('archive', T('keep.archive_name'), [...(archives.length > 1 && !form.archive ? [['', T('names.pick')]] : []), ...archives.map((b) => [b.name, nameOf(b)])], form.archive || (archives.length === 1 ? archives[0].name : ''))}</div>
      ${field(T('keep.others_title'), '<div class="stack" data-role="kinds"></div>')}
      <div class="s3p-act">${btn(T('keep.add'), { size: 'sm', variant: 'ghost', icon: 'plus', act: 'add' })}</div>
      <div data-role="goes" aria-live="polite"></div>`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      drawKinds(w);
      read(w);
      // The archive the window proposes is not the person's work.
      was = JSON.stringify(keepingOf(form));
      draw(w);
      for (const event of ['change', 'input']) {
        w.role('content').addEventListener(event, (e) => {
          const role = e.target.closest('[data-role]')?.dataset.role || '';
          if (role === 'sure') return;
          read(w);
          // Each kind has one time, so a kind that is taken is not offered to the others.
          if (role.startsWith('kind-')) { drawKinds(w); w.role(role).focus?.(); }
          draw(w);
        });
      }
    },
    ready: (w) => form.days != null && changed() && (!goesAny(form, told.files) || form.then === 'remove' || Boolean(form.then && form.archive)) && (!deleting() || w.role('sure')?.checked === true),
    dirty: changed,
    on: {
      add(w) {
        read(w);
        const [kind] = kindsLeft(form, told.files, FILE_KINDS);
        if (!kind) return;
        // The other time is the reason for the row: the one that keeps files is offered first.
        form.kinds.push({ kind, days: form.days ? 0 : 90 });
        drawKinds(w);
        draw(w);
        w.role(`kind-${form.kinds.length - 1}`).focus?.();
      },
      drop(w, b) {
        read(w);
        form.kinds.splice(Number(b.dataset.id), 1);
        drawKinds(w);
        draw(w);
      },
      async save(w) {
        try {
          await ctx.api.slow('BucketKeepingSet', { bucket: name, keeping: keepingOf(form), understood: deleting(), revision: seen.keepingRevision });
        } catch (err) {
          if (reasonCode(err) === 'keeping_changed') { await meet(w); return; }
          // Files came since the window was opened: the person is asked about the number that is true now.
          if (reasonCode(err) === 'keeping_removes') { told = await ctx.api.keeping(name, true); draw(w); }
          throw err;
        }
        w.close();
        ctx.said(T('settings.saved'));
        await saved();
      },
    },
  });
}

const USUAL = 'usual';
/** Another time for one file. `save(days)`: `null` = as the whole bucket. */
export function openFileTerm({ subtitle, keeping, writtenMs, save }) {
  const was = keeping.ownDays == null ? USUAL : String(keeping.ownDays);
  const chosen = (w) => w.role('term').value;
  const goes = (w) => { const v = chosen(w); return fileGoes(keeping, writtenMs, v === USUAL ? keeping.usualDays : Number(v)); };
  const over = (w) => !keeping.archive && goes(w)?.over === true;
  function goesText(at) {
    if (!at) return hint(T('keep.file_stays'));
    if (!at.over) return hint(T(keeping.archive ? 'keep.file_archive' : 'keep.file_delete', { day: fmtDay(at.at) }));
    return keeping.archive ? note(esc(T('keep.over_archive'))) : deletes(`<b>${esc(T('keep.over_delete'))}</b>`, T('keep.sure_file'));
  }
  openWindow({
    title: T('keep.title'), subtitle, icon: 'clock', width: 460,
    body: `${radios('term', T('keep.how_long_file'), was, [[USUAL, T('keep.as_bucket', { term: termText(keeping.usualDays) })], ...termOptions()])}<div data-role="goes" aria-live="polite"></div>`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      const show = () => { w.role('goes').innerHTML = goesText(goes(w)); w.sync(); };
      w.role('term').addEventListener('change', show);
      show();
    },
    ready: (w) => chosen(w) !== was && (!over(w) || w.role('sure')?.checked === true),
    on: {
      async save(w) {
        const v = chosen(w);
        await save(v === USUAL ? null : Number(v));
        w.close();
      },
    },
  });
}

/** The files whose time is over and that did not go to the archive, each with the reason. */
export function openStaying({ name, stay, staying, hrefOf }) {
  const more = staying - stay.length;
  openWindow({
    title: T('keep.staying_title'), subtitle: name, icon: 'clock', width: 560,
    body: `${text(T('keep.staying_text'))}${list(...stay.map((f) => item({ name: f.key, sub: errorText({ reason: f.why }), href: hrefOf(f.key) })))}${more > 0 ? hint(counted('keep.staying_more', more)) : ''}`,
    footer: closeBtn(),
  });
}
