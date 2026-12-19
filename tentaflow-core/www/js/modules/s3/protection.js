// ===== File: modules/s3/protection.js - "Ochrona": previous versions and the ban on deletion =====

import { T, fmtList } from '/js/modules/s3/format.js';
import { LOCK_YEARS, yearsText } from '/js/modules/s3/bucket-new.js';
import { draftOf, parseDays, protectionAsks, protectionSteps } from '/js/modules/s3/cleanup-model.js';
import { btn, cancelBtn, errorHtml, esc, hint, ico, input, mark, openWindow, radios, retype, retyped, select, text, toggle } from '/js/modules/s3/ui.js';

const termText = (term) => (term[0] === 'y' ? yearsText(Number(term.slice(1))) : T('lock.days', { n: Number(term.slice(1)) }));

export function protectionSection(ctx, view, bucket) {
  const name = bucket.name;
  let alive = true;
  let config = null;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const on = (role) => at(role).hasAttribute('checked');

  const draft = () => ({ versions: on('versions'), days: at('days').value.trim(), lock: on('lock'), term: at('term').value, mode: at('mode').value });
  const steps = () => protectionSteps(config, draft());
  const unsaved = () => Boolean(config && at('versions')) && steps().length > 0;

  function draw() {
    const d = draftOf(config);
    const terms = [...new Set([...LOCK_YEARS.map((n) => `y${n}`), d.term])];
    const lockStays = config.objectLock ? T('versions.locked_on') : '';
    ctx.draw(`protection:${JSON.stringify(config)}`, () => `
      <div class="section-card"><div class="s3p-set">${toggle('versions', d.versions, T('versions.title'), { disabled: config.objectLock, title: lockStays })}<div><div class="s3p-name">${esc(T('versions.title'))}</div>
        <div data-role="versions-on"><div class="s3p-line">${T('versions.kept_for', { days: input('days', '', d.days, { type: 'number', min: 1, max: 36500, aria: T('versions.days') }) })}</div>${hint(T('versions.empty_forever'))}<div class="s3p-hint is-warn" data-role="days-note" hidden></div></div>
        <div data-role="versions-off" hidden>${text(T('versions.off_text'))}</div>
        ${lockStays ? hint(lockStays) : ''}</div></div></div>
      <div class="section-card"><div class="s3p-set">${toggle('lock', d.lock, T('lock.title'))}<div><div class="s3p-name">${esc(T('lock.title'))}</div>
        <div class="stack" data-role="lock-on" hidden><div class="s3p-line">${T('lock.line', { select: select('term', '', terms.map((t) => [t, termText(t)]), d.term, { aria: T('lock.how_long') }) })}</div>
          ${radios('mode', '', d.mode, [['GOVERNANCE', T('lock.governance'), 'GOVERNANCE'], ['COMPLIANCE', T('lock.compliance'), T('lock.compliance_hint'), { disabled: !config.complianceArchive }]])}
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
    ctx.body.querySelector('[data-act="save-protection"]').toggleAttribute('disabled', !steps().length || wrong || (d.lock && !d.versions));
  }

  const PART = { versions: 'versions.title', days: 'versions.days', lock: 'lock.title' };
  /** Every part is a save of its own; what went through stays, and the rest is named. */
  async function save(confirm = null) {
    const todo = steps();
    const done = [];
    for (const step of todo) {
      try {
        ({ config } = await ctx.api.slow(step.name, { bucket: name, ...step.fields, ...(step.part === 'lock' ? { confirm } : {}) }));
        done.push(step);
      } catch (err) {
        if (!done.length) throw err;
        throw Object.assign(new Error('partly saved'), { partly: true, cause: err, done: done.map((s) => T(PART[s.part])), left: todo.slice(done.length).map((s) => T(PART[s.part])) });
      }
    }
  }
  const finish = () => {
    if (!alive) return;
    ctx.notice('');
    draw();
    ctx.said(T('protect.saved'));
    // The list of files draws its locks and its switch by what the bucket keeps.
    ctx.buckets.delete(name);
  };
  const refuse = (err) => {
    if (!alive) return;
    if (!err.partly) { ctx.refused(err); return; }
    sync();
    ctx.notice(`<div class="tb-window-error" role="alert">${ico('alert')}<div><div>${esc(T('protect.partly', { done: fmtList(err.done), left: fmtList(err.left) }))}</div>${errorHtml(err.cause)}</div></div>`);
  };

  function ask(what) {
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
            await save(compliance ? name : null);
          } catch (err) {
            if (!err.partly) throw err;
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
    const what = protectionAsks(config, draft());
    if (what) { ask(what); return; }
    busy = true;
    b.setAttribute('disabled', '');
    try { await save(); finish(); } catch (err) { refuse(err); } finally { busy = false; if (alive && at('versions')) sync(); }
  };
  const onEdit = () => { if (config && at('versions')) sync(); };

  async function load() {
    const next = await ctx.api.config(name);
    if (!alive) return;
    config = next;
    draw();
  }

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      ctx.body.addEventListener('change', onEdit);
      ctx.body.addEventListener('input', onEdit);
      ctx.busy();
      try { await load(); } catch (err) { if (alive) ctx.failed(err); }
    },
    async refresh() {
      // What somebody is changing here is not replaced under their hands.
      if (!config || unsaved() || busy) return;
      try { await load(); } catch (err) { if (alive) ctx.refused(err); }
    },
    unsaved,
    stop() {
      alive = false;
      ctx.body.removeEventListener('click', onClick);
      ctx.body.removeEventListener('change', onEdit);
      ctx.body.removeEventListener('input', onEdit);
    },
  };
}
