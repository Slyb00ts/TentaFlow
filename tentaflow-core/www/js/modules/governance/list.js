// ============ File: list.js - Filtered views and permission-checked downloads of complete result sets. ============

import { I18n } from '/js/i18n.js';
import { escapeHtml as e, toast } from '/js/utils.js';
import { downloadBytes } from '/js/lib/download.js';
import { apart, changedAt, placeNotes, told } from './place.js';
import {
  account, actor, assetName, assetVersion, btn, chip, empty, fieldName, findAssets, href, iconBtn, input, instant, label, lasted, local, lookup, message,
  modelName, modelVersion, moment, named, on, opensHere, operation, origin, perform, personal, person, problem, sourceName, status,
  suggestions, t, throughKey, tr, value, versionsNamed, when,
} from './widgets.js';

const pageSize = 40;
export const states = {
  catalog: ['pending', 'partial', 'unreadable', 'uncertain', 'failed', 'detected', 'not_detected', 'confirmed', 'excluded'],
  activity: ['draft', 'active', 'retired'],
  breach: ['open', 'investigating', 'notified', 'closed'],
  jobs: ['running', 'completed', 'failed', 'cancelled', 'rejected', 'unknown'],
};
// [key, caption, width]. A table too narrow for these columns shows each entry
// in two or three lines instead (governance-cells.css), so none is ever dropped.
const columns = {
  catalog: [['main', 'asset', '36%'], ['kind', 'kind', '17%'], ['status', 'classification', '22%'], ['version', 'version', '9%'], ['updated', 'updated_at', '16%']],
  activity: [['main', 'activity_one', '40%'], ['owner', 'owner_id', '20%'], ['status', 'status', '12%'], ['links', 'assets', '12%'], ['updated', 'updated_at', '16%']],
  breach: [['main', 'breach_one', '31%'], ['owner', 'owner_id', '21%'], ['status', 'status', '12%'], ['severity', 'severity', '10%'], ['links', 'assets', '11%'], ['updated', 'updated_at', '15%']],
  jobs: [['main', 'operation', '23%'], ['actor', 'account', '20%'], ['model', 'model_id', '18%'], ['privacy', 'personal', '13%'], ['status', 'status', '14%'], ['updated', 'time', '12%']],
  missing: [['main', 'operation', '23%'], ['actor', 'account', '20%'], ['model', 'model_id', '18%'], ['privacy', 'missing_what', '13%'], ['updated', 'time', '12%']],
};
const icons = { catalog: 'database', activity: 'list', breach: 'alert', jobs: 'brain', missing: 'check' };
const types = ['project_file', 'project_attachment', 'project_url', 'bus_input', 'bus_records', 'external_service_input', 'ml_dataset', 'speech_sample', 'knowledge', 's3_object',
  'direct_text', 'direct_answer', 'direct_image', 'direct_audio', 'direct_page', 'chat_file'];
const lookups = ['actorId', 'assetId', 'modelId', 'modelVersion', 'kind', 'versionId'];
const captions = { actorId: 'actor_id', assetId: 'asset', kind: 'origin', versionId: 'data_version' };
/// A version is a version of something: once that changes, the version means nothing.
const dependents = { modelId: 'modelVersion', assetId: 'versionId' };

export const registerRight = (tab) => tab === 'activity' ? 'activities' : 'breaches';
export const missingFields = (privacy) => privacy.personal === 'yes'
  ? [!privacy.purpose && 'purpose', !privacy.activityId && !privacy.externalRef && 'reference'].filter(Boolean) : [];
export const missingText = (fields) => t(fields.length > 1 ? 'missing_both' : 'missing_' + fields[0]);

/// How a task was carried out: what did the work, what guarded it and what had to be repeated.
export function effort(row) {
  return [['calls', row.calls], ['checks', row.checks], ['retries', row.retries]]
    .filter(([, count]) => count).map(([key, count]) => t('count_' + key, { count }));
}

/// The models that did the work, beside those that only checked its data. A task
/// made of nothing but checks is named by its detector.
export function workers(row) {
  const { main = [], checking = [] } = Object.groupBy(row.models, ([, , role]) => role === 'privacy' ? 'checking' : 'main');
  return main.length ? { main, checking } : { main: checking.slice(0, 1), checking: checking.slice(1) };
}

/// The mandatory data an entry lacks, by the names of its fields. What the reader may
/// not see is not judged: `links` says whether the linked assets are shown at all.
export function gaps({ entry, owner }, links) {
  const activity = entry.kind === 'activity';
  return [
    !entry.description.trim() && (activity ? 'purpose' : 'description'),
    entry.ownerId ? !owner?.active && 'active_owner' : 'owner_id',
    links && !entry.assetIds.length && 'asset_ids',
    ...(activity ? [] : [!entry.details.source && 'source', !entry.details.detectedAt && 'detection_time', !entry.details.severity && 'severity']),
  ].filter(Boolean);
}

/// The same for an entry in use. A draft is unfinished by nature and one put away needs nothing more.
const unfinished = (row, links) => ['draft', 'retired', 'closed'].includes(row.entry.status) ? [] : gaps(row, links);

/// Fields named in the middle of a sentence; German nouns keep their capital, an adjective before one does not.
export const fieldList = (keys) => keys.map((key) => {
  const name = t(key);
  return I18n.getLanguage() === 'de' && !/^\p{L}+e \p{Lu}/u.test(name) ? name : name[0].toLowerCase() + name.slice(1);
}).join(', ');

/// Activities a rule or a task may newly name. One that still lacks something says what;
/// `kept` is the reference made before, which stays whatever became of the entry.
export async function activityOptions({ send, can }, query, kept) {
  const { rows } = await send('ListRecords', { kind: 'activity', filter: { query, status: 'active', limit: 100 } });
  return rows.map((row) => {
    const { entryId: value, title: label } = row.entry;
    const lacking = value === kept ? [] : gaps(row, can('links.read'));
    return { value, label, disabled: !!lacking.length, description: lacking.length ? t('lacks', { fields: fieldList(lacking) }) : '' };
  }).sort((a, b) => a.disabled - b.disabled);
}

const options = (prefix, items) => items.map((v) => [v, label(prefix, v)]);
const small = (html) => html ? `<div class="dg-secondary">${html}</div>` : '';
const cell = (key, html) => `<div class="dg-cell dg-cell--${key}">${html}</div>`;
/// Says what a bare "Yes" or "High" is about where the entry has no column headings.
const heading = (key) => `<span class="dg-caption">${tr(key)}</span>`;

function row(tab, id, name, detail, cells, mark = '') {
  const link = `<a class="dg-link" href="${e(href({ tab, id }))}">${e(name)}</a>`;
  const main = (mark ? `<div class="dg-marked">${link}${mark}</div>` : link) + detail;
  return { id, ...Object.fromEntries(Object.entries({ main, ...cells }).map(([key, html]) => [key, cell(key, html)])) };
}

function modelCell(row, versions) {
  const [first, ...others] = workers(row).main;
  if (!first) return '-';
  const [id, version] = first;
  return `<div class="dg-model">${e(modelName(id, row.operation))}</div>`
    + small(e([modelVersion(id, version, versions), others.length && t('more_models', { count: others.length })].filter(Boolean).join(' · ')));
}

/// The line under a name, cut where it would outgrow the entry; the pointer shows all of it.
const under = (copy) => copy ? `<div class="dg-secondary dg-subject" title="${e(copy)}">${e(copy)}</div>` : '';

/// The data set a task worked on, with the number of the others and, last, where it is kept.
function subject(found, notes) {
  if (!found) return '';
  const name = sourceName(found) + (found.assets > 1 ? ` ${t('more_assets', { count: found.assets - 1 })}` : '');
  return under([name, notes.get(found.assetId)].filter(Boolean).join(' · '));
}

function displayRow(tab, item, links, { versions, subjects, notes, marks }) {
  if (tab === 'catalog') {
    // The time that tells files of one name apart stands in the column of times, never beside a second one.
    const { kept, dated } = marks.get(item.assetId) ?? {};
    return row(tab, item.assetId, assetName(item.name, item.kind), under(kept), {
      kind: e(label('kind_', item.kind)),
      status: item.removedAt ? chip(t('removed'), 'neutral', 'trash') : status(item.status),
      version: e(assetVersion(item.versionNumber)),
      updated: dated ? `<time data-exact>${e(dated)}</time>` : `<time title="${e(when(item.updatedAt))}">${e(moment(item.updatedAt))}</time>`,
    });
  }
  if (tab === 'jobs' || tab === 'missing') {
    const missing = missingFields(item.privacy);
    // One call guarded by its checks is the rule; the list names what departs from it.
    const made = effort({ calls: item.calls > 1 ? item.calls : 0, retries: item.retries });
    if (item.matching !== item.attempts) made.push(t('attempts_match', { n: item.matching, total: item.attempts }));
    return {
      item, ...row(tab, item.taskId, operation(item.operation), subject(subjects.find(({ taskId }) => taskId === item.taskId), notes)
        + small(e([origin(item.origin), item.repeat && t('repeat'), ...made].filter(Boolean).join(' · '))), {
        actor: actor(item) + small(e(throughKey(item))), model: modelCell(item, versions),
        privacy: tab === 'missing' ? missing.map((key) => chip(t('missing_' + key), 'warn')).join('')
          : heading('personal') + personal(item.privacy.personal) + (missing.length ? `<div class="dg-gap">${e(missingText(missing))}</div>` : ''),
        status: status(item.status),
        updated: `<time title="${e(when(item.startedAt))}">${e(moment(item.startedAt, '2-digit'))}</time>` + small(e(lasted(item.startedAt, item.finishedAt))),
      // Two readings of one file may differ in nothing but their outcome, and this list has no column for it.
      }, tab === 'missing' ? status(item.status) : ''),
    };
  }
  const { entry } = item;
  const lacking = unfinished(item, links);
  return row(tab, entry.entryId, entry.title, lacking.length ? `<div class="dg-gap">${e(t('lacks', { fields: fieldList(lacking) }))}</div>` : '', {
    owner: entry.ownerId ? person(named(item.owner?.name, 'account')) : '-', status: status(entry.status), severity: heading('severity') + severity(entry.details.severity),
    links: links ? e(t('count_catalog', { count: entry.assetIds.length })) : '-',
    updated: `<time title="${e(when(item.updatedAt))}">${e(moment(item.updatedAt))}</time>`,
  });
}

export function severity(level) {
  return level ? chip(label('severity_', level), { critical: 'err', high: 'err', medium: 'warn' }[level]) : '-';
}

function pick(key, everything, items, selected) {
  return `<tf-select data-field="${key}" wrap-selected aria-label="${tr(everything)}" value="${e(selected || '')}">${
    [['', t(everything)], ...items].map(([v, name]) => `<option value="${e(v)}"${v === (selected || '') ? ' selected' : ''}>${e(name)}</option>`).join('')
  }</tf-select>`;
}

function advanced(view, kind) {
  const { can, state: { filter } } = view;
  if (kind === 'catalog') return '';
  const catalog = can('catalog.read');
  if (kind !== 'jobs') {
    return (can('activities.write') || can('breaches.write') ? lookup('actorId', 'owner_id') : '')
      + (can('links.read') && catalog ? lookup('assetId', 'asset') : '');
  }
  return input('from', local(filter.from), 'type="datetime-local" step="1"')
    + input('until', local(filter.until), 'type="datetime-local" step="1"')
    + lookups.filter((key) => catalog || !['assetId', 'versionId'].includes(key))
      .map((key) => lookup(key, captions[key])).join('');
}

/// What the fields for choosing offer, `chosen` being what the other fields hold.
function filterSources(view, kind, chosen) {
  const { send } = view;
  const ask = async (field, query) => (await send('TaskChoices', { field, query })).options;
  /// The used models whose name on the screen holds the text while their id, all that Core knows, does not.
  const modelsNamed = async (text) => {
    const holds = (name) => name.toLowerCase().includes(text.toLowerCase());
    return text.length < 3 ? [] : (await ask('model', '')).filter(([id, , use]) => holds(modelName(id, use)) && !holds(id));
  };
  const maker = (id) => id.split('/').slice(0, -1).join('/');
  if (kind !== 'jobs') {
    return {
      actorId: async (query) => (await send('ListMembers', { query })).rows.map((member) => ({ value: member.id, label: member.name })),
      assetId: async (query, offer = () => {}) => {
        const options = await findAssets(query, async (text) => {
          const { rows } = await send('ListAssets', { query: text, limit: 100 });
          return rows.map((asset) => ({
            value: asset.assetId, label: assetName(asset.name, asset.kind), description: label('kind_', asset.kind), hint: changedAt(asset.updatedAt),
          }));
        });
        return told(view, options, offer);
      },
    };
  }
  return {
    // Core orders accounts by the names it keeps, which are not all the names shown here.
    actorId: async (query) => apart((await ask('actor', query)).map(([id, name, type, at]) => ({
      value: id, label: account({ actorKind: type, accountKind: type, actorName: name, actorId: id, origin: name }),
      description: type === 'addon' ? I18n.t('events.actor_kind_addon') : '', hint: (exact) => t('last_task', { time: when(at, exact) }),
    }))).sort((a, b) => a.label.localeCompare(b.label, I18n.getLanguage())),
    assetId: async (query, offer = () => {}) => {
      const options = await findAssets(query, async (text) => (await ask('asset', text)).map(([id, name, type, at]) => ({
        value: id, label: assetName(name, type), description: label('kind_', type), hint: (exact) => `${t('created_at')}: ${when(at, exact)}`,
      })));
      return told(view, options, offer);
    },
    modelId: async (query) => apart((await Promise.all([ask('model', query), modelsNamed(query)])).flat().map(([id, , use]) => ({ value: id, label: modelName(id, use), hint: () => maker(id) }))),
    // Two models may declare one version, so an entry stands for both.
    modelVersion: async (query) => {
      const only = chosen.modelId?.value;
      const text = query.split(',')[0];
      const ids = only ? [] : [...new Set([...(await modelsNamed(text)).map(([id]) => id), ...versionsNamed(query)])];
      const [found, ...named] = await Promise.all([only || text, ...ids].map((part) => ask('version', part)));
      const options = [...found, ...named.flatMap((versions, index) => versions.filter(([, model]) => model === ids[index]))];
      const known = options.map(([version, model, , at]) => [model, version, at]);
      return apart(options.filter(([, model]) => !only || model === only).map(([version, model, use]) => ({
        value: JSON.stringify([model, version]), model, version, use, label: `${modelName(model, use)}, ${modelVersion(model, version, known)}`, hint: () => maker(model),
      })));
    },
    // The names of the channels exist only here, so all of them are fetched.
    kind: async () => (await ask('origin', '')).map(([id]) => ({ value: id, label: origin(id) })),
    // The versions of one asset are numbered; without the asset a number names nothing.
    versionId: async () => {
      if (!chosen.assetId) return [];
      const { versions } = await send('GetAsset', { assetId: chosen.assetId.value, versionId: '', offset: 0 });
      return versions.map((version) => ({ value: version.versionId, label: assetVersion(version.versionNumber), description: moment(version.createdAt) }));
    },
  };
}

function bindFilters(view, kind, host) {
  const { state: { filter: applied, names } } = view;
  const chosen = {};
  const refresh = {};
  const sources = filterSources(view, kind, chosen);
  const boxes = Object.fromEntries(Object.keys(sources).map((key) => [key, host.querySelector(`tf-combobox[data-field="${key}"]`)]).filter(([, box]) => box));

  function put(key, option) {
    if (option) chosen[key] = option;
    else delete chosen[key];
    boxes[key].value = option?.label ?? '';
  }
  /// Leaves no version behind that belongs to what the field held before.
  function settle(key) {
    const dependent = dependents[key];
    if (!boxes[dependent]) return;
    const held = chosen[dependent];
    if (held && (key === 'assetId' || held.model !== chosen.modelId?.value)) put(dependent);
    if (key === 'assetId') {
      boxes.versionId.disabled = !chosen.assetId;
      boxes.versionId.setAttribute('placeholder', t(chosen.assetId ? 'search' : 'asset_first'));
    }
    refresh[dependent]?.();
  }
  function choose(key, option) {
    put(key, option);
    if (key === 'modelVersion' && option && chosen.modelId?.value !== option.model) choose('modelId', { value: option.model, label: modelName(option.model, option.use) });
    settle(key);
  }

  for (const key of Object.keys(boxes)) {
    if (!applied[key]) continue;
    put(key, {
      value: applied[key], label: names?.[key] || t('chosen'),
      ...(key === 'modelVersion' && { model: applied.modelId, version: applied[key] }),
    });
  }
  for (const [key, box] of Object.entries(boxes)) {
    box.addEventListener('input', () => {
      delete chosen[key];
      settle(key);
    });
    refresh[key] = suggestions(host, key, sources[key], (picked) => choose(key, box.options.find((option) => option.value === picked)));
  }
  if (boxes.versionId && !chosen.assetId) settle('assetId');

  /// Text that was typed or pasted counts only as the name of exactly one entry.
  async function resolve(key, text) {
    const same = (await sources[key](text)).filter((option) => option.label.toLowerCase() === text.toLowerCase());
    if (same.length !== 1) {
      boxes[key].focus();
      throw new Error(t('pick_listed', { field: boxes[key].getAttribute('label') }));
    }
    choose(key, same[0]);
  }

  async function read() {
    const filter = {};
    for (const key of ['from', 'until']) {
      const raw = value(host, key);
      if (raw) filter[key] = instant(raw);
    }
    if (filter.from && filter.until && filter.from >= filter.until) throw new Error(t('time_range'));
    for (const [key, box] of Object.entries(boxes)) {
      const text = box.value.trim();
      if (text && chosen[key]?.label !== text) await resolve(key, text);
    }
    for (const [key, option] of Object.entries(chosen)) filter[key] = option.version ?? option.value;
    return { filter, names: Object.fromEntries(Object.entries(chosen).map(([key, option]) => [key, option.label])) };
  }
  /// Offers the assets with the places they have now, those found for what is being typed.
  const reread = () => refresh.assetId?.(chosen.assetId ? '' : boxes.assetId.value.trim());
  return { read, reread };
}

async function download(view, kind, filter) {
  let page = await view.send('Export', { kind, filter });
  const chunks = [];
  const { entries, rows } = page;
  while (page.ticket) {
    page = await view.send('Download', { ticket: page.ticket });
    if (entries !== page.entries || rows !== page.rows) throw new Error(t('session_changed'));
    chunks.push(page.data);
  }
  if (!chunks.length) throw new Error(t('failed'));
  downloadBytes(`tentaflow-${kind}-${new Date().toISOString().slice(0, 10)}.csv`,
    new Blob(chunks), 'text/csv;charset=utf-8');
  toast(t('downloaded', { entries, rows }), 'success');
}

/// Filters set outside the toolbar, each with its value and its own way out.
function activeFilters(kind, { filter, names }, notes) {
  // The name of a model version says the model as well.
  const shown = (key) => !['query', 'status', 'personal', 'missing'].includes(key) && !(kind === 'catalog' && key === 'kind') && !(key === 'modelId' && filter.modelVersion);
  return Object.keys(filter).filter(shown).map((key) => {
    const caption = t(kind !== 'jobs' && key === 'actorId' ? 'owner_id' : captions[key] ?? fieldName(key));
    const named = names?.[key] || t('chosen');
    const note = key === 'assetId' && notes.get(filter[key]);
    const held = ['from', 'until'].includes(key) ? when(filter[key]) : note ? `${named} (${note})` : named;
    return `<tf-chip variant="outline" status="neutral" removable data-drop="${key}">${e(caption)}: ${e(held)}</tf-chip>`;
  }).join('');
}

export async function showList(view) {
  const { host, state, can, send, signal } = view;
  const { tab } = state;
  const kind = tab === 'missing' ? 'jobs' : tab;
  const registry = kind === 'activity' || kind === 'breach';
  const right = registry ? registerRight(kind) : kind;
  const links = can('links.read');
  const create = registry && can(right + '.write') && (kind === 'activity' || (links && can('catalog.read')));
  const exporting = kind !== 'catalog' && can(right + '.export');
  const cols = columns[tab].filter(([key]) => key !== 'links' || links);
  if (tab === 'missing') state.filter.missing = true;
  const filtered = () => Object.keys(state.filter).some((key) => tab !== 'missing' || key !== 'missing');
  let generation = 0;
  let active;
  /// The last page read, its table once it is drawn, and what tells the data sets it names apart.
  let page;
  let grid;
  let notes = new Map();
  let marks = new Map();
  view.actions.innerHTML = (exporting ? btn('export', 'export', 'secondary', 'icon="download" disabled') : '')
    + (create ? btn('new_' + kind, 'new', 'primary', 'icon="plus"') : '');
  const more = advanced(view, kind);
  host.innerHTML = `<div class="tf-toolbar dg-toolbar">
      <tf-searchbox data-query placeholder="${tr('search_' + kind)}" value="${e(state.filter.query || '')}" debounce="350"></tf-searchbox>
      ${pick('status', 'all_status', options('status_', states[kind]), state.filter.status)}
      ${tab === 'jobs' ? pick('personal', 'all_personal', options('personal_filter_', ['yes', 'no', 'unknown']), state.filter.personal) : ''}
      ${tab === 'catalog' ? pick('kind', 'all_kinds', options('kind_', types), state.filter.kind) : ''}
      ${tab === 'catalog' || registry ? `<tf-toggle data-review label="${tr(registry ? 'only_unfinished' : 'review_queue')}" ${state.filter.missing ? 'checked' : ''}></tf-toggle>` : ''}
      ${more ? btn('filters', 'filters', 'secondary', 'icon="filter"') : ''}
      ${btn('clear', 'clear', 'ghost')}</div>
    <div class="dg-filters" hidden>${more}<div class="dg-actions">${btn('apply', 'apply', 'primary')}</div></div>
    <div data-errors></div><div class="dg-summary"><span role="status"></span><span class="dg-tags" data-active></span>${iconBtn('refresh', 'refresh', 'refresh')}</div>
    <div data-notice></div><div data-results></div><div class="dg-pages" hidden>${btn('previous', 'previous')}<span></span>${btn('next', 'next')}</div>`;
  const part = (selector) => host.querySelector(selector);
  const search = part('[data-query]');
  const extra = part('.dg-filters');
  const count = part('.dg-summary > [role="status"]');
  const chips = part('[data-active]');
  const notice = part('[data-notice]');
  const results = part('[data-results]');
  const pager = part('.dg-pages');
  const exportButton = view.actions.querySelector('[data-action="export"]');
  let filters;

  function paintFilters() {
    chips.innerHTML = activeFilters(kind, state, notes);
    part('[data-action="clear"]').hidden = !filtered();
    part('[data-action="filters"]')?.setAttribute('aria-expanded', String(!extra.hidden));
  }

  function draw() {
    results.innerHTML = `<tf-table>${cols.map(([key, name, width]) => `<tf-column renderer="html" key="${key}" label="${tr(name)}" width="${width}"></tf-column>`).join('')}</tf-table>`;
    grid = results.querySelector('tf-table');
    // A link opened in its own tab must not move this one as well.
    grid.shadowRoot.addEventListener('click', (event) => {
      if (!event.target.closest?.('a')) return;
      if (opensHere(event)) event.preventDefault();
      else event.stopImmediatePropagation();
    }, true);
    if (tab === 'missing' && can('jobs.write')) {
      grid.setAttribute('actions-label', '');
      grid.rowActions = (row) => {
        if (!row.item.writableHere || row.item.status === 'running') return null;
        const button = document.createElement('tf-button');
        for (const [name, setting] of [['variant', 'secondary'], ['size', 'sm'], ['label', t('complete')]]) button.setAttribute(name, setting);
        button.addEventListener('click', () => view.go('missing', row.id, { mode: 'edit' }));
        return button;
      };
    }
    grid.rowKey = 'id';
    paintRows();
    grid.addEventListener('row-click', ({ detail }) => view.go(tab, detail.row.id));
  }

  function paintRows() {
    const known = { ...page, notes, marks };
    grid.rows = page.rows.map((row) => displayRow(tab, row, links, known));
  }
  // Whatever is learnt after the page was drawn goes into its rows.
  const note = placeNotes(view, (known, entries) => {
    notes = known;
    marks = new Map(entries.map((entry) => [entry.value, entry]));
    paintFilters();
    if (grid) paintRows();
  });

  /// Asks where the data sets named on the page are kept, all of them at once.
  function describe() {
    const { assetId } = state.filter;
    // That one was removed is said by its status in the catalogue and is no matter of a task.
    const named = (value, name, type) => ({ value, label: assetName(name, type), gone: '' });
    const entries = [
      ...(assetId ? [{ value: assetId, label: state.names?.assetId || t('chosen') }] : []),
      ...(page.subjects ?? []).map((found) => named(found.assetId, found.name, found.kind)),
      ...(kind === 'catalog' ? page.rows : []).map((asset) => ({ ...named(asset.assetId, asset.name, asset.kind), hint: (exact) => when(asset.updatedAt, exact) })),
    ];
    return note([...new Map(entries.map((entry) => [entry.value, entry])).values()]);
  }

  function drawEmpty() {
    if (filtered()) {
      results.innerHTML = empty('search', t('no_matches'), t('no_matches_hint'), btn('clear', 'clear-empty'));
      on(results, 'clear-empty', () => view.go(tab, null, { replace: true }));
      return;
    }
    results.innerHTML = empty(icons[tab], t('empty_' + tab), t('empty_' + tab + '_hint'),
      create ? btn('new_' + kind, 'new-empty', 'primary', 'icon="plus"') : '');
    on(results, 'new-empty', () => view.go(kind, null, { mode: 'create' }));
  }

  /// A task whose data nobody assessed yet cannot stand in this list. Those the same filters
  /// find are counted beside it and open under the same filters.
  async function unassessed(own) {
    const { missing, ...rest } = state.filter;
    const filter = { ...rest, personal: 'unknown' };
    const names = { ...state.names };
    // The list is complete without the number. Unread, it is left out of the button: a button
    // that is not there says there are none.
    const total = await send('ListTasks', { ...filter, limit: 1 }).then((found) => Number(found.total), () => null);
    if (own !== generation || signal.aborted || total === 0) return;
    count.insertAdjacentHTML('afterend', btn('check_unknown', 'unknown', 'ghost', 'icon="question" wrap'));
    const button = part('[data-action="unknown"]');
    if (total) button.setAttribute('label', `${t('check_unknown')} (${total})`);
    button.addEventListener('click', () => perform(button, () => view.go('jobs', null, { filter, names })));
  }

  async function load(offset = 0) {
    const own = ++generation;
    const filter = { ...state.filter, limit: pageSize, offset };
    const list = registry ? 'ListRecords' : kind === 'jobs' ? 'ListTasks' : 'ListAssets';
    pager.hidden = true;
    active = null;
    exportButton?.setAttribute('disabled', '');
    paintFilters();
    count.textContent = I18n.t('common.loading');
    notice.replaceChildren();
    part('[data-action="unknown"]')?.remove();
    try {
      const answer = await send(list, registry ? { kind, filter } : filter);
      if (own !== generation || signal.aborted) return;
      page = answer;
      grid = null;
      notes = new Map();
      marks = new Map();
      await describe();
      if (own !== generation || signal.aborted) return;
      const total = Number(page.total);
      if (offset > 0 && !page.rows.length) return load(0);
      state.offset = offset;
      const last = offset + page.rows.length;
      const found = t('count_' + (kind === 'jobs' ? 'tasks' : kind), { count: total });
      // The tab above counts the whole queue, so a number made by filters says that it is.
      count.innerHTML = `<strong>${e(filtered() ? t('filtered', { found }) : found)}</strong>`;
      if (page.incomplete) notice.innerHTML = message(t('incomplete'), 'warning');
      if (total) draw();
      else drawEmpty();
      pager.hidden = total <= pageSize;
      pager.querySelector('span').textContent = t('range', { start: total ? offset + 1 : 0, end: last, total });
      pager.querySelector('[data-action="previous"]').toggleAttribute('disabled', offset === 0);
      pager.querySelector('[data-action="next"]').toggleAttribute('disabled', last >= total);
      if (total && !page.incomplete) {
        active = { ...state.filter };
        exportButton?.removeAttribute('disabled');
      }
      if (tab === 'missing') await unassessed(own);
    } catch (error) {
      if (own !== generation || signal.aborted) return;
      page = null;
      grid = null;
      count.textContent = '';
      results.replaceChildren();
      notice.innerHTML = message(problem(error), 'danger');
    }
  }

  function set(key, raw) {
    if (raw) state.filter[key] = raw;
    else delete state.filter[key];
  }
  function query() {
    set('query', search.value.trim());
    for (const field of host.querySelectorAll('.dg-toolbar > [data-field]')) set(field.dataset.field, field.value);
    if (part('[data-review]')) set('missing', part('[data-review]').checked);
    return load();
  }
  search.addEventListener('search', query);
  for (const field of host.querySelectorAll('.dg-toolbar > :is([data-field], [data-review])')) field.addEventListener('change', query);
  on(host, 'apply', async () => {
    const { filter, names } = await filters.read();
    state.filter = { ...filter, ...(tab === 'missing' && { missing: true }) };
    state.names = names;
    extra.hidden = true;
    return query();
  });
  // A chip's `remove` does not bubble, so it is met on the way down.
  chips.addEventListener('remove', ({ target }) => {
    const key = target.closest('[data-drop]').dataset.drop;
    for (const gone of [key, dependents[key]]) {
      delete state.filter[gone];
      delete state.names?.[gone];
    }
    view.go(tab, null, { replace: true, filter: state.filter, names: state.names });
  }, true);
  on(host, 'clear', () => view.go(tab, null, { replace: true }));
  on(host, 'filters', () => {
    extra.hidden = !extra.hidden;
    // The fields ask for what they offer once somebody is to choose from it.
    if (filters) filters.reread();
    else filters = bindFilters(view, kind, extra);
    paintFilters();
  });
  on(host, 'refresh', () => load(state.offset));
  on(host, 'previous', () => load(Math.max(0, state.offset - pageSize)));
  on(host, 'next', () => load(state.offset + pageSize));
  on(view.actions, 'new', () => view.go(kind, null, { mode: 'create' }));
  on(view.actions, 'export', () => active && download(view, kind, active));
  view.reread = () => {
    if (page) describe();
    if (!extra.hidden) filters.reread();
  };
  await load(state.offset);
}
