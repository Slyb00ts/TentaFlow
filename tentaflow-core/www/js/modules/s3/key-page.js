// ===== File: modules/s3/key-page.js - one key: what it may do, exchanging it, switching it off and deleting it =====

import { T, daysLeft, endOfDay, fmtDay, fmtDayOrToday, fmtList, fmtWhen, fmtWhenIn, isoDay, tailOf } from '/js/modules/s3/format.js';
import { localError, nodeAdvice } from '/js/modules/s3/errors.js';
import { SOON_DAYS, isFree, keyState, ownerText, placesOfAnswer, suggestedEnd, untilText } from '/js/modules/s3/key-model.js';
import { knownOf, stateOfKey } from '/js/modules/s3/keys.js';
import { scopeLines, scopeOf } from '/js/modules/s3/rights.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { openConnect, openSecret } from '/js/modules/s3/key-new.js';
import { btn, cancelBtn, common, copyText, dangerZone, dateField, dzRow, esc, mono, openWindow, radios, retype, retyped, select, text, vrow, vrows, whyOff } from '/js/modules/s3/ui.js';

const DAY_SECS = 86_400;

export function keyPage(ctx, view) {
  const id = view.access;
  const readings = createReadings();
  let key = null;
  let known = null;
  let places = null;
  let away = [];
  /** Some node has not said when it last saw the key, so it may have been used later than is known. */
  let unsure = false;
  /** Another key has the same name: the end of the identifier tells them apart. */
  let twin = false;
  /** Who runs the store is told which node did not answer; anybody else what to do. */
  let admin = false;
  const crumbs = (name) => [[T('tab.keys'), { tab: 'keys' }], [name]];

  const used = () => (key.lastUsedAtMs == null ? T('key.never') : fmtWhen(Number(key.lastUsedAtMs)));
  function what() {
    if (key.kind === 'user' && isFree(key.scope)) return esc(T(key.userId === known.meId ? 'key.free' : 'key.free_person'));
    if (!places) return esc(T('common.unknown'));
    if (!places.length) return esc(T('key.nowhere'));
    return places.flatMap((p) => scopeLines(p).map((line) => `<div>${esc(`${p.bucket}: ${line}`)}</div>`)).join('');
  }

  function draw() {
    const s = keyState(key);
    const off = s.state === 'off';
    const creator = known.people.find((u) => u.id === key.createdBy)?.name || (key.createdBy === known.meId ? T('key.you') : '');
    const fresh = key.lastUsedAtMs == null && s.state !== 'off' && s.state !== 'ended';
    // Two keys of one name are told apart by the end of the identifier, as on the list.
    const label = twin ? `${key.name} (${tailOf(id)})` : key.name;
    ctx.frame({
      crumbs: crumbs(label), title: `${esc(label)} ${stateOfKey(key)}`, sub: esc(ownerText(key, known)),
      actions: btn(T('rotate.title'), { icon: 'rotate', act: 'rotate', variant: fresh || off ? 'secondary' : 'primary', off: off ? T('rotate.off') : '' })
        + (fresh ? btn(T('ready.program'), { variant: 'primary', icon: 'link', act: 'connect' }) : '')
        + whyOff([off ? T('rotate.off') : '']),
    });
    const program = key.kind === 'service';
    ctx.draw(JSON.stringify([key, places, away, unsure]), () => `<div class="section-card">${vrows(
      vrow(T('key.can'), what(), { hint: !away.length ? '' : admin ? `${T('keys.away', { list: fmtList(away) })} ${nodeAdvice()}` : T('keys.away_other') }),
      key.scope.createBuckets ? vrow(T('newkey.create'), esc(T('common.yes'))) : '',
      key.scope.sourceIps.length ? vrow(T('newkey.addresses'), esc(key.scope.sourceIps.join(', '))) : '',
      vrow(T('key.until'), esc(untilText(key))),
      vrow(T('key.used'), esc(used()), { hint: unsure ? T('key.used_here') : '' }),
      vrow(T('secret.id'), mono(key.accessKeyId), { action: btn(common('copy'), { size: 'sm', variant: 'ghost', icon: 'copy', act: 'copy-id', aria: T('common.copy_what', { what: T('secret.id') }) }) }),
      vrow(T('key.made'), esc([fmtDayOrToday(Number(key.createdAtMs)), creator].filter(Boolean).join(', '))),
    )}</div>
    ${dangerZone(T('key.stop'),
    off ? dzRow(`<b>${esc(T('key.is_off'))}</b> ${esc(T(program ? 'key.is_off_program' : 'key.is_off_text'))}`, btn(T('key.turn_on'), { size: 'sm', act: 'on' }))
      : dzRow(`<b>${esc(T('key.turn_off'))}.</b> ${esc(T(program ? 'key.turn_off_program' : 'key.turn_off_text'))}`, btn(T('key.turn_off'), { size: 'sm', act: 'off' })),
    dzRow(`<b>${esc(common('delete'))}.</b> ${esc(T('key.delete_text'))}`, btn(common('delete'), { size: 'sm', variant: 'danger', act: 'delete' })))}`);
  }

  const load = () => readings.read(
    () => Promise.all([ctx.api.keys(), knownOf(ctx), ctx.api.keyRights([id]).catch(() => null), ctx.store().catch(() => null)]),
    ([keys, who, rights, store]) => {
      const found = keys.find((k) => k.accessKeyId === id);
      if (!found) throw localError('no_such_access_key');
      // Every node knows only the uses it has served itself; the latest of them counts.
      const used = Math.max(Number(found.lastUsedAtMs ?? 0), rights?.used.get(id) ?? 0);
      key = { ...found, lastUsedAtMs: used || null };
      twin = keys.some((k) => k !== found && k.name === found.name);
      known = who;
      places = rights ? placesOfAnswer(rights, id) : null;
      away = rights ? rights.away.filter(Boolean) : [];
      unsure = (!rights || rights.incomplete || rights.away.length > 0) && store?.addresses.length > 1;
      admin = Boolean(store?.admin);
      draw();
    },
  );

  async function setStatus(active) {
    await ctx.api.slow('KeySetStatus', { accessKeyId: id, active });
    ctx.said(T(active ? 'key.on_done' : 'key.off_done', { name: key.name }));
    await load();
  }

  function openDelete() {
    const it = key;
    const last = it.lastUsedAtMs == null ? T(unsure ? 'key.delete_never_here' : 'key.delete_never')
      : `${T(it.kind === 'service' ? 'key.delete_used_program' : 'key.delete_used', { when: fmtWhenIn(it.lastUsedAtMs) })}${unsure ? ` ${T('key.delete_elsewhere')}` : ''}`;
    openWindow({
      title: T('key.delete_title'), subtitle: it.name, icon: 'trash', width: 500,
      body: `${twin ? text(T('key.delete_twin', { tail: tailOf(id) })) : ''}${text(`${T(it.kind === 'service' ? 'key.delete_program' : 'key.delete_any')} ${last} ${T('common.no_undo')}`)}${retype(it.name)}`,
      footer: cancelBtn() + btn(T('unsaved.delete'), { variant: 'danger', act: 'delete', main: true }),
      ready: (w) => retyped(w, it.name),
      on: {
        async delete(w) {
          await ctx.api.slow('KeyDelete', { accessKeyId: id });
          w.close();
          ctx.said(T('key.deleted', { name: it.name }));
          ctx.go({ tab: 'keys' }, { replace: true });
        },
      },
    });
  }

  function openRotate() {
    const end = key.expiresAtMs == null ? null : Number(key.expiresAtMs);
    const left = end == null ? null : daysLeft(end);
    const longer = left != null && left <= SOON_DAYS;
    const same = end == null ? [T('rotate.no_end')] : [T('rotate.same', { day: fmtDay(end) }), left > 0 && left <= SOON_DAYS ? T('rotate.in_days', { n: left }) : ''];
    // An end that has passed cannot be given again.
    const options = [['new', T(end == null ? 'rotate.with_end' : 'rotate.longer')], ...(left == null || left > 0 ? [['same', ...same]] : [])];
    openWindow({
      title: T('rotate.title'), subtitle: key.name, icon: 'rotate',
      body: `${text(T('rotate.text'))}
        ${select('old', T('rotate.old'), [['86400', T('rotate.old_day')], ['604800', T('rotate.old_week')], ['0', T('rotate.old_now')]], '86400')}
        ${radios('term', T('rotate.new'), longer ? 'new' : options.at(-1)[0], options)}
        <div data-role="until-field">${dateField('until', T('key.until'), suggestedEnd(), { min: isoDay(Date.now() + DAY_SECS * 1000), hint: T('newkey.until_hint') })}</div>`,
      footer: cancelBtn() + btn(T('rotate.title'), { variant: 'primary', act: 'rotate', main: true }),
      wire(w) {
        const sync = () => { w.role('until-field').hidden = w.role('term').value !== 'new'; w.sync(); };
        w.role('term').addEventListener('change', sync);
        sync();
      },
      ready: (w) => w.role('term').value !== 'new' || w.role('until').valid,
      on: {
        async rotate(w) {
          const overlapSecs = Number(w.role('old').value);
          const until = w.role('until').value;
          const renewed = w.role('term').value === 'new';
          const store = await ctx.store();
          const { key: made, secret } = await ctx.api.slow('KeyRotate', {
            accessKeyId: id, overlapSecs, revokeSessions: overlapSecs === 0, newExpiresAtMs: renewed ? (until ? endOfDay(until) : 0) : null,
          });
          w.close();
          const old = overlapSecs === 0 ? 'now' : overlapSecs === DAY_SECS ? 'day' : 'week';
          openSecret(ctx, {
            key: made, secret, store,
            rotated: { text: T(`rotate.after_${old}`), unsaved: T(`unsaved.rotated_${old}`) },
            onDone: () => ctx.go({ access: made.accessKeyId }, { replace: true }),
          });
        },
      },
    });
  }

  async function connect() {
    const store = await ctx.store();
    const all = await ctx.api.buckets(store.admin);
    const named = places?.length && !(key.kind === 'user' && isFree(key.scope)) ? places : [];
    openConnect(ctx, { key, buckets: named.length ? named.map((p) => p.bucket) : null, writes: !named.length || named.some((p) => scopeOf(p.write)), all, store, later: true });
  }

  const acts = { rotate: openRotate, connect, 'copy-id': () => copyText(id), on: () => setStatus(true), off: () => setStatus(false), delete: openDelete };
  let busy = false;
  const onClick = async (e) => {
    const b = e.target.closest?.('[data-act]');
    if (!b || b.hasAttribute('disabled') || busy || !key || !acts[b.dataset.act]) return;
    busy = true;
    try { ctx.notice(''); await acts[b.dataset.act](); } catch (err) { ctx.refused(err); } finally { busy = false; }
  };

  return {
    async start() {
      ctx.root.addEventListener('click', onClick);
      ctx.changedKeys = () => load().catch(() => {});
      ctx.frame({ crumbs: crumbs(T('tab.keys')), title: esc(T('common.loading')) });
      ctx.busy();
      try {
        await load();
      } catch (err) {
        ctx.frame({ crumbs: crumbs(id), title: esc(id) });
        ctx.failed(err);
      }
    },
    async refresh() {
      if (!key) return;
      try { await load(); } catch (err) { if (!ctx.lost(err)) ctx.refused(err); }
    },
    stop() {
      readings.stop();
      ctx.changedKeys = null;
      ctx.root.removeEventListener('click', onClick);
    },
  };
}
