// ===== File: modules/s3/checks-window.js - what a bucket asks of those who send files: "Sprawdzanie plików" =====

import { T } from '/js/modules/s3/format.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { mergeValue } from '/js/modules/s3/merge.js';
import { btn, cancelBtn, common, disclosure, esc, hint, meetingBox, mono, openWindow, setting, text, toggle } from '/js/modules/s3/ui.js';

const CHECKSUM_HEADERS = ['x-amz-checksum-sha256', 'Content-MD5', 'x-amz-meta-source-sha256'];
const PARTS = { checksumRequired: 'checks.require', refuseSameContent: 'checks.same' };

/** "każdy plik musi mieć sumę kontrolną, ten sam plik tylko raz" */
export const checksText = (t) => [T(t.checksumRequired ? 'checks.required' : 'checks.optional'), t.refuseSameContent ? T('checks.once') : ''].filter(Boolean).join(', ');

/** `require` opens the window with the requirement already turned on. */
export function openChecks(ctx, name, config, { require = false, saved }) {
  let was = { ...config.transfer };
  let revision = config.transferRevision;
  const asked = (w) => Object.fromEntries(Object.keys(PARTS).map((f) => [f, w.role(f).checked]));
  const changed = (w) => { const a = asked(w); return Object.keys(PARTS).some((f) => a[f] !== was[f]); };
  const showNote = (w) => { w.role('note').hidden = was.checksumRequired || !w.role('checksumRequired').checked; };

  /** Somebody saved first: what this person changed stays, the rest is as it is there now. */
  function meet(w, now) {
    const mine = asked(w);
    const theirs = now.transfer;
    const said = Object.keys(PARTS).filter((f) => theirs[f] !== was[f]).map((f) => T('checks.met_line', { what: T(PARTS[f]), value: T(theirs[f] ? 'common.on' : 'common.off') }));
    for (const f of Object.keys(PARTS)) w.role(f).checked = mergeValue(was[f], mine[f], theirs[f]).value;
    was = { ...theirs };
    revision = now.transferRevision;
    showNote(w);
    w.met(meetingBox({ title: T('checks.met'), theirs: said, then: T('met.then') }));
  }

  openWindow({
    title: T('checks.title'), subtitle: name, icon: 'check', width: 540,
    body: `${setting(toggle('checksumRequired', was.checksumRequired || require, T('checks.require')), T('checks.require'), `${text(T('checks.require_text'))}<div class="s3p-hint is-warn" data-role="note">${esc(T('checks.require_note'))}</div>`)}
      ${setting(toggle('refuseSameContent', was.refuseSameContent, T('checks.same')), T('checks.same'), text(T('checks.same_text')))}
      ${disclosure(T('fields.programs'), `${text(T('checks.headers'))}<div>${CHECKSUM_HEADERS.map(mono).join('<br>')}</div>${text(T('checks.source_id'))}<div>${mono('x-amz-meta-source-id')}</div>${hint(T('checks.parts'))}`)}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      w.role('checksumRequired').addEventListener('change', () => showNote(w));
      showNote(w);
    },
    ready: changed,
    dirty: changed,
    on: {
      async save(w) {
        try {
          await ctx.api.slow('BucketTransferSet', { bucket: name, transfer: asked(w), revision });
        } catch (err) {
          if (reasonCode(err) !== 'transfer_changed') throw err;
          meet(w, await ctx.api.config(name));
          return;
        }
        w.close();
        ctx.said(T('settings.saved'));
        await saved();
      },
    },
  });
}

/** Whether to read the older files now: how much there is to read is said before anything begins. */
export function openSums(ctx, name, { files, bytes }, sizeText, started) {
  openWindow({
    title: T('sums.ask'), subtitle: name, icon: 'check', width: 500,
    body: `${text(T('sums.text', { n: Number(files), size: sizeText(bytes) }))}${hint(T('sums.where'))}`,
    footer: cancelBtn() + btn(T('sums.start'), { variant: 'primary', act: 'start', main: true }),
    on: {
      async start(w) {
        await ctx.api.slow('BucketSums', { bucket: name, run: true });
        w.close();
        await started();
      },
    },
  });
}
