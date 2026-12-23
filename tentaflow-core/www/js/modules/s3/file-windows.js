// ===== File: modules/s3/file-windows.js - link, protection and deletion of one file =====

import { T, endOfDay, fmtDay, fmtWhen, isoDay } from '/js/modules/s3/format.js';
import { errorText, reasonCode } from '/js/modules/s3/errors.js';
import { restoreDays } from '/js/modules/s3/cleanup-model.js';
import { allowedAt, guardOf } from '/js/modules/s3/rights.js';
import { btn, cancelBtn, check, closeBtn, common, copyText, dateField, hint, input, loading, openWindow, retype, retyped, seg, setting, spacer, text, toggle } from '/js/modules/s3/ui.js';

const DAY_SECS = 86_400;
const LINK_SECS = { '1h': 3600, '1d': DAY_SECS, '7d': 7 * DAY_SECS };
const LOOK_MS = 2000;

/**
 * Links to the very version on the screen; `pinned` says whether they are.
 * Where versions are off there is one content and nothing to name. Reading a
 * version by its name is a right of its own: somebody without it still gets
 * the current file, by the file's name alone.
 */
export async function linkToShown({ api, bucket, key, entry, old }, fields) {
  const versionId = entry.versionId && entry.versionId !== 'null' ? entry.versionId : null;
  try {
    return { ...await api.presign(bucket.name, key, { ...fields, versionId }), pinned: versionId !== null };
  } catch (err) {
    if (versionId === null || old || reasonCode(err) !== 'access_denied') throw err;
    return { ...await api.presign(bucket.name, key, fields), pinned: false };
  }
}

/** "Link do pliku": the address is in this window's field and nowhere else; it goes when the window closes. */
export function openLink(shown) {
  let turn = 0;
  async function make(w) {
    turn += 1;
    const mine = turn;
    const field = w.role('link');
    field.value = '';
    w.role('copy-link').setAttribute('disabled', '');
    w.error(null);
    try {
      const { links, expiresAtMs, pinned } = await linkToShown(shown, { downloadName: shown.name, ttlSecs: LINK_SECS[w.role('for').value] });
      if (!w.open || mine !== turn) return;
      field.value = links[0].url;
      field.setAttribute('hint', T('link.hint', { when: fmtWhen(Number(expiresAtMs)) }));
      w.role('leads').textContent = T(pinned ? 'link.pinned' : 'link.by_name');
      w.role('copy-link').removeAttribute('disabled');
    } catch (err) {
      if (w.open && mine === turn) w.error(err);
    }
  }
  openWindow({
    title: T('link.title'), subtitle: shown.name, icon: 'link',
    body: `<div class="field"><label>${T('link.works_for')}</label>${seg('for', T('link.works_for'), [['1h', T('link.hour')], ['1d', T('link.day')], ['7d', T('link.week')]], '1h')}</div>
      <div>${input('link', T('file.link'), '', { readonly: true, hint: T('link.hint_any') })}<div class="s3p-hint" data-role="leads"></div></div>`,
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
export function openProtection({ api, bucket, key, name, entry, onSaved }) {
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
        const place = { bucket: bucket.name, key, versionId: entry.versionId };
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

/**
 * "Usunąć plik?": in a bucket with versions it can be brought back; without
 * them it is for good and asks for the name. Only the file that was shown
 * goes: when somebody has replaced it, nothing is deleted and `onMet` gets
 * the refusal.
 */
export function openDelete({ ctx, api, bucket, key, name, entry, onDone, onMet }) {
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
        const days = restoreDays(config.cleanup, key);
        if (w.open && days) w.role('text').innerHTML = text(T('delete.can_restore_days', { n: days }));
      }, () => {});
    },
    on: {
      async delete(w) {
        const { results } = await api.slow('ObjectDelete', { bucket: bucket.name, keys: [key], permanent: !kept, expected: [{ key, versionId: entry.versionId, etag: entry.etag }] });
        const refused = results.find((r) => r.error);
        const err = refused && Object.assign(new Error(refused.error.code), { reason: refused.error });
        if (err && reasonCode(err) !== 'object_changed') throw err;
        w.close();
        if (err) { onMet(err); return; }
        ctx.said(T('delete.done', { name }));
        onDone();
      },
    },
  });
}

const PROTECTED = ['retention', 'legal_hold', 'lock_unreadable'];

/**
 * How many versions stay and why: "2 wersje zostaną, bo są chronione do
 * 18.12.2027." One that stays for another reason, such as a missing right, is
 * counted apart, with that reason.
 */
function keptText(answer, tense) {
  const others = answer.kept.filter((k) => !PROTECTED.includes(k.reason.code));
  const n = Number(answer.keptTotal) - others.length;
  const until = Math.max(0, ...answer.kept.map((k) => Number(k.reason.params?.until_ms || 0)));
  const hold = answer.kept.some((k) => k.reason.code === 'legal_hold');
  return [
    n > 0 && T(`purge.${tense}${hold ? '_hold' : until ? '_until' : ''}`, { n, day: until ? fmtDay(until) : '' }),
    others.length > 0 && `${T(`purge.${tense}_other`, { n: others.length })} ${errorText(others[0])}`,
  ].filter(Boolean).join(' ');
}

/**
 * "Usunąć plik na stałe?": asks the server first what would go and what stays,
 * then for the name. What is agreed to is the set of versions that was shown
 * (`plan`): when it has changed, the new one is shown and asked about again.
 * The end says what really happened. `onDone`: nothing of it is left;
 * `onLeft(message)`: something is.
 */
export function openPurge({ ctx, api, bucket, key, name, versionIds, onDone, onLeft }) {
  const one = versionIds.length > 0;
  const ask = (bypassGovernance) => api.purgePlan({ bucket: bucket.name, key, versionIds, bypassGovernance });
  let plan = null;
  let timer = null;
  /** What to say when the window is closed before the work has ended. */
  let closing = '';
  const removed = () => Number(plan.removed);
  /** A file of which only the mark of its deletion is left: the mark goes. */
  const onlyMark = () => !removed() && !Number(plan.keptTotal) && Number(plan.markers) > 0;
  const bypass = (w) => w.role('bypass')?.hasAttribute('checked') || false;

  const says = () => {
    const older = removed() - 1;
    return [
      onlyMark() ? T('purge.only_mark') : !removed() ? T('purge.nothing')
        : one ? T('purge.version') : older > 1 ? T('purge.with_versions', { n: older }) : T(older === 1 ? 'purge.with_version' : 'purge.alone'),
      keptText(plan, 'kept'),
    ].filter(Boolean).map(text).join('');
  };
  const show = (w, next) => { plan = next; w.role('says').innerHTML = says(); };

  /** What the server did, in its own numbers: the end of the work is not yet the end of the file. */
  function finish(w, answer) {
    const went = Number(answer.removed);
    const left = keptText(answer, 'left');
    closing = '';
    w.close();
    if (left || (!went && !onlyMark())) {
      onLeft([went ? T('purge.done_part', { n: went, name }) : T('purge.done_none', { name }), left].filter(Boolean).join(' '));
      return;
    }
    ctx.said(T(one ? 'purge.done_version' : 'purge.done', { name }));
    onDone();
  }

  /** Many versions go in the background; while the window is open it follows them. */
  function follow(w, answer) {
    closing = T('purge.running', { name });
    w.content(text(closing) + (Number(answer.removed) ? text(T('purge.so_far', { n: Number(answer.removed) })) : ''));
    w.footer(closeBtn());
    timer = setTimeout(async () => {
      try {
        const now = await api.ask('ObjectPurgeStatus', { bucket: bucket.name, key, work: answer.work });
        if (w.open) (now.done ? finish : follow)(w, now);
      } catch (err) {
        // The work may be over or still going on, unless it was refused at its start;
        // the page shows what is left when the window closes.
        closing = reasonCode(err) === 'plan_changed' ? errorText(err) : T('purge.unknown', { name });
        if (w.open) w.content(text(closing));
      }
    }, LOOK_MS);
  }

  const offer = () => allowedAt(bucket.rights.bypass_governance, key) && plan.kept.some((k) => k.reason.code === 'retention' && k.reason.params?.mode !== 'COMPLIANCE');
  const opened = openWindow({
    title: T(one ? 'purge.title_version' : 'purge.title'), subtitle: name, icon: 'trash', width: 500,
    body: loading(),
    footer: cancelBtn() + btn(T('file.purge'), { variant: 'danger', act: 'purge', main: true }),
    ready: (w) => plan !== null && (removed() > 0 || onlyMark()) && retyped(w, name),
    works: () => closing,
    onClosed() { clearTimeout(timer); if (closing) onLeft(closing); },
    on: {
      async purge(w) {
        let answer;
        try {
          answer = await api.slow('ObjectPurge', { bucket: bucket.name, key, versionIds, bypassGovernance: bypass(w), dryRun: false, confirm: name, plan: plan.plan });
        } catch (err) {
          if (reasonCode(err) !== 'plan_changed') throw err;
          show(w, await ask(bypass(w)));
          w.$('[data-role="retype"]').value = '';
          throw err;
        }
        if (answer.done) { finish(w, answer); return; }
        follow(w, answer);
      },
    },
  });
  // A file of many versions takes a while to look through, and the window can be closed meanwhile.
  ask(false).then((first) => {
    if (!opened.open) return;
    plan = first;
    opened.content(`<div class="stack" data-role="says">${says()}</div>${offer() ? check('bypass', T('purge.bypass')) : ''}${retype(name)}`);
    opened.role('bypass')?.addEventListener('change', () => opened.run(async () => show(opened, await ask(bypass(opened)))));
    opened.el.focusFirst?.();
  }, (err) => {
    if (!opened.open) return;
    opened.content('');
    opened.footer(closeBtn());
    opened.error(err);
  });
}
