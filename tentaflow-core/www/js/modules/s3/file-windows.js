// ===== File: modules/s3/file-windows.js - link, protection and deletion of one file =====

import { T, endOfDay, fmtDay, fmtWhen, isoDay } from '/js/modules/s3/format.js';
import { cleanupOf } from '/js/modules/s3/cleanup-model.js';
import { allowedAt, guardOf } from '/js/modules/s3/rights.js';
import { btn, cancelBtn, check, closeBtn, common, copyText, dateField, hint, input, openWindow, retype, retyped, seg, setting, spacer, text, toggle } from '/js/modules/s3/ui.js';

const DAY_SECS = 86_400;
const LINK_SECS = { '1h': 3600, '1d': DAY_SECS, '7d': 7 * DAY_SECS };

/** "Link do pliku": the address is in this window's field and nowhere else; it goes when the window closes. */
export function openLink({ api, bucket, key, name }) {
  let turn = 0;
  async function make(w) {
    turn += 1;
    const mine = turn;
    const field = w.role('link');
    field.value = '';
    w.role('copy-link').setAttribute('disabled', '');
    w.error(null);
    try {
      const { links, expiresAtMs } = await api.presign(bucket.name, key, { downloadName: name, ttlSecs: LINK_SECS[w.role('for').value] });
      if (!w.open || mine !== turn) return;
      field.value = links[0].url;
      field.setAttribute('hint', T('link.hint', { when: fmtWhen(Number(expiresAtMs)) }));
      w.role('copy-link').removeAttribute('disabled');
    } catch (err) {
      if (w.open && mine === turn) w.error(err);
    }
  }
  openWindow({
    title: T('link.title'), subtitle: name, icon: 'link',
    body: `<div class="field"><label>${T('link.works_for')}</label>${seg('for', T('link.works_for'), [['1h', T('link.hour')], ['1d', T('link.day')], ['7d', T('link.week')]], '1h')}</div>
      ${input('link', T('file.link'), '', { readonly: true, hint: T('link.hint_any') })}`,
    footer: closeBtn() + `<tf-button variant="primary" icon="copy" data-act="copy-link" data-role="copy-link" disabled>${T('link.copy')}</tf-button>`,
    wire(w) {
      w.role('for').addEventListener('change', () => make(w));
      make(w);
    },
    on: { 'copy-link': (w) => copyText(w.role('link').value) },
  });
}

/**
 * "Ochrona pliku": the day before which the file cannot be deleted, and the
 * legal hold. Making either weaker needs the file's name retyped: the server
 * checks it too. The two are separate saves; what went through is not sent
 * again when the other is refused.
 */
export function openProtection({ api, bucket, key, name, version, entry, onSaved }) {
  const guard = guardOf(entry);
  const may = (action) => allowedAt(bucket.rights[action], key);
  const now = { day: guard.until ? isoDay(guard.until) : '', hold: guard.hold };
  const compliance = guard.mode === 'COMPLIANCE';
  const canShorten = !compliance && may('bypass_governance');
  const canRelease = may('remove_legal_hold');
  const asked = (w) => ({ day: w.role('until').value, hold: w.role('hold').hasAttribute('checked') });
  const weaker = (w) => {
    const next = asked(w);
    return (now.day && (!next.day || next.day < now.day)) || (now.hold && !next.hold);
  };
  const changed = (w) => { const next = asked(w); return next.day !== now.day || next.hold !== now.hold; };
  const refresh = (w) => {
    const need = Boolean(weaker(w));
    w.role('confirm').hidden = !need;
    w.sync();
  };
  let saved = false;
  openWindow({
    title: T('protect.title'), subtitle: name, icon: 'shield',
    body: `${dateField('until', T('protect.until'), now.day, {
      min: guard.until && !canShorten ? now.day : isoDay(Date.now()),
      hint: compliance ? T('protect.until_compliance') : T(canShorten || !guard.until ? 'protect.until_hint' : 'protect.until_no_right'),
    })}
      ${setting(toggle('hold', now.hold, T('hold.title'), { disabled: now.hold && !canRelease, title: now.hold && !canRelease ? T('hold.no_right') : '' }), T('hold.title'), hint(T(now.hold && !canRelease ? 'hold.no_right' : 'hold.hint')))}
      <div data-role="confirm" hidden>${retype(name)}</div>`,
    footer: (guard.on && (!guard.until || canShorten) && (!guard.hold || canRelease) ? btn(T('protect.remove'), { variant: 'ghost', act: 'clear' }) + spacer : '') + cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      w.role('until').addEventListener('change', () => refresh(w));
      w.role('hold').addEventListener('change', () => refresh(w));
    },
    ready: (w) => changed(w) && w.role('until').valid && (!weaker(w) || retyped(w, name)),
    dirty: changed,
    onClosed: () => { if (saved) onSaved(); },
    on: {
      clear(w) {
        w.role('until').value = '';
        w.role('hold').removeAttribute('checked');
        refresh(w);
        w.$('[data-role="retype"] input')?.focus();
      },
      async save(w) {
        const next = asked(w);
        const confirm = weaker(w) ? name : null;
        const place = { bucket: bucket.name, key, versionId: version || entry.versionId };
        if (next.day !== now.day) {
          await api.slow('ObjectRetentionSet', { ...place, mode: next.day ? guard.mode || 'GOVERNANCE' : null, untilMs: next.day ? endOfDay(next.day) : null, confirm });
          now.day = next.day;
          saved = true;
        }
        if (next.hold !== now.hold) {
          await api.slow('ObjectLegalHoldSet', { ...place, on: next.hold, confirm });
          now.hold = next.hold;
          saved = true;
        }
        w.close();
      },
    },
  });
}

/** "Usunąć plik?": in a bucket with versions it can be brought back; without them it is for good and asks for the name. */
export function openDelete({ ctx, api, bucket, key, name, onDone }) {
  const kept = bucket.info.versioning === 'enabled';
  openWindow({
    title: T(kept ? 'delete.title' : 'purge.title'), subtitle: name, icon: 'trash', width: kept ? 460 : 500,
    body: kept ? `<div data-role="text">${text(T('delete.can_restore'))}</div>` : `${text(T('delete.no_versions'))}${retype(name)}`,
    footer: cancelBtn() + btn(kept ? common('delete') : T('file.purge'), { variant: 'danger', act: 'delete', main: true }),
    ready: (w) => kept || retyped(w, name),
    wire(w) {
      // How long the bucket keeps a deleted file is known only to those who may read its settings.
      if (!kept || !bucket.manage) return;
      api.config(bucket.name).then((config) => {
        const days = cleanupOf(config.cleanup).noncurrentDays;
        if (w.open && days) w.role('text').innerHTML = text(T('delete.can_restore_days', { n: days }));
      }, () => {});
    },
    on: {
      async delete(w) {
        const { results } = await api.slow('ObjectDelete', { bucket: bucket.name, keys: [key], permanent: !kept });
        const refused = results.find((r) => r.error);
        if (refused) throw Object.assign(new Error(refused.error.code), { reason: refused.error });
        w.close();
        ctx.said(T('delete.done', { name }));
        onDone();
      },
    },
  });
}

/**
 * "Usunąć plik na stałe?": asks the server first what would go and what stays,
 * then for the name. The server counts the marks a deletion leaves among what
 * goes; `marks` says how many of them there are, since nobody else calls one a version.
 */
export async function openPurge({ ctx, api, bucket, key, name, versionIds, marks = 0, onDone }) {
  const bypass = allowedAt(bucket.rights.bypass_governance, key);
  let plan = null;
  const ask = (w) => api.slow('ObjectPurge', { bucket: bucket.name, key, versionIds, bypassGovernance: w?.role('bypass')?.hasAttribute('checked') || false, dryRun: true, confirm: '' });
  const one = versionIds.length > 0;

  const says = () => {
    const removed = Number(plan.removed);
    const kept = Number(plan.keptTotal);
    const lines = [];
    const older = removed - marks - 1;
    if (removed) lines.push(one ? T('purge.version') : older > 1 ? T('purge.with_versions', { n: older }) : T(older === 1 ? 'purge.with_version' : 'purge.alone'));
    if (kept) {
      const until = Math.max(0, ...plan.kept.map((k) => Number(k.reason.params?.until_ms || 0)));
      const hold = plan.kept.some((k) => k.reason.code === 'legal_hold');
      lines.push(T(hold ? 'purge.kept_hold' : until ? 'purge.kept_until' : 'purge.kept', { n: kept, day: until ? fmtDay(until) : '' }));
    }
    return lines.map(text).join('');
  };
  const byGovernance = () => plan.kept.some((k) => k.reason.code === 'retention' && k.reason.params?.mode !== 'COMPLIANCE');

  plan = await ask(null);
  const offer = bypass && byGovernance();
  openWindow({
    title: T(one ? 'purge.title_version' : 'purge.title'), subtitle: name, icon: 'trash', width: 500,
    body: `<div class="stack" data-role="says">${says()}</div>${offer ? check('bypass', T('purge.bypass')) : ''}${retype(name)}`,
    footer: cancelBtn() + btn(T('file.purge'), { variant: 'danger', act: 'purge', main: true }),
    ready: (w) => Number(plan.removed) > 0 && retyped(w, name),
    wire(w) {
      w.role('bypass')?.addEventListener('change', () => w.run(async () => {
        plan = await ask(w);
        w.role('says').innerHTML = says();
      }));
    },
    on: {
      async purge(w) {
        const answer = await api.slow('ObjectPurge', { bucket: bucket.name, key, versionIds, bypassGovernance: w.role('bypass')?.hasAttribute('checked') || false, dryRun: false, confirm: name });
        w.close();
        ctx.said(answer.done ? T('purge.done', { name }) : T('purge.running', { name }));
        onDone();
      },
    },
  });
}
