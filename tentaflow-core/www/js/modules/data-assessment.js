// ============ File: data-assessment.js - What the data catalogue decided about the items another screen lists. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import { whileShown } from '/js/lib/session-rights.js';
import { permission } from './governance/api.js';
import { chip } from './governance/widgets.js';
import '/js/components/tf-button.js';

const t = (key) => I18n.t(`data_assessment.${key}`);
const BATCH = 512;

// `excluded` is a person's decision and the only one shown in green: a scan that
// found nothing is not a promise that the content is safe. The last four are the
// absence of a decision, each saying why there is none.
const STATES = {
  pending: ['info', 'clock'], unreadable: ['err', 'x'], partial: ['warn', 'alert'], failed: ['err', 'x'],
  uncertain: ['warn', 'question'], detected: ['accent', 'user'], confirmed: ['accent', 'user'],
  not_detected: ['neutral', 'check'], excluded: ['ok', 'check'],
  absent: ['warn', 'question'], outdated: ['warn', 'clock'], unknown: ['warn', 'question'], checking: ['info', 'clock'],
};

export const seesAssessments = (me) => permission(me, 'catalog.read');

/// Calls `draw(me)` when the reader who has `host` open is given or loses the decisions.
export const followAssessments = (host, me, draw) => whileShown(host, me, ['compliance.catalog.read'], draw);

async function ask(me, action, fields, type) {
  const answer = await ApiBinary.action('governanceRequest', { orgId: me.orgId, action, fields });
  const found = answer.result?.[type];
  if (answer.orgId !== me.orgId || !found) throw new Error(I18n.t('governance.session_changed'));
  return found;
}

/// The catalogue entries of `items`: `[{ id, version }]`, where `version` is the digest
/// of the content on the screen, or undefined when its source keeps none to compare.
/// A reader without the right gets null, and nothing is asked on their behalf.
export async function assess(me, kind, namespaceId, items) {
  if (!seesAssessments(me)) return null;
  const byId = new Map();
  let incomplete = false;
  try {
    const assets = new Map();
    for (let start = 0; start < items.length; start += BATCH) {
      const nativeIds = items.slice(start, start + BATCH).map((item) => item.id);
      const found = await ask(me, 'SourceAssets', { kind, namespaceId, nativeIds }, 'Assets');
      incomplete ||= found.incomplete;
      for (const asset of found.rows) assets.set(asset.nativeId, asset);
    }
    for (const { id, version } of items) {
      const asset = assets.get(id);
      if (!asset) {
        byId.set(id, { state: 'absent' });
        continue;
      }
      const current = !asset.removedAt && (version === undefined || version === asset.sourceVersion);
      byId.set(id, { state: current ? asset.status : 'outdated', assetId: asset.assetId, versionId: asset.versionId });
    }
  } catch {
    // Said on the screen as unknown: a list must stay usable without the catalogue,
    // but it must not look as if there were nothing to report.
    for (const { id } of items) byId.set(id, { state: 'unknown' });
  }
  return { byId, incomplete };
}

/// The decision about one former version of an item, found by the id its source gave that version
/// and by nothing else. The source offers only its current content for reading, so what was not
/// decided in time is `absent` for good, even when the catalogue still calls it pending.
export async function assessFormer(me, kind, namespaceId, { id, version }) {
  if (!seesAssessments(me)) return null;
  try {
    const { rows: [asset], incomplete } = await ask(me, 'SourceAssets', { kind, namespaceId, nativeIds: [id] }, 'Assets');
    const missing = { state: incomplete ? 'unknown' : 'absent' };
    if (!asset) return missing;
    const { versions } = await ask(me, 'GetAsset', { assetId: asset.assetId, versionId: version, offset: 0 }, 'Asset');
    const found = versions.find((row) => row.sourceVersion === version);
    if (!found) return missing;
    return { state: found.assessments[0]?.status ?? missing.state, assetId: asset.assetId, versionId: found.versionId };
  } catch {
    return { state: 'unknown' };
  }
}

export const entryOf = (assessments, id) => assessments?.byId.get(id) ?? { state: 'checking' };

export function assessmentChip({ state }) {
  const known = Object.hasOwn(STATES, state) ? state : 'unknown';
  return chip(t(`status_${known}`), ...STATES[known]);
}

/// The way to the exact version in the catalogue, or null when there is none to open.
/// `current` returns the entry at the time of the click, because a table keeps the
/// button while another row moves into its place.
export function assessmentLink(me, current, { labelled = false } = {}) {
  if (!current().assetId) return null;
  const button = document.createElement('tf-button');
  button.setAttribute('variant', 'ghost');
  button.setAttribute('size', 'sm');
  button.setAttribute('icon', 'database');
  if (labelled) button.textContent = t('open');
  else {
    button.setAttribute('title', t('open'));
    button.setAttribute('aria-label', t('open'));
  }
  button.addEventListener('click', (event) => {
    event.stopPropagation();
    const { assetId, versionId } = current();
    if (assetId) Router.navigate('data-catalog', { orgId: me.orgId, assetId, versionId });
  });
  return button;
}
