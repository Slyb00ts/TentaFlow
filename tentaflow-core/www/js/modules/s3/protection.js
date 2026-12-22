// ===== File: modules/s3/protection.js - "Ochrona": previous versions and the ban on deletion =====

import { T, fmtList } from '/js/modules/s3/format.js';
import { LOCK_YEARS, yearsText } from '/js/modules/s3/bucket-new.js';
import { draftOf, parseDays, protectionAsks, protectionSteps, rebase } from '/js/modules/s3/cleanup-model.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { decide, mergeValue } from '/js/modules/s3/merge.js';
import { cleanupDifferences } from '/js/modules/s3/settings.js';
import { createReadings, snapshot } from '/js/modules/s3/snapshot.js';
import { btn, cancelBtn, choicesIn, errorHtml, esc, hint, ico, input, mark, meetingBox, openWindow, radios, resultHtml, retype, retyped, select, text, toggle } from '/js/modules/s3/ui.js';

const termText = (term) => (term[0] === 'y' ? yearsText(Number(term.slice(1))) : T('lock.days', { n: Number(term.slice(1)) }));

const WHAT = { versions: 'versions.title', days: 'protect.what_days', lock: 'lock.title', term: 'protect.what_term', mode: 'protect.what_mode' };
/** One field of the form in words: "Zakaz usuwania: włączony". */
const valueText = (field, value) => {
  if (field === 'versions' || field === 'lock') return T(value ? 'common.on' : 'common.off');
  if (field === 'days') return value === '' ? T('versions.forever') : T('lock.days', { n: Number(value) });
  if (field === 'term') return termText(value);
  return T(value === 'COMPLIANCE' ? 'protect.mode_compliance' : 'protect.mode_governance');
};
/** The fields that say something in a form: days only with versions, the term and mode only with the ban. */
const shown = (d) => Object.keys(WHAT).filter((f) => (f === 'days' ? d.versions : f === 'term' || f === 'mode' ? d.lock : true));

export function protectionSection(ctx, view, bucket) {
  const name = bucket.name;
  const readings = createReadings();
  /** The settings the form was drawn from: what is saved is said against them, and against no later ones. */
  let config = null;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const on = (role) => at(role).hasAttribute('checked');

  const draft = () => ({ versions: on('versions'), days: at('days').value.trim(), lock: on('lock'), term: at('term').value, mode: at('mode').value });
  const steps = () => protectionSteps(config, draft());
  const unsaved = () => Boolean(config && at('versions')) && (steps().length > 0 || clashes.length > 0);
  /** After somebody else was first: the fields both changed, each waiting for the person's choice. */
  let clashes = [];
  let merged = {};
  const undecided = () => clashes.some((c) => !c.chosen);

  function draw(d = draftOf(config)) {
    const terms = [...new Set([...LOCK_YEARS.map((n) => `y${n}`), d.term])];
    const lockStays = config.objectLock ? T('versions.locked_on') : '';
    ctx.draw(`protection:${JSON.stringify([config, d])}`, () => `
      <div class="section-card"><div class="s3p-set">${toggle('versions', d.versions, T('versions.title'), { disabled: config.objectLock, title: lockStays })}<div><div class="s3p-name">${esc(T('versions.title'))}</div>
        <div data-role="versions-on"><div class="s3p-line">${T('versions.kept_for', { days: input('days', '', d.days, { type: 'number', min: 1, max: 36500, aria: T('versions.days') }) })}</div>${hint(T('versions.empty_forever'))}<div class="s3p-hint is-warn" data-role="days-note" hidden></div></div>
        <div data-role="versions-off" hidden>${text(T('versions.off_text'))}</div>
        ${lockStays ? hint(lockStays) : ''}</div></div></div>
      <div class="section-card"><div class="s3p-set">${toggle('lock', d.lock, T('lock.title'))}<div><div class="s3p-name">${esc(T('lock.title'))}</div>
        <div class="stack" data-role="lock-on" hidden><div class="s3p-line">${T('lock.line', { select: select('term', '', terms.map((t) => [t, termText(t)]), d.term, { aria: T('lock.how_long') }) })}</div>
          ${radios('mode', '', d.mode, [['GOVERNANCE', T('lock.governance'), T('lock.governance_hint')], ['COMPLIANCE', T('lock.compliance'), T('lock.compliance_hint'), { disabled: !config.complianceArchive }]])}
          ${config.complianceArchive ? '' : text(T('lock.compliance_off'))}
          ${text(T('lock.sent_keep'))}</div>
        <div data-role="lock-off">${text(T('lock.off_text'))}</div>
        <div class="s3p-hint is-warn" data-role="lock-note" hidden>${esc(T('error.versions_off'))}</div></div></div></div>
      <div class="section-card"><div class="s3p-set"><div><div class="s3p-name">${esc(T('hold.title'))}</div>${text(T('hold.where'))}</div></div></div>
      <div class="s3p-act">${btn(T('protect.save'), { variant: 'primary', icon: 'save', act: 'save-protection' })}</div>`);
    sync();
  }

  function sync() {
    const d = draft();
    at('versions-on').hidden = !d.versions;
    at('versions-off').hidden = d.versions;
    at('lock-on').hidden = !d.lock;
    at('lock-off').hidden = d.lock;
    // The ban holds versions; without them there is nothing to hold.
    at('lock-note').hidden = !(d.lock && !d.versions);
    const days = parseDays(d.days);
    const was = parseDays(draftOf(config).days);
    const fewer = d.versions && days && (was == null || days < was);
    at('days-note').hidden = !fewer;
    at('days-note').textContent = fewer ? T('versions.fewer', { n: days }) : '';
    const wrong = d.versions && Number.isNaN(days);
    mark(at('days'), wrong ? T('error.invalid_field', { field: T('field.days') }) : '');
    ctx.body.querySelector('[data-act="save-protection"]').toggleAttribute('disabled', (!steps().length && !clashes.length) || wrong || (d.lock && !d.versions) || undecided());
    const box = ctx.root.querySelector('[data-role="protect-met"] [data-role="met-result"]');
    if (box) box.innerHTML = resultHtml(result());
  }

  const PART = { versions: 'versions.title', days: 'versions.days', lock: 'lock.title' };
  /**
   * Saves what the person saw and pressed, each part on its own; what went
   * through stays, and the rest is named. `todo` was worked out from the form
   * once: a later look at the settings does not change what is sent.
   */
  async function save(todo, confirm = null) {
    const done = [];
    for (const step of todo) {
      try {
        const answer = await ctx.api.slow(step.name, { bucket: name, ...step.fields, ...(step.part === 'lock' ? { confirm } : {}) });
        take(answer.config);
        done.push(step);
      } catch (err) {
        if (reasonCode(err) === 'cleanup_changed') {
          throw Object.assign(new Error('met'), { met: await ctx.api.config(name) });
        }
        if (!done.length) throw err;
        throw Object.assign(new Error('partly saved'), { partly: true, cause: err, done: done.map((s) => T(PART[s.part])), left: todo.slice(done.length).map((s) => T(PART[s.part])) });
      }
    }
  }
  /** Newer settings under the form: what the person has touched in it stays as they left it. */
  function take(next) {
    if (!readings.open) return;
    const d = rebase(config, draft(), next);
    config = snapshot(next);
    draw(d);
  }
  /** What a save will leave, each field said once, with whose change it is. */
  function result() {
    if (!clashes.length && !Object.keys(merged).length) return [];
    const d = draft();
    return shown(d).filter((f) => !clashes.some((c) => c.id === f && !c.chosen)).map((f) => {
      const line = `${T(WHAT[f])}: ${valueText(f, d[f])}`;
      const clash = clashes.find((c) => c.id === f);
      const from = clash ? clash.chosen : d[f] === draftOf(config)[f] ? merged[f]?.from : 'mine';
      return from === 'mine' ? T('met.by_mine', { line }) : from === 'theirs' ? T('met.by_theirs', { line }) : line;
    });
  }
  /**
   * Somebody saved other settings first. Fields changed only here keep the
   * person's value, fields changed only there show theirs, and a field both
   * changed waits for the person to choose: nothing is saved over theirs unseen.
   */
  function meet(now) {
    const [was, mine, theirs] = [draftOf(config), draft(), draftOf(now)];
    merged = Object.fromEntries(Object.keys(theirs).map((f) => [f, mergeValue(was[f], mine[f], theirs[f])]));
    // The fields of this form in its words; the rest of the cleanup as the cleanup window says it: it stays as they left it.
    const said = [...shown(theirs).filter((f) => was[f] !== theirs[f]).map((f) => `${T(WHAT[f])}: ${valueText(f, theirs[f])}`), ...cleanupDifferences(config.cleanup, now.cleanup, ['noncurrentDays'])];
    clashes = Object.keys(merged).filter((f) => merged[f].from === 'clash').map((f) => ({ id: f, what: T(WHAT[f]), theirs: valueText(f, merged[f].theirs), mine: valueText(f, merged[f].mine), chosen: '' }));
    config = snapshot(now);
    draw(Object.fromEntries(Object.keys(merged).map((f) => [f, merged[f].from === 'clash' ? merged[f].mine : merged[f].value])));
    ctx.notice(`<div data-role="protect-met">${meetingBox({ title: T('protect.met'), theirs: said, clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') })}</div>`);
  }
  const onChoice = (e) => {
    const box = e.target.closest?.('[data-role="protect-met"]');
    if (!box || !config || !at('versions')) return;
    const chosen = choicesIn(box, clashes);
    const d = draft();
    for (const c of clashes) { c.chosen = chosen[c.id]; if (c.chosen) d[c.id] = decide(merged[c.id], c.chosen).value; }
    draw(d);
  };
  const settled = () => { clashes = []; merged = {}; };
  const finish = () => {
    settled();
    // The list of files draws its locks and its switch by what the bucket keeps.
    ctx.buckets.delete(name);
    ctx.said(T('protect.saved'));
    if (!readings.open) return;
    ctx.notice('');
    draw();
  };
  const refuse = (err) => {
    if (!readings.open) return;
    if (err.met) { meet(err.met); return; }
    if (!err.partly) { ctx.refused(err); return; }
    ctx.notice(`<div class="tb-window-error" role="alert">${ico('alert')}<div><div>${esc(T('protect.partly', { done: fmtList(err.done), left: fmtList(err.left) }))}</div>${errorHtml(err.cause)}</div></div>`);
  };

  function ask(what, todo) {
    const compliance = what === 'compliance';
    const { term } = draft();
    openWindow({
      title: T(compliance ? 'lock.ask_compliance_title' : 'lock.ask_title'), subtitle: name, icon: 'lock', width: 520,
      body: text(T(compliance ? 'lock.ask_compliance' : 'lock.ask', { term: termText(term) })) + (compliance ? retype(name) : text(T('lock.ask_keeps'))),
      footer: cancelBtn() + btn(T('lock.turn_on'), { variant: compliance ? 'danger' : 'primary', act: 'agree', main: true }),
      ready: (w) => !compliance || retyped(w, name),
      on: {
        async agree(w) {
          try {
            await save(todo, compliance ? name : null);
          } catch (err) {
            if (!err.partly && !err.met) throw err;
            w.close();
            refuse(err);
            return;
          }
          w.close();
          finish();
        },
      },
    });
  }

  let busy = false;
  const onClick = async (e) => {
    const b = e.target.closest?.('[data-act="save-protection"]');
    if (!b || b.hasAttribute('disabled') || busy) return;
    const todo = steps();
    if (!todo.length) {
      // Every clash went the other person's way: nothing of this person's is left to save.
      settled();
      ctx.notice('');
      ctx.said(T('met.kept_theirs'));
      draw();
      return;
    }
    const what = protectionAsks(config, draft());
    if (what) { ask(what, todo); return; }
    busy = true;
    b.setAttribute('disabled', '');
    try { await save(todo); finish(); } catch (err) { refuse(err); } finally { busy = false; if (readings.open && at('versions')) sync(); }
  };
  const onEdit = () => { if (config && at('versions')) sync(); };

  const load = () => readings.read(() => ctx.api.config(name), (next) => { config = snapshot(next); draw(); });

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      ctx.root.addEventListener('change', onChoice);
      ctx.body.addEventListener('change', onEdit);
      ctx.body.addEventListener('input', onEdit);
      ctx.busy();
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    async refresh() {
      // What somebody is changing here is not replaced under their hands.
      if (!config || unsaved() || busy) return;
      try {
        // ... nor what they began to change while the answer was on its way.
        await readings.read(() => ctx.api.config(name), (next) => { if (!unsaved() && !busy) { config = snapshot(next); draw(); } });
      } catch (err) {
        if (!ctx.lost(err)) ctx.refused(err);
      }
    },
    unsaved,
    stop() {
      readings.stop();
      ctx.body.removeEventListener('click', onClick);
      ctx.root.removeEventListener('change', onChoice);
      ctx.body.removeEventListener('change', onEdit);
      ctx.body.removeEventListener('input', onEdit);
    },
  };
}
