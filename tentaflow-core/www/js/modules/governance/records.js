// ============ File: records.js - Versioned processing activities and breach reports with separately authorized links. ============

import { escapeHtml as e } from '/js/utils.js';
import { mergeSet, mergeValue } from '/js/modules/s3/merge.js';
import '/js/components/tf-choice-card.js';
import { fieldList, gaps, registerRight, severity, states } from './list.js';
import { apart, assetLabels, changedAt, notesOf, placeNotes, told } from './place.js';
import {
  area, assetName, banner, bindMore, btn, card, changes, conflicted, facts, fieldName, findAssets, footer, glyph, history, input, instant, label, local,
  lookup, message, moment, named, on, person, recordField, ref, refused, revisionText, select, status, suggestions, t, technical, text, tiles, title, tr,
  value, when,
} from './widgets.js';

const fields = {
  activity: ['legalBasis', 'categories', 'subjects', 'recipients', 'transfers', 'erasure', 'safeguards'],
  breach: ['source', 'detectedAt', 'severity', 'impact', 'measures', 'dpaNotifiedAt', 'subjectsNotifiedAt'],
};
const severities = ['low', 'medium', 'high', 'critical'];

function detailValue(key, raw) {
  if (key.endsWith('At')) return raw ? e(when(raw)) : '';
  return key === 'severity' ? severity(raw) : text(raw);
}

function detailEditor(key, raw) {
  if (key.endsWith('At')) {
    return input(key, local(raw), `type="datetime-local" step="1" ${key === 'detectedAt' ? 'required' : ''}`);
  }
  if (key === 'source') return input(key, raw, 'required maxlength="1024"');
  if (key === 'severity') return select(key, severities.map((s) => [s, t('severity_' + s)]), raw || 'medium');
  return area(key, raw);
}

/// What a form holds of an entry besides its links, without the spaces around a text, as the form reads it.
function content(kind, { title = '', status, ownerId, description = '', details }) {
  const held = { title, status, ownerId: ownerId ?? '', description, ...Object.fromEntries(fields[kind].map((key) => [key, details[key] ?? ''])) };
  return Object.fromEntries(Object.entries(held).map(([key, raw]) => [key, raw.trim()]));
}

const readEntry = ({ state, send }, offset) => send('GetRecord', { kind: state.tab, entryId: state.id, offset });

/// The entry as it is now, with every change saved after the revision `since`.
async function latest(view, since) {
  const { row, history: rows, people, total } = await readEntry(view, 0);
  while (rows.length < Number(total) && rows.at(-1)?.revision > since + 1) {
    const page = await readEntry(view, rows.length);
    // Saved once more meanwhile, so the pages do not follow each other.
    if (page.row.entry.revision !== row.entry.revision) return latest(view, since);
    if (!page.history.length) break;
    rows.push(...page.history);
    people.push(...page.people);
  }
  return { row, since: rows.filter(({ revision }) => revision > since), people };
}

/// The assets named by the changes of links.
const relinked = (rows) => rows.flatMap((row) => row.fields).filter(({ field }) => field === 'asset_ids')
  .flatMap(({ before, after }) => `${before} | ${after}`.split(' | ')).filter(Boolean);

const namesIn = (assets, people) => new Map([...[...assets.values()].map((asset) => [asset.value, asset.label]), ...people]);

/// What others saved while the form was open, beside what it holds. A field changed on both sides
/// waits for a choice; nothing is taken over or dropped in silence.
function comparison(kind, { since, clashes }, names) {
  if (!since.length) return `<div data-met tabindex="-1">${banner(t('links_shown'), '', 'info')}</div>`;
  const versions = ['saved', 'mine'].map((side) => `<tf-choice-card value="${side}" heading="${tr('version_' + side)}"></tf-choice-card>`).join('');
  const choices = clashes.map(({ key }) => {
    const name = tr(recordField(kind, fieldName(key)));
    return `<section class="dg-clash"><header><h4 id="dg-choose-${key}">${name}</h4>${btn('edit_in_form', 'to-field', 'ghost', `data-to="${key}"`)}</header>
      <tf-choice-group marked data-choice="${key}" aria-required="true" aria-labelledby="dg-choose dg-choose-${key}">${versions}</tf-choice-group></section>`;
  });
  return `<div data-met tabindex="-1" role="region" aria-label="${tr('met')}">${card('met', `<p class="dg-hint">${tr('met_hint')}</p>
    <h3>${tr('met_since')}</h3>${history(since, { kind, names, compared: clashes.map(({ key }) => fieldName(key)) })}
    ${choices.length ? `<h3 id="dg-choose">${tr('met_choose')}</h3>${choices.join('')}` : ''}<div data-own></div>`)}</div>`;
}

/// The linked assets among those known by a name.
const among = (assets, ids) => ids.map((id) => assets.get(id)).filter(Boolean);

function linked(view, ids, assets, notes, editing) {
  if (!view.can('links.read')) return message(t('links_restricted'));
  if (!ids.length) return message(t('no_assets'));
  // Without the catalogue right nothing here has a name, so only their number is told.
  if (!view.can('catalog.read')) return message(t('assets_hidden', { count: ids.length }));
  return `<ul class="dg-linked">${ids.map((id) => {
    const { label: name, kind } = assets.get(id) ?? {};
    return `<li>${glyph('file-text')}<div>${editing ? e(named(name, 'catalog')) : ref('catalog', id, name)}
      ${kind ? `<div class="dg-secondary">${e([label('kind_', kind), notes.get(id)].filter(Boolean).join(' · '))}</div>` : ''}</div>
      ${editing ? btn('unlink', 'unlink', 'ghost', `data-id="${e(id)}" icon="x"`) : ''}</li>`;
  }).join('')}</ul>`;
}

/// `met` is what the form held when the entry turned out to be changed by somebody else, laid on
/// `row`, the entry as they left it. It lives only as long as the form.
function recordForm(view, row, assets, met = null) {
  const { host, state, can, send } = view;
  const kind = state.tab;
  const entry = row?.entry ?? {
    kind, entryId: '', revision: 0, status: states[kind][0], details: {}, assetIds: [],
  };
  if (!can(registerRight(kind) + '.write') || (row && !row.writableHere)) throw new Error(t('denied'));
  const saved = content(kind, entry);
  const start = met?.values ?? saved;
  let owner = start.ownerId || null;
  const ids = [...(met?.ids ?? entry.assetIds)];
  const linksShown = can('links.read');
  const editLinks = linksShown && can('catalog.read');
  const people = new Map(met?.people);
  if (row?.owner) people.set(row.owner.id, row.owner.name);
  const statusOptions = states[kind].map((s) => [s, t('status_' + s)]);
  const heading = row ? 'edit_' + kind : 'new_' + kind;
  view.entitle(entry.title || t(kind + '_one'));
  host.innerHTML = title(kind === 'activity' ? 'list' : 'alert', t(heading), { sub: entry.title || t(kind + '_intro') })
    + `<div data-editing>${met ? comparison(kind, met, namesIn(assets, people)) : ''}
      ${card('basic', `<div data-lacks role="status"></div><div class="dg-fields">
        ${input('title', start.title, 'maxlength="384" required')}
        ${select('status', statusOptions, start.status)}
        ${lookup('ownerId')}
        <div class="dg-wide">${area('description', start.description, 8192, kind === 'activity' ? 'purpose' : 'description')}</div>
      </div>`)}
      ${card('asset_ids', (editLinks ? lookup('assets', 'find_asset') : '') + '<div data-links></div>')}
      ${card(kind + '_details', `<div class="dg-fields">${fields[kind].map((key) => detailEditor(key, start[key])).join('')}</div>`)}
      ${area('reason', met?.reason) + footer()}</div>`;
  const owned = host.querySelector('[data-field="ownerId"]');
  const ownerName = (id) => people.get(id) || (id ? t('unavailable_account') : '');
  owned.value = met?.ownerName ?? ownerName(owner);
  owned.addEventListener('input', () => { owner = null; });
  suggestions(host, 'ownerId', async (query) => {
    const page = await send('ListMembers', { query });
    return page.rows.map((member) => ({ value: member.id, label: member.name }));
  }, (id, name) => {
    owner = id;
    people.set(id, name);
  });

  const links = host.querySelector('[data-links]');
  let notes = notesOf(apart(among(assets, ids)));
  function paint() {
    links.innerHTML = linked(view, ids, assets, notes, true);
    repaint();
  }
  const readNotes = placeNotes(view, (known) => {
    // A comparison may have replaced this form while the places were read.
    if (!links.isConnected) return;
    notes = known;
    paint();
  });
  const readDetails = () => Object.fromEntries(fields[kind].map((key) => [
    key, key.endsWith('At') ? instant(value(host, key), entry.details[key]) : value(host, key),
  ]));
  const lacking = () => gaps({
    entry: { ...entry, description: value(host, 'description'), ownerId: owner, assetIds: ids, details: readDetails() },
    owner: { active: owner !== entry.ownerId || row?.owner?.active },
  }, can('links.read'));
  /// Keeps saying what is still needed, so nothing has to be learnt from a refusal.
  function paintLacks() {
    const missing = lacking();
    const draft = value(host, 'status') === 'draft';
    const copy = missing.length ? t(draft ? 'draft_lacks' : 'lacks', { fields: fieldList(missing) }) : t('fields_complete');
    const line = host.querySelector('[data-lacks]');
    if (line.textContent !== copy) line.innerHTML = `<p class="dg-note ${missing.length && row && !draft ? 'warning' : ''}">${e(copy)}</p>`;
  }
  const typed = () => content(kind, {
    title: value(host, 'title'), status: value(host, 'status'), ownerId: owner, description: value(host, 'description'), details: readDetails(),
  });
  const compared = met && bindComparison();

  /// Lets the reader choose between the two versions of a field and go on editing either. Both
  /// texts are kept for as long as the form is open, with whatever was changed in them.
  function bindComparison() {
    const field = (key) => host.querySelector(`[data-field="${key}"]`);
    const group = (key) => host.querySelector(`[data-choice="${key}"]`);
    const held = (key) => key === 'ownerId' ? { id: owner, name: owned.value } : field(key).value;
    // Of each version: what its editor holds, what a save would take of it, and what it was when compared.
    const versions = new Map(met.clashes.map(({ key, saved: raw, mine }) => [key, {
      saved: { held: key === 'ownerId' ? { id: raw || null, name: ownerName(raw) } : key.endsWith('At') ? local(raw) : raw, now: raw, first: raw },
      mine: { held: held(key), now: mine, first: mine },
    }]));
    const chosen = new Map();
    const keep = (key, now) => Object.assign(versions.get(key)[chosen.get(key) ?? 'mine'], { held: held(key), now: now[key] });
    for (const { key } of met.clashes) {
      group(key).addEventListener('change', ({ detail }) => {
        keep(key, typed());
        chosen.set(key, detail.value);
        const text = versions.get(key)[detail.value].held;
        if (key === 'ownerId') {
          owner = text.id;
          owned.value = text.name;
        } else field(key).value = text;
      });
    }
    host.querySelector('[data-met]').addEventListener('click', ({ target }) => {
      const key = target.closest('[data-to]')?.dataset.to;
      if (!key) return;
      field(key).scrollIntoView({ block: 'center' });
      field(key).focus();
    });
    const undecided = () => met.clashes.map(({ key }) => key).filter((key) => !chosen.has(key));
    /// Every card says what choosing it would save, and what that was before it was edited here.
    function paintVersions(now) {
      // Who goes on writing in a field has chosen their own text.
      for (const key of undecided()) {
        if (JSON.stringify(held(key)) === JSON.stringify(versions.get(key).mine.held)) continue;
        chosen.set(key, 'mine');
        group(key).value = 'mine';
      }
      const names = namesIn(assets, people);
      for (const [key, pair] of versions) {
        keep(key, now);
        const words = (raw) => raw ? revisionText(fieldName(key), raw, names) : t('not_given');
        for (const [side, { held: { id, name }, now: text, first }] of Object.entries(pair)) {
          const version = group(key).querySelector(`[value="${side}"]`);
          const edited = text !== first;
          // A name that was typed but not picked from the list is not going to be saved.
          version.description = key === 'ownerId' && name && !id ? t('pick_owner') : words(text);
          version.setAttribute('pill', edited ? t('version_edited') : '');
          if (edited !== (version.features.length > 0)) version.features = edited ? [{ lead: t('version_first'), text: ` ${words(first)}` }] : [];
        }
      }
    }
    function paintOwn(now) {
      const own = host.querySelector('[data-own]');
      if (!own) return;
      const rows = Object.keys(now).filter((key) => !versions.has(key) && now[key] !== saved[key] && (key !== 'ownerId' || owner || !owned.value))
        .map((key) => ({ field: fieldName(key), before: saved[key], after: now[key] }));
      const [before, after] = [entry.assetIds, ids].map((list) => list.toSorted().join(' | '));
      if (before !== after) rows.push({ field: 'asset_ids', before, after });
      own.innerHTML = rows.length ? `<h3>${tr('met_own')}</h3><div class="dg-history">${changes(rows, { kind, names: namesIn(assets, people) })}</div>`
        : versions.size ? '' : message(t('met_same'));
    }
    /// Stops a save while a field waits for a choice, and leads to the first such field.
    function asks() {
      const [first] = undecided();
      if (!first) return false;
      host.querySelector('[data-errors]').innerHTML = '<div data-asked></div>';
      paintAsked();
      group(first).closest('.dg-clash').scrollIntoView({ block: 'start' });
      group(first).focus({ preventScroll: true });
      return true;
    }
    /// Names only what still waits. Any other error has taken the place of this one and stays.
    function paintAsked() {
      const asked = host.querySelector('[data-asked]');
      if (!asked) return;
      const open = undecided();
      for (const { key } of met.clashes) group(key).setAttribute('aria-invalid', String(open.includes(key)));
      const copy = t('choose_versions', { fields: fieldList(open.map((key) => recordField(kind, fieldName(key)))) });
      if (!open.length) asked.remove();
      else if (asked.textContent !== copy) asked.innerHTML = message(copy, 'danger');
    }
    function refresh() {
      const now = typed();
      paintVersions(now);
      paintOwn(now);
      paintAsked();
    }
    return { asks, refresh };
  }

  function repaint() {
    paintLacks();
    compared?.refresh();
  }
  paint();
  for (const type of ['input', 'change']) host.querySelector('[data-editing]').addEventListener(type, repaint);
  if (editLinks) {
    host.querySelector('[data-field="assets"]').setAttribute('clear-on-select', '');
    const refresh = suggestions(host, 'assets', async (query, offer) => {
      const options = await findAssets(query, async (text) => {
        const page = await send('ListAssets', { query: text, limit: 100 });
        return page.rows.filter((r) => !r.removedAt).map((r) => ({
          value: r.assetId, label: assetName(r.name, r.kind), kind: r.kind, description: label('kind_', r.kind), hint: changedAt(r.updatedAt),
          disabled: ids.includes(r.assetId),
        }));
      });
      return told(view, options, offer);
    }, (id, name, box) => {
      if (!id || ids.includes(id)) return;
      const { kind, hint } = box.options.find((option) => option.value === id);
      ids.push(id);
      assets.set(id, { value: id, label: name, kind, hint });
      paint();
      readNotes(among(assets, ids));
    });
    view.reread = () => {
      readNotes(among(assets, ids));
      refresh(host.querySelector('[data-field="assets"]').value.trim());
    };
    links.addEventListener('click', (event) => {
      const button = event.target.closest('[data-action="unlink"]');
      if (!button) return;
      const at = ids.indexOf(button.dataset.id);
      if (at >= 0) ids.splice(at, 1);
      view.dirty = true;
      paint();
    });
  }
  /// Reads the entry as others left it and opens the form again on top of that, with everything it
  /// holds now. Saving stays a separate step and names the revision compared here.
  async function compare() {
    let now;
    try {
      now = await latest(view, entry.revision);
      const labels = await assetLabels(view, [...ids, ...now.row.entry.assetIds, ...relinked(now.since)]);
      for (const [id, asset] of labels) assets.set(id, asset);
    } catch (error) {
      if (error?.name === 'AbortError' || refused(error)) throw error;
      throw new Error(t('met_unread'));
    }
    const { row: theirs, since } = now;
    if (!theirs.writableHere) throw new Error(t(can(registerRight(kind) + '.write') ? 'wrong_node' : 'denied'));
    // Links that vanished without a change of them are only hidden: the right to see them is gone.
    if (entry.assetIds.length && !theirs.entry.assetIds.length && !relinked(since).length) throw new Error(t('denied'));
    // Nothing waits from here on, so what was typed during the reading is taken as well.
    const [current, mine] = [content(kind, theirs.entry), typed()];
    const merged = Object.entries(mine).map(([key, own]) => ({ key, own, ...mergeValue(saved[key], own, current[key]) }));
    const taken = merged.some(({ key, from }) => key === 'ownerId' && from === 'theirs');
    recordForm(view, theirs, assets, {
      since, people: [...people, ...now.people], reason: value(host, 'reason'),
      values: Object.fromEntries(merged.map(({ key, own, from, value: agreed }) => [key, from === 'clash' ? own : agreed])),
      clashes: merged.filter(({ from }) => from === 'clash').map(({ key, own }) => ({ key, saved: current[key], mine: own })),
      ids: mergeSet(entry.assetIds, ids, theirs.entry.assetIds),
      ownerName: taken ? undefined : owned.value,
    });
    const shown = host.querySelector('[data-met]');
    shown.focus({ preventScroll: true });
    shown.scrollIntoView({ block: 'start' });
  }

  on(host, 'cancel', () => view.back());
  on(host, 'save', async () => {
    if (compared?.asks()) return;
    // Links this form was never shown would be saved as taken away.
    if (row && !linksShown && can('links.read')) return compare();
    const get = (key) => value(host, key);
    const status = get('status');
    const reason = get('reason');
    const description = get('description');
    const details = readDetails();
    if (!get('title')) throw new Error(t('required', { field: t('title') }));
    if (owned.value && !owner) throw new Error(t('pick_owner'));
    const missing = status === 'draft' ? [] : lacking();
    if (missing.length) throw new Error(t('lacks', { fields: fieldList(missing) }));
    if ((status === 'closed' || status === 'retired') && !reason) throw new Error(t('need_reason'));
    if (kind === 'breach') {
      for (const key of ['dpaNotifiedAt', 'subjectsNotifiedAt']) {
        if (details[key] && Date.parse(details[key]) < Date.parse(details.detectedAt)) throw new Error(t('notification_time'));
      }
    }
    let result;
    try {
      result = await send('SaveRecord', {
        reason, entry: {
          kind, entryId: entry.entryId, revision: entry.revision, title: get('title'), description,
          ownerId: owner || null, status, assetIds: ids, details,
        },
      });
    } catch (error) {
      if (!row || !conflicted(error)) throw error;
      return compare();
    }
    await view.saved(result.id);
  });
}

/// What an entry in use, or one still being prepared, lacks. Only who can add it is asked to.
function gapNotice(view, row) {
  const { kind, status } = row.entry;
  const missing = ['retired', 'closed'].includes(status) ? [] : gaps(row, view.can('links.read'));
  if (!missing.length) return '';
  const draft = status === 'draft';
  const writes = view.can(registerRight(kind) + '.write');
  const copy = [t(draft ? 'draft_lacks' : 'lacks', { fields: fieldList(missing) }), status === 'active' && t('lacks_effect'), !writes && t('lacks_reader')];
  return banner(copy.filter(Boolean).join(' '), writes && row.writableHere ? btn('complete', 'complete') : '', draft || !writes ? 'info' : 'warning');
}

export async function showRecord(view) {
  const { state, host, can } = view;
  const { id: entryId, tab: kind } = state;
  if (state.mode === 'create') return recordForm(view, null, new Map());
  const result = await readEntry(view, 0);
  const { row } = result;
  const { entry } = row;
  const assets = await assetLabels(view, [...entry.assetIds, ...relinked(result.history)]);
  if (state.mode === 'edit') return recordForm(view, row, assets);
  view.entitle(entry.title);
  const writable = can(registerRight(kind) + '.write');
  const shown = can('links.read') ? among(assets, entry.assetIds) : [];
  host.innerHTML = title(kind === 'activity' ? 'list' : 'alert', entry.title, {
    sub: t(kind + '_one'), state: status(entry.status),
    actions: writable && row.writableHere ? btn('edit', 'edit', 'primary', 'icon="edit"') : '',
  })
    + (writable && !row.writableHere ? banner(t('wrong_node'), '', 'info') : '') + gapNotice(view, row)
    + tiles([
      ['owner_id', entry.ownerId && person(named(row.owner?.name, 'account')), entry.ownerId && !row.owner?.active && e(t('owner_inactive'))],
      kind === 'breach' ? ['severity', severity(entry.details.severity), entry.details.detectedAt && e(t('detected_on', { date: moment(entry.details.detectedAt) }))]
        : ['legal_basis', text(entry.details.legalBasis)],
      ['created_at', e(moment(row.createdAt))], ['updated_at', e(moment(row.updatedAt))],
    ])
    + `<div class="dg-columns"><div>${card(kind === 'activity' ? 'purpose' : 'description', `<p class="dg-prose">${text(entry.description)}</p>`)}</div>
      <div>${card('asset_ids', `<div data-links>${linked(view, entry.assetIds, assets, notesOf(apart(shown)), false)}</div>`)}</div></div>`
    + card(kind + '_details', facts(fields[kind].filter((key) => !['legalBasis', 'severity', 'detectedAt'].includes(key))
      .map((key) => [fieldName(key), detailValue(key, entry.details[key])])))
    + card('history', `<div data-history>${kind === 'activity' && !entry.revision ? message(t('prepared_entry')) : history(result.history, { kind, names: namesIn(assets, result.people) })}</div>${btn('more', 'more')}`)
    + technical([['entry_id', entry.entryId], ['owner_id', entry.ownerId], ...entry.assetIds.map((id) => ['asset_id', id])]);
  const readNotes = placeNotes(view, (notes) => {
    host.querySelector('[data-links]').innerHTML = linked(view, entry.assetIds, assets, notes, false);
  });
  view.reread = () => readNotes(shown);
  for (const action of ['edit', 'complete']) on(host, action, () => view.go(kind, entryId, { mode: 'edit' }));
  bindMore(host, 20, result.total, async (offset) => {
    const page = await readEntry(view, offset);
    if (page.row.entry.revision !== entry.revision) throw new Error(t('conflict'));
    host.querySelector('[data-history]').insertAdjacentHTML('beforeend', history(page.history, { kind, names: namesIn(assets, page.people) }));
  });
}
