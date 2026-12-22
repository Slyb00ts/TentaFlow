// ============ File: widgets.js - Shared field, history and navigation conventions for governance screens. ============

import { I18n } from '/js/i18n.js';
import { escapeHtml as e, fmtDuration, fmtMs, formatBytes, toast } from '/js/utils.js';
import { copyText } from '/js/lib/clipboard.js';
import { protectionStop, withoutIds } from '/js/lib/protection-stop.js';
import { presetName } from '/js/modules/catalog/manifest-store.js';
import { trainerModels } from '/js/modules/ml-studio-engines.js';
import { datasetName } from '/js/modules/ml-studio-problems.js';
import '/js/components/tf-avatar.js';
import '/js/components/tf-breadcrumb.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-detail-header.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-input.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-toggle.js';

export const t = (key, vars) => I18n.t(`governance.${key}`, vars);
export const tr = (key) => e(t(key));
export const text = (value) => value ? e(value) : `<span class="dg-none">${tr('not_given')}</span>`;
const numeric = Object.fromEntries(['year', 'month', 'day', 'hour', 'minute', 'second'].map((part) => [part, 'numeric']));
/// `exact` adds the thousandths, for entries made within one second.
export const when = (iso, exact = false) => iso
  ? new Date(iso).toLocaleString(I18n.getLanguage(), exact ? { ...numeric, fractionalSecondDigits: 3 } : undefined) : '-';
export const value = (host, key) => host.querySelector(`[data-field="${key}"]`)?.value?.trim() ?? '';
export const fieldName = (key) => key.replace(/[A-Z]/g, (c) => '_' + c.toLowerCase());

/// The moment as a list shows it: today by its hour, any other day with its date.
/// Seconds matter where many entries of one kind are made within a minute.
export function moment(iso, second) {
  if (!iso) return '-';
  const date = new Date(iso);
  const language = I18n.getLanguage();
  const time = date.toLocaleTimeString(language, { hour: '2-digit', minute: '2-digit', second });
  return date.toDateString() === new Date().toDateString()
    ? t('today', { time }) : `${date.toLocaleDateString(language)}, ${time}`;
}

export function lasted(from, to) {
  if (!from || !to) return '';
  const ms = Math.max(0, Date.parse(to) - Date.parse(from));
  return ms < 60_000 ? fmtMs(ms, I18n.getLanguage()) : fmtDuration(ms, I18n.getLanguage());
}

const day = (iso) => new Date(iso).toLocaleDateString(I18n.getLanguage());

/// An identifier, digest or key. It is evidence, never a name: it belongs to
/// the folded technical details and to the CSV file.
const opaque = (value) => /^(?:[\w.-]+[:@_])?(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|(?=\d*[a-f])(?=[a-f]*\d)[0-9a-f]{7,}|[0-9a-f]{32,})$/i.test(value);

/// The name of something connected with this entry. What cannot be named, or
/// may not be shown to this reader, is said to be unavailable.
export function named(name, kind) {
  return name && !opaque(name) ? name : t('unavailable_' + kind);
}

/// A name without the identifiers inside it; nothing is left of one that is an identifier.
export const plain = (name) => opaque(name) ? ''
  : name.replace(/(?<![0-9a-f])[0-9a-f]{8}(?:-[0-9a-f]{4}){2,3}(?:-[0-9a-f]{12})?(?![0-9a-f])/gi, '…');

/// An asset whose source gave it no name goes by what it is. An identifier inside
/// a name is left out where it stood; the whole name is in the technical details.
/// Data handed straight to a model has no name but what it is and the channel it came
/// through, which ends the stored one. A file from a chat goes by its type and size, since
/// what somebody called it may be personal data and is not stored.
export function assetName(name, kind) {
  if (kind === 'chat_file') {
    const [, ...told] = name.split(' · ');
    return [label('kind_', kind), ...told.map((part) => /^\d+ B$/.test(part) ? formatBytes(parseInt(part, 10)) : part)].join(' · ');
  }
  if (kind.startsWith('direct_')) return `${label('kind_', kind)} · ${origin(name.split(' · ').at(-1))}`;
  return name && !opaque(name) ? plain(datasetName(name)) : label('kind_', kind);
}

/// What one version of data handed straight to a model is: "2 texts · 95 B". The name of the asset
/// says only the kind and the channel, the same for every version. A file from a chat has its
/// size in the name.
export const amount = (kind, extent) => extent && kind.startsWith('direct_')
  ? `${t('amount_' + kind, { count: extent.elements })} · ${formatBytes(extent.bytes)}` : '';

/// Finds assets by the name they have on the screen, which may differ from the
/// stored one. `read` answers one text with options to choose from.
export async function findAssets(text, read) {
  const asked = text.trim().toLowerCase();
  // An identifier left out of a name is not known here, so the longest part stands for all.
  const held = text.split('…').reduce((longest, part) => part.length > longest.length ? part : longest).trim();
  const copies = I18n.t('ml_studio.data.copy_name', { date: '' }).trim().toLowerCase();
  const files = label('kind_', 'chat_file').toLowerCase();
  const stored = [[copies, 'Trening ·'], [files, 'Plik z czatu ·']]
    .filter(([shown]) => asked && (shown.includes(asked) || asked.startsWith(shown))).map(([, kept]) => kept);
  // What a stored name says after its last dot may be said in other words here.
  if (held.includes(' · ')) stored.push(held.slice(0, held.lastIndexOf(' · ')));
  const [found, ...others] = await Promise.all([held, ...stored].map(read));
  const same = others.flat().filter(({ label }) => label.toLowerCase().includes(asked));
  return [...new Map([...found, ...same].map((option) => [option.value, option])).values()];
}

const detector = 'bardsai/eu-pii-anonimization-multilang-v2';

/// Models the system itself runs, whose ids are a programming call and a repository.
const systemModels = {
  'Apple Vision VNRecognizeTextRequest': 'Apple Vision OCR',
  [detector]: 'BardsAI PII v2',
};

/// What a training starts from is recorded by a short word, which means something
/// only beside the engine that ran it: `kind` is the operation the model did.
const trainerModel = (id, kind) => trainerModels(kind.replace(/^training\./, '')).find(([known]) => known === id)?.[1];

/// Provider and repository prefixes repeat in every row; the name is what differs.
/// A screen that shows models loads the engine catalogue first.
export const modelName = (id, kind = '') => systemModels[id] ?? trainerModel(id, kind) ?? presetName(id)
  ?? named(id === 'unresolved' ? '' : id.split('/').at(-1), 'model');

/// A training is recorded by the release of its service or the parameters of its algorithm,
/// with the digest of the program that ran: `1.4.0, service sha256:<digest>`.
const program = (version) => /^(.+), (service|trainer) sha256:[0-9a-f]{64}$/i.exec(version) ?? [];

/// The rules the local detector applied, `''` where none are named. They stand behind the commit of
/// its weights: `<commit>/pl-documents-2026-12.7`, in the catalogue with the model before and the
/// way a file was read after them.
export function ruleProfile(version) {
  const [, language, number] = /\/([a-z]{2})-documents-(\d{4}-\d{2}(?:\.\d+)*)(?:\/|$)/.exec(version) ?? [];
  return number ? t('version_profile', { profile: `${language.toUpperCase()} ${number}` }) : '';
}

/// A call made before the profile was recorded says so: which rules it used is not known.
const detectorVersion = (id, version) => ruleProfile(version) || (id === detector ? t('version_profile_unrecorded') : '');

/// The models whose versions go by words of their own, where the text begins or continues them.
export function versionsNamed(text) {
  const typed = text.trim().toLowerCase();
  const own = [t('version_profile', { profile: '' }).trim(), t('version_profile_unrecorded')].map((name) => name.toLowerCase());
  return typed.length > 2 && own.some((name) => name.startsWith(typed) || typed.startsWith(name)) ? [detector] : [];
}

/// `versions`: when the organization first used each version, from the same answer.
/// Two versions that came into use on one day are told apart by the hour, which a
/// page about one entry always gives (`exact`).
export function modelVersion(id, version, versions = [], exact = false) {
  if (!version || version === 'unresolved') return t('version_unresolved');
  // A model that comes with the system changes with it: `macos-27.2.1-27.2.0`.
  const [, system, release] = version.match(/^(macos|ios)-([\d.]+)-/) ?? [];
  if (system) return `${system === 'macos' ? 'macOS' : 'iOS'} ${release}`;
  const own = versions.filter(([model]) => model === id);
  const dated = () => {
    const since = own.find(([, digest]) => digest === version)?.[2];
    if (!since) return t('version_confirmed');
    const shared = own.some(([, digest, at]) => digest !== version && day(at) === day(since));
    return t('version_since', { date: exact || shared ? when(since) : day(since) });
  };
  const rules = detectorVersion(id, version);
  // One profile can go with other weights; then the day tells them apart.
  if (rules) return own.some(([, other]) => other !== version && detectorVersion(id, other) === rules) ? `${rules}, ${dated()}` : rules;
  const [, recorded, kind] = program(version);
  // Two builds of a service can carry one release; then the day tells them apart.
  const repeated = kind === 'trainer' || own.some(([, other]) => other !== version && program(other)[1] === recorded);
  if (kind ? !repeated : !opaque(version)) return t('version_named', { version: recorded ?? version });
  return dated();
}

export const formatName = (format) => format === 'text' ? t('plain_text') : format === 'hl7v2' ? 'HL7 v2' : format.toUpperCase();

export const assetVersion = (number) => t('version_number', { n: number });

/// The bus messages a run read, a sentence per partition: the first three of them.
export function messages(ranges, partitions = ranges.length) {
  const places = ranges.slice(0, 3).map(([partition, first, last]) => (
    t(first === last ? 'selected_message' : 'selected_messages', { partition, first, last })));
  return places.join('; ') + (partitions > places.length ? ` ${t('more_parts', { count: partitions - places.length })}` : '');
}

/// The data set a task or a run worked on, with the messages it was given of a topic. Where
/// Core gives no range, they came from several places and only their number is known.
export function sourceName({ name, kind, messages: read }) {
  const taken = read && (!read.range ? t('read_messages', { count: read.count })
    : t(read.range.first === read.range.last ? 'read_message' : 'read_range', { ...read.range, count: read.count }));
  return [assetName(name, kind), taken].filter(Boolean).join(' · ');
}

/// The workers of the system that are accounts of their own beside the other work of their
/// channel (`ACCOUNT` in Core), each by what it does.
const classifiers = {
  'catalog.project_files': 'classifier_project', 'catalog.ml_studio': 'classifier_ml_studio', 'catalog.s3_objects': 'classifier_storage',
};

/// A name that is no person's, with what it belongs to.
function marked(name, kind) {
  const known = named(name, kind);
  return known === name ? `${name} (${I18n.t('events.actor_kind_' + kind)})` : known;
}

/// Who a task ran for. Work the system does by itself is named by the channel it
/// belongs to. A name that is the bare key of an account says that Core knew no other.
/// An access key nobody stands behind says what it is; the key of a person is that person.
export function account({ actorKind, accountKind, actorName, actorId, origin: channel }) {
  if (actorKind === 'system') {
    const part = classifiers[actorId] ? t(classifiers[actorId]) : channel && channel !== 'system' ? origin(channel) : '';
    return t('account_system') + (part && ` (${part})`);
  }
  const name = actorName === actorId ? '' : actorName;
  return accountKind === 'api_key' ? marked(name, 'api_key') : named(name, actorKind === 'addon' ? 'addon' : 'account');
}

/// How this one task of a person came, where that was not the person's own session.
export const throughKey = ({ actorKind, accountKind }) => actorKind === 'api_key' && accountKind === 'user' ? t('through_key') : '';

/// Who made one call of a model in a task of `channel`. The check of the data is
/// Core's own, whatever the task came through.
export function performer({ kind, id, name }, channel) {
  if (id === 'data_protection') return `${t('account_system')} (${t('protection')})`;
  if (kind === 'system') return account({ actorKind: kind, actorId: id, origin: channel });
  return kind === 'user' ? named(name, 'account') : marked(name, kind);
}

export function person(name, icon = '') {
  if (!name) return text('');
  const initials = name.split(/[^\p{L}\p{N}]+/u).filter(Boolean).slice(0, 2).map((word) => [...word][0]).join('');
  return `<span class="dg-person"><tf-avatar size="xs" ${icon ? `icon="${icon}"` : `initials="${e(initials)}"`} aria-hidden="true"></tf-avatar><span>${e(name)}</span></span>`;
}

/// Who a task ran for, beside a picture that tells the system and access keys from people.
export const actor = (row) => person(account(row), row.actorKind === 'system' ? 'settings' : row.accountKind === 'api_key' ? 'key' : '');

export function label(prefix, raw) {
  if (!raw) return '-';
  const key = prefix + raw.replaceAll('.', '_');
  const translated = t(key);
  return translated === 'governance.' + key ? raw : translated;
}

export function operation(kind) {
  if (!kind.startsWith('training.') || kind === 'training.anonymize') return label('operation_', kind);
  return t('operation_training_of', { target: label('training_', kind.slice(9)) });
}

export function origin(key) {
  const name = I18n.t('events.origin_' + key);
  return name.startsWith('events.') ? key : name;
}

export function local(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  return new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0, 19);
}

export function instant(raw, previous) {
  if (!raw) return '';
  return local(previous) === raw ? previous : new Date(raw).toISOString();
}

export function chip(copy, tone = 'neutral', icon = '') {
  return `<tf-chip variant="outline" status="${tone}" ${icon ? `icon="${icon}"` : ''}>${e(copy)}</tf-chip>`;
}

const tones = {
  completed: ['ok', 'check'], active: ['ok', 'check'], closed: ['ok', 'check'], excluded: ['ok', 'check'], not_detected: ['neutral', 'check'],
  running: ['info', 'clock'], prepared: ['info', 'clock'], pending: ['info', 'clock'], investigating: ['warn', 'search'], open: ['warn', 'alert'],
  unknown: ['warn', 'question'], partial: ['warn', 'alert'], uncertain: ['warn', 'question'], notified: ['info', 'send'],
  failed: ['err', 'x'], rejected: ['err', 'ban'], unreadable: ['err', 'x'], detected: ['accent', 'user'], confirmed: ['accent', 'user'],
};
export const status = (state) => chip(label('status_', state), ...(tones[state] ?? []));
export const personal = (state) => chip(label('personal_', state), ...({ yes: ['accent', 'user'], unknown: ['warn', 'question'] }[state] ?? ['neutral', 'check']));

export function btn(key, action, variant = 'secondary', attrs = '') {
  return `<tf-button variant="${variant}" size="sm" data-action="${action}" ${attrs}>${tr(key)}</tf-button>`;
}

export function iconBtn(key, action, icon) {
  return `<tf-button variant="ghost" size="sm" icon="${icon}" data-action="${action}" title="${tr(key)}" aria-label="${tr(key)}"></tf-button>`;
}

/// The address of a list, or of one entry in it.
export function route({ tab, id, version, attempt }) {
  if (tab === 'catalog') return { screen: 'data-catalog', params: { ...(id && { assetId: id }), ...(version && { versionId: version }) } };
  const key = ['jobs', 'missing'].includes(tab) ? 'taskId' : 'entryId';
  return { screen: 'data-protection', params: { tab, ...(id && { [key]: id }), ...(attempt && { attemptId: attempt }) } };
}

export function href(target) {
  const { screen, params } = route(target);
  return `#/${screen}?${new URLSearchParams(params)}`;
}

/// A plain click stays in this view, so its filters and position are kept for
/// the way back; a click with a modifier opens the address like any other link.
export const opensHere = (event) => event.button === 0 && !(event.metaKey || event.ctrlKey || event.shiftKey || event.altKey);

export function ref(tab, id, name, version = '') {
  return `<a class="dg-link" href="${e(href({ tab, id, version }))}" data-ref="${tab}" data-id="${e(id)}"
    data-version="${e(version)}">${e(named(name, tab))}</a>`;
}

export function input(key, initial = '', attrs = '', caption = fieldName(key)) {
  return `<tf-input data-field="${key}" label="${tr(caption)}" value="${e(initial)}" autocomplete="off" ${attrs}></tf-input>`;
}

export function area(key, initial = '', max = 2048, caption = fieldName(key)) {
  return input(key, initial, `multiline rows="3" maxlength="${max}"`, caption);
}

export function select(key, options, selected, caption = fieldName(key)) {
  return `<tf-select data-field="${key}" label="${tr(caption)}" value="${e(selected)}">${
    options.map(([v, name]) => `<option value="${e(v)}"${v === selected ? ' selected' : ''}>${e(name)}</option>`).join('')
  }</tf-select>`;
}

export function lookup(key, caption = fieldName(key)) {
  return `<tf-combobox data-field="${key}" choice clearable wrap-selected min-chars="0" label="${tr(caption)}"
    placeholder="${tr('search')}"></tf-combobox>`;
}

/// `fetchOptions(query, offer)` answers with options; `offer` replaces them with the same ones
/// better described, while the field still waits for what that query found. Returns the way to
/// ask again.
export function suggestions(host, key, fetchOptions, onPick) {
  const box = host.querySelector(`[data-field="${key}"]`);
  let generation = 0;
  let timer;
  let asked = '';
  let answered = '';
  function offer(query, options) {
    answered = query.toLowerCase();
    box.options = options;
  }
  async function search(query) {
    const current = ++generation;
    clearTimeout(timer);
    asked = query;
    try {
      const show = (options) => { if (current === generation && box.isConnected) offer(query, options); };
      show(await fetchOptions(query, show));
    } catch (error) {
      if (current === generation && box.isConnected) toast(problem(error), 'error');
    }
  }
  function refresh(query = '') {
    offer('', []);
    return search(query);
  }
  box.addEventListener('input', ({ detail }) => {
    if (typeof detail?.query !== 'string') return;
    generation++;
    clearTimeout(timer);
    asked = detail.query;
    // Until the answer comes the field narrows what it has, which is right only for a longer query.
    if (!asked.toLowerCase().startsWith(answered)) offer('', []);
    timer = setTimeout(() => { if (box.isConnected) search(detail.query); }, 200);
  });
  box.addEventListener('change', ({ detail }) => {
    if (!detail || !('value' in detail)) return;
    onPick(detail.value, detail.label, box);
    // The search is over: the field offers everything again, not what was found for it.
    if (asked) refresh();
  });
  search('');
  return refresh;
}

export function facts(entries) {
  return `<dl class="dg-facts">${entries.map(([key, html]) =>
    `<div><dt>${tr(key)}</dt><dd>${html || text('')}</dd></div>`).join('')}</dl>`;
}

/// The few answers a reader opens the page for: `[caption, main, ...details]`.
export function tiles(entries) {
  return `<dl class="dg-tiles">${entries.map(([key, main, ...details]) => `<div><dt>${tr(key)}</dt><dd>${main || text('')}</dd>
    ${details.filter(Boolean).map((html) => `<dd class="dg-secondary">${html}</dd>`).join('')}</div>`).join('')}</dl>`;
}

/// Identifiers and digests as evidence, each ready to copy: `[caption, value]`.
export function evidence(entries) {
  return `<dl class="dg-ids">${entries.filter(([, value]) => value).map(([caption, value]) =>
    `<div><dt>${e(caption)}</dt><dd><span class="dg-id">${e(value)}</span><tf-button size="sm" variant="ghost" icon="copy"
      data-copy="${e(value)}" title="${e(I18n.t('common.copy'))}" aria-label="${e(I18n.t('common.copy'))}"></tf-button></dd></div>`).join('')}</dl>`;
}

const identifiers = (entries) => evidence(entries.map(([key, value]) => [t(key), value]));

/// `caption` names what the details are about where a page has more than one set of them.
export function technical(entries, caption = 'technical') {
  return technicalSets([['', entries]], caption);
}

/// The details of several things in one fold, each under the name it has on the page: `[name, entries, asset]`.
/// The page fills `data-place` with what tells the asset from others of its name.
export function technicalSets(sets, caption) {
  return `<tf-disclosure class="dg-technical" label="${tr(caption)}">${sets.map(([name, entries, asset]) =>
    (name && `<h4>${e(name)}${asset ? `<span data-place="${e(asset)}"></span>` : ''}</h4>`) + identifiers(entries)).join('')}</tf-disclosure>`;
}

export const glyph = (name) => `<svg class="dg-glyph" viewBox="0 0 24 24" aria-hidden="true"><use href="#i-${name}"/></svg>`;

export function card(title, html, action = '') {
  return `<section class="dg-card"><header><h2>${tr(title)}</h2>${action ? `<div class="dg-actions">${action}</div>` : ''}</header>${html}</section>`;
}

export function message(copy, tone = '') {
  return `<p class="dg-note ${tone}" role="${tone === 'danger' ? 'alert' : 'status'}">${e(copy)}</p>`;
}

/// A notice that asks for something, with the way to do it beside the sentence.
export function banner(copy, action = '', tone = 'warning') {
  return `<div class="dg-banner ${tone}" role="status"><p>${e(copy)}</p>${action}</div>`;
}

export function empty(icon, name, copy = '', action = '') {
  return `<tf-empty-state badge icon="${icon}" title="${e(name)}" message="${e(copy)}">${action}</tf-empty-state>`;
}

export function title(icon, name, { sub = '', state = '', actions = '' } = {}) {
  return `<tf-detail-header heading="1" icon="${icon}" title="${e(name)}" subtitle="${e(sub)}">
    <span slot="status" class="dg-tags">${state}</span><span slot="actions" class="dg-actions">${actions}</span></tf-detail-header>`;
}

/// What one field of an entry holds, in words.
export function revisionText(key, raw, names) {
  if (['status', 'severity', 'personal'].includes(key)) return label(key + '_', raw);
  if (['detected_at', 'dpa_notified_at', 'subjects_notified_at'].includes(key)) return when(raw);
  const kind = { owner_id: 'account', asset_ids: 'catalog', activity_id: 'activity' }[key];
  if (kind) return raw.split(' | ').map((id) => named(names?.get(id), kind)).join(', ');
  return raw;
}

const revisionValue = (key, raw, names) => text(raw && revisionText(key, raw, names));

/// One field of a change. Only what really went is struck out, and of the linked
/// assets only those that came or went are named.
function difference({ field, before, after }, names) {
  const shown = (raw) => revisionValue(field, raw, names);
  if (field !== 'asset_ids') {
    return [before && `<del>${shown(before)}</del>`, `<ins>${shown(after)}</ins>`].filter(Boolean).join('<span aria-hidden="true"> → </span>');
  }
  const [had, has] = [before, after].map((raw) => raw.split(' | ').filter(Boolean));
  const only = (these, others) => these.filter((id) => !others.includes(id)).join(' | ');
  return [['linked', only(has, had), 'ins'], ['unlinked', only(had, has), 'del']].filter(([, ids]) => ids)
    .map(([key, ids, tag]) => `<div>${tr(key)} <${tag}>${shown(ids)}</${tag}></div>`).join('');
}

const leading = ['title', 'status', 'owner_id', 'description', 'asset_ids'];
const place = ({ field }) => leading.includes(field) ? leading.indexOf(field) : leading.length;

/// The name of a field in the register `kind`; the description of an activity is its purpose.
export const recordField = (kind, field) => kind === 'activity' && field === 'description' ? 'purpose' : field;

/// Changed fields of one entry. `show` words what became of one of them.
export function changes(fields, { kind = '', names, show = (field) => difference(field, names) } = {}) {
  return `<dl>${fields.toSorted((a, b) => place(a) - place(b)).map((f) =>
    `<div><dt>${e(label('', recordField(kind, f.field)))}</dt><dd>${show(f)}</dd></div>`).join('')}</dl>`;
}

/// The changes of one entry, the newest first. `kind` names a register, where the
/// first revision may be the creation of the entry: no change of it can lack the
/// name it had before. The fields in `compared` have their values shown elsewhere on the page.
export function history(rows, { kind = '', names, compared = [] } = {}) {
  if (!rows.length) return message(t('no_history'));
  return `<ol class="dg-history">${rows.map((row) => {
    const created = kind && row.fields.some(({ field, before }) => field === 'title' && !before);
    // Nobody made the change without a number: an assessment of the data did.
    const author = row.revision ? account(row) : t('source_metadata');
    const number = kind ? assetVersion(row.revision) : row.revision ? `${t('revision')} ${row.revision}` : '';
    return `<li ${created ? 'class="created"' : ''}>
      <header><strong>${e(author)}</strong><time datetime="${e(row.changedAt)}">${e(when(row.changedAt))}</time>
        <span>${e(number)}</span></header>
      ${created ? `<p class="dg-created">${glyph('plus')}${tr('created_' + kind)}</p>` : ''}
      ${row.reason ? `<p>${e(row.reason)}</p>` : ''}
      ${changes(row.fields, { kind, names, show: (f) => created ? revisionValue(f.field, f.after, names)
        : compared.includes(f.field) ? `<span class="dg-secondary">${tr('compared_below')}</span>` : difference(f, names) })}</li>`;
  }).join('')}</ol>`;
}

const reasonOf = (error) => error?.reason || error?.message || '';

/// Hidden and missing are told apart to nobody, so both read the same.
export const refused = (error) => /not authorized|permission required|resource not found/i.test(reasonOf(error)) || reasonOf(error) === t('denied');

/// Somebody else changed the same thing first.
export const conflicted = (error) => /resource changed|conflict/i.test(reasonOf(error));

/// Faults the server names in whole, not by a field of the form.
const faults = ['activity_entry', 'duplicate_model', 'notification_time', 'time_range', 'unchanged_record', 'unchanged_task', 'unfinished_entry'];

export function problem(error) {
  const reason = reasonOf(error);
  const stopped = protectionStop(reason);
  if (stopped) return stopped;
  if (refused(error)) return t('denied');
  if (conflicted(error)) return t('conflict');
  if (/owning node/i.test(reason)) return t('wrong_node');
  if (/required evidence is unavailable/i.test(reason)) return t('unavailable');
  if (reason.startsWith('invalid ')) {
    const key = reason.slice(8).replaceAll(' ', '_');
    const name = label('', key);
    return faults.includes(key) ? name : name === key ? t('invalid_data') : t('invalid', { field: name });
  }
  if (/^(?:database operation|compliance storage|file operation|export encoding) failed$/.test(reason)) return t('failed');
  return withoutIds(reason) || t('failed');
}

export async function perform(button, work, errors) {
  if (button.hasAttribute('disabled') || button.hasAttribute('aria-busy')) return;
  button.setAttribute('aria-busy', 'true');
  if (errors) errors.replaceChildren();
  try {
    await work();
  } catch (error) {
    if (error?.name === 'AbortError' || !button.isConnected) return;
    if (errors) {
      errors.innerHTML = message(problem(error), 'danger');
      errors.scrollIntoView({ block: 'nearest' });
    } else toast(problem(error), 'error');
  } finally {
    button.removeAttribute('aria-busy');
  }
}

export function on(host, action, work) {
  const button = host.querySelector(`[data-action="${action}"]`);
  button?.addEventListener('click', () => perform(button, work, host.querySelector('[data-errors]')));
}

/// Copy buttons and links to other entries, wherever a page puts them.
export function bindPage(host, open) {
  host.addEventListener('click', async (event) => {
    const copy = event.target.closest('[data-copy]');
    if (copy) {
      const done = await copyText(copy.dataset.copy);
      toast(done ? I18n.t('common.copied') : t('copy_failed'), done ? 'success' : 'error');
      return;
    }
    const link = event.target.closest('a[data-ref]');
    if (!link || !opensHere(event)) return;
    event.preventDefault();
    const { ref, id, version } = link.dataset;
    open(ref, id, { version });
  });
}

/// Returns the step the button takes; it answers whether there was another page.
export function bindMore(host, size, total, fetchPage) {
  let offset = size;
  const more = host.querySelector('[data-action="more"]');
  more.hidden = offset >= Number(total);
  async function next() {
    if (offset >= Number(total)) return false;
    await fetchPage(offset);
    offset += size;
    more.hidden = offset >= Number(total);
    return true;
  }
  on(host, 'more', next);
  return next;
}

export function footer() {
  return `<div class="dg-save"><div data-errors></div><div class="dg-actions">${btn('cancel', 'cancel', 'ghost') + btn('save', 'save', 'primary')}</div></div>`;
}
