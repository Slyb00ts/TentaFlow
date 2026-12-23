// ============ File: catalog.js - Show version-specific decisions, task evidence and permitted register links. ============

import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { escapeHtml as e } from '/js/utils.js';
import { openable } from '/js/modules/s3/api.js';
import { comparePicked, comparison, pickFile } from './attachment.js';
import { registerRight } from './list.js';
import { assetLabels, placeName } from './place.js';
import {
  amount, area, assetName, assetVersion, banner, bindMore, btn, card, chip, glyph, label, message, moment, named, on, perform, person, ref,
  messages, ruleProfile, select, status, t, technical, tiles, title, tr, value, when,
} from './widgets.js';

const kindIcons = {
  project_file: 'file-text', project_attachment: 'paperclip', project_url: 'globe', bus_input: 'bus', bus_records: 'bus', external_service_input: 'globe', ml_dataset: 'database', speech_sample: 'mic',
  knowledge: 'book', camera: 'camera', s3_object: 'file', direct_text: 'list', direct_answer: 'terminal', direct_image: 'image', direct_audio: 'mic', direct_page: 'file', chat_file: 'paperclip',
};
const categories = (items) => items.map((key) => chip(label('pii_', key))).join('');

/// Data that no storage keeps is checked by the very task that used it. Anything else is read by
/// a task of its own, whatever engine that one starts with.
const checkedInUse = (kind) => kind.startsWith('direct_') || ['chat_file', 'bus_input', 'external_service_input'].includes(kind);

/// One assessment of a version. The one that counts is marked where there are more, because it is
/// not always the newest.
function decision({ kind }, item, people, counts) {
  const manual = ['excluded', 'confirmed'].includes(item.status);
  const author = manual ? named(people.get(item.actorId), 'account') : item.detector?.startsWith('rule/') ? t('source_rule')
    : [t('source_detector'), ruleProfile(item.detector)].filter(Boolean).join(', ');
  const tags = item.categories.length ? `<div class="dg-tags">${categories(item.categories)}</div>` : '';
  return `<li><header>${status(item.status)}${counts ? chip(t('current'), 'info') : ''}<strong>${e(author)}</strong><time datetime="${e(item.createdAt)}">${e(when(item.createdAt))}</time>
      ${item.taskId ? ref('jobs', item.taskId, t(checkedInUse(kind) ? 'show_task' : 'classification_task')) : ''}</header>
    <p>${e(manual ? item.reason : label('reason_', item.reason))}</p>
    ${tags && item.status === 'excluded' ? `<p>${e(t('ruled_out'))}</p>` : ''}${tags}</li>`;
}

/// What a version of messages read from a topic covers: `partition:first-last`, one per partition.
function place({ kind }, { sourceVersion }) {
  if (kind !== 'bus_records' || !/^\d+:\d+-\d+(,\d+:\d+-\d+)*$/.test(sourceVersion)) return '';
  return messages(sourceVersion.split(',').map((range) => range.split(/[:-]/)));
}

/// What the console may keep of a question that failed. The server's words can name what the reader
/// may not see, so a refusal leaves only its codes. A fault met in the browser, by the codec or on the
/// way, has no code, and its message names the request and its fields, never what they hold.
const fault = ({ code, reason, message }) => [code, reason?.code].filter(Boolean).join(' ') || message;

/// Offers to open each version on the page where it is kept, for a kind whose storage opens single
/// versions. The catalogue gives no right to the content and cannot tell who has one, so a button
/// stands only for a version the storage has just said this reader may open. The answer covers all
/// versions on the page, and what opens is that very version, also of a removed file.
function offerOrigins(view, asset, items) {
  if (asset.kind !== 's3_object') return () => {};
  const heading = view.host.querySelector('tf-detail-header .dg-actions');
  const key = asset.nativeId.slice(asset.nativeId.indexOf('/') + 1);
  const offer = (actions, action, text, variant, place) => {
    const there = actions.querySelector(`[data-action="${action}"]`);
    if (!place) there?.remove();
    if (!place || there) return;
    actions.insertAdjacentHTML('afterbegin', btn(text, action, variant, 'icon="database"'));
    on(actions, action, () => Router.navigate('s3', place));
  };
  let asking = 0;
  return async () => {
    const own = ++asking;
    // Links to the tasks of a decision carry `data-version` too.
    const sections = [...items.querySelectorAll('.dg-version')];
    const writes = new Set([asset.sourceVersion, ...sections.map((section) => section.dataset.source)]);
    const open = await openable(asset.namespaceId, key, [...writes]).catch((error) => {
      if (!view.signal.aborted) console.warn('[governance] versions the storage opens:', fault(error));
      return new Map();
    });
    if (own !== asking || view.signal.aborted) return;
    offer(heading, 'origin', 'open_file', 'secondary', !asset.removedAt && open.get(asset.sourceVersion));
    for (const section of sections) {
      const { version, source } = section.dataset;
      const inHeading = !asset.removedAt && version === asset.versionId;
      offer(section.querySelector('.dg-actions'), 'open-version', 'open_version', 'ghost', !inHeading && open.get(source));
    }
  };
}

/// Nobody reads a removed file any more, nor a former version in the storage: they wait for nothing.
const undecided = ({ kind, removedAt }, current) => message(removedAt || (kind === 's3_object' && !current)
  ? I18n.t('data_assessment.former') : t('no_decision'));
const verdict = ({ status: state, removedAt }) => removedAt && state === 'pending'
  ? chip(I18n.t('data_assessment.status_absent'), 'warn', 'question') : status(state);

/// Of a file the storage could not read the catalogue keeps only the digest of its description.
const unread = ['customer_encrypted', 'file_size_limit', 'storage_unreadable'];
const digestName = ({ kind }, standing) => kind === 's3_object' && unread.includes(standing?.reason) ? 'record_digest' : 'digest';

function versions(view, asset, rows, people) {
  return rows.map((row) => {
    const current = row.versionId === asset.versionId;
    const requested = row.versionId === view.state.version;
    const review = current && view.can('catalog.review') && !asset.removedAt;
    const [standing] = row.assessments;
    const shown = [...new Set(row.assessments.flatMap((item) => item.categories))];
    return `<section class="dg-version ${requested ? 'dg-selected' : ''}"
      data-version="${e(row.versionId)}" data-source="${e(row.sourceVersion)}" data-number="${row.versionNumber}" data-assessment="${e(standing?.assessmentId || '')}" data-shown="${e(JSON.stringify(shown))}">
      <header><div class="dg-tags"><h3>${e(assetVersion(row.versionNumber))}</h3>${current ? chip(t('current'), 'info') : ''}
        ${requested && !current ? chip(t('used_version'), 'accent') : ''}<span class="dg-secondary">${e([place(asset, row), amount(asset.kind, row.extent), moment(row.createdAt)].filter(Boolean).join(' · '))}</span></div>
        <div class="dg-actions">${view.can('jobs.read') ? btn('jobs_on_version', 'jobs-on', 'ghost', 'icon="brain"') : ''}
        ${review ? btn('review', 'review', 'secondary', 'icon="check"') : ''}</div></header>
      ${asset.kind === 'chat_file' ? comparison(row) : ''}<div data-review></div>
      ${row.assessments.length ? `<ol class="dg-history">${row.assessments.map((item, i, all) => decision(asset, item, people, all.length > 1 && i === 0)).join('')}</ol>` : undecided(asset, current)}
      ${technical([['version_id', row.versionId], ['source_version', row.sourceVersion], [digestName(asset, standing), row.digest],
        ...row.assessments.flatMap((item) => [['assessment_id', item.assessmentId], ['detector', item.detector], ['task_id', item.taskId], ['author', item.actorId]])], 'technical_version')}</section>`;
  }).join('');
}

function review(view, section) {
  const box = section.querySelector('[data-review]');
  if (box.childElementCount) return;
  const { version, assessment, shown } = section.dataset;
  box.innerHTML = `<div data-editing>
    ${select('personal', [['', t('choose')], ['yes', t('confirm_pii')], ['no', t('exclude_pii')]], '')}
    ${area('reason')}<div data-errors></div>
    <div class="dg-actions">${btn('cancel', 'cancel', 'ghost') + btn('save_review', 'save', 'primary')}</div>
    </div>`;
  on(box, 'cancel', () => {
    view.dirty = false;
    box.replaceChildren();
  });
  on(box, 'save', async () => {
    const reason = value(box, 'reason');
    const personal = value(box, 'personal');
    if (!personal) throw new Error(t('choose_decision'));
    if (!reason) throw new Error(t('need_reason'));
    await view.send('ReviewAsset', {
      assetId: view.state.id, versionId: version, assessmentId: assessment, shown: JSON.parse(shown), personal: personal === 'yes', reason,
    });
    await view.saved(view.state.id);
  });
  box.scrollIntoView({ block: 'nearest' });
}

async function reverseLinks(view, host) {
  if (!view.can('links.read')) return;
  const filter = { assetId: view.state.id };
  for (const kind of ['activity', 'breach']) {
    if (!view.can(registerRight(kind) + '.read')) continue;
    const part = document.createElement('div');
    host.append(part);
    let offset = 0;
    async function load() {
      const result = await view.send('ListRecords', { kind, filter: { ...filter, offset, limit: 20 } });
      if (offset === 0) {
        part.innerHTML = card(kind + '_title', `<ul class="dg-linked"></ul>
          ${Number(result.total) ? '' : message(t('no_records'))}${result.incomplete ? message(t('incomplete'), 'warning') : ''}
          ${btn('more', 'more')}`);
        on(part, 'more', load);
      }
      const list = part.querySelector('ul');
      for (const { entry } of result.rows) {
        list.insertAdjacentHTML('beforeend', `<li>${glyph(kind === 'activity' ? 'list' : 'alert')}<div>${ref(kind, entry.entryId, entry.title)}</div>${status(entry.status)}</li>`);
      }
      offset += result.rows.length;
      part.querySelector('[data-action="more"]').hidden = offset >= Number(result.total);
    }
    await load();
  }
}

export async function showAsset(view) {
  const { host, state, send } = view;
  const get = (offset) => send('GetAsset', { assetId: state.id, versionId: state.version || '', offset });
  const result = await get(0);
  const { asset } = result;
  const people = new Map(result.people);
  const missing = state.version && !result.versions.some((row) => state.version === row.versionId);
  const shown = result.versions.find((row) => row.versionId === asset.versionId);
  const name = assetName(asset.name, asset.kind);
  const attached = asset.kind === 'chat_file';
  // The name of a file from a chat begins with its kind.
  const kind = attached ? '' : label('kind_', asset.kind);
  view.entitle(name);
  host.innerHTML = title(kindIcons[asset.kind] ?? 'database', name, {
    sub: kind, state: asset.removedAt ? chip(t('removed'), 'neutral', 'trash') : '',
    actions: view.can('jobs.read') ? btn('jobs_on_asset', 'jobs', 'secondary', 'icon="brain"') : '',
  })
    + (asset.removedAt ? banner(t('removed_at', { date: when(asset.removedAt) }), '', 'info') : '')
    + (missing ? banner(t('version_unavailable')) : '')
    + tiles([
      ['classification', verdict(asset), asset.categories.length && `<span class="dg-tags">${categories(asset.categories)}</span>`],
      ['owner_id', asset.ownerId && person(named(people.get(asset.ownerId), 'account'))],
      ['current_version', e(assetVersion(asset.versionNumber)), shown && e(moment(shown.createdAt)),
        e(t('versions_total', { count: Number(result.total) }))],
      // Files sent in one message differ only by a fraction of a second, which is what lists tell them apart by.
      ['updated_at', e(attached ? when(asset.updatedAt, true) : moment(asset.updatedAt))],
    ])
    + '<div data-related class="dg-columns"></div>'
    + card('versions', `<div data-versions>${versions(view, asset, result.versions, people)}</div>${btn('more', 'more')}`)
    + technical([['asset_name', name === asset.name ? '' : asset.name], ['asset_id', asset.assetId], ['namespace_id', asset.namespaceId], ['native_id', asset.nativeId], ['owner_id', asset.ownerId], ['version_id', asset.versionId]], 'technical_asset');
  const items = host.querySelector('[data-versions]');
  const offer = offerOrigins(view, asset, items);
  let reading = 0;
  view.reread = async () => {
    const own = ++reading;
    offer();
    const labels = await assetLabels(view, [asset.assetId]).catch(() => new Map());
    if (own !== reading || view.signal.aborted) return;
    const place = placeName(labels.get(asset.assetId)?.place ?? []);
    host.querySelector('tf-detail-header').setAttribute('subtitle', [kind, place].filter(Boolean).join(' · '));
  };
  view.reread();
  on(host, 'jobs', () => view.go('jobs', null, { filter: { assetId: state.id }, names: { assetId: name } }));
  items.addEventListener('click', (event) => {
    const button = event.target.closest('tf-button[data-action]');
    if (!button) return;
    const section = button.closest('.dg-version');
    if (button.dataset.action === 'review') review(view, section);
    if (button.dataset.action === 'compare') pickFile(section);
    if (button.dataset.action === 'jobs-on') {
      perform(button, () => view.go('jobs', null, {
        filter: { assetId: state.id, versionId: section.dataset.version },
        names: { assetId: name, versionId: assetVersion(section.dataset.number) },
      }));
    }
  });
  items.addEventListener('change', (event) => {
    if (event.target.localName !== 'tf-file-input') return;
    // A file to compare is no edit of the decision that may be open beside it.
    event.stopPropagation();
    comparePicked(event);
  });
  bindMore(host.querySelector('.dg-card:has(> [data-versions])'), 20, result.total, async (offset) => {
    const page = await get(offset);
    if (page.asset.versionId !== asset.versionId || page.total !== result.total) throw new Error(t('conflict'));
    items.insertAdjacentHTML('beforeend', versions(view, asset, page.versions, new Map(page.people)));
    offer();
  });
  await reverseLinks(view, host.querySelector('[data-related]'));
}
