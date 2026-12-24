// ===== File: flows-builder/process-diff.js - what changed between two models of a process, in the words of its author =====

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { icon } from '/js/lib/workspace.js';
import { processElementNames } from '/js/modules/flows-builder/bpmn.js';

// Two models that differ only in the order of keys or in an absent value say the same.
const canonical = (value) => {
  if (Array.isArray(value)) return value.map(canonical);
  if (!value || typeof value !== 'object') return value;
  return Object.fromEntries(Object.keys(value).sort().filter((key) => value[key] !== null && value[key] !== undefined).map((key) => [key, canonical(value[key])]));
};
export const sameValue = (a, b) => JSON.stringify(canonical(a)) === JSON.stringify(canonical(b));

const bodiesOf = (model) => {
  const list = [];
  const visit = (body, key) => {
    list.push([key, body]);
    for (const node of body.nodes ?? []) if (node.kind?.SubProcess) visit(node.kind.SubProcess.body, node.id);
  };
  visit(model, model.processId);
  for (const extra of model.additionalProcesses ?? []) visit(extra, extra.processId);
  return new Map(list);
};
// What a step does, without its name and, for a sub-process, without the steps inside: those are told on their own.
const workOf = ({ name, kind, ...rest }) => (kind?.SubProcess ? { ...rest, kind: { SubProcess: { ...kind.SubProcess, body: null } } } : { ...rest, kind });
const lanesOf = (body) => {
  const lanes = [];
  const visit = (sets) => { for (const set of sets ?? []) for (const lane of set.lanes) { lanes.push(lane); visit(lane.childLaneSets); } };
  visit(body?.modeling?.laneSets);
  return new Map(lanes.map((lane) => [lane.id, lane.name || I18n.t('bpmn.lane')]));
};
const SETTINGS = ['application', 'fields', 'variables', 'timerTimezone', 'workCalendar', 'messages', 'errors', 'escalations', 'signals', 'collaboration', 'dataStores'];

/** `[{ tone: 'ok' | 'bad' | '', text }]`: what is new, gone and different. Empty when at most the drawing moved. */
export function processChanges(before, after) {
  const was = bodiesOf(before);
  const now = bodiesOf(after);
  const names = { was: processElementNames(before), now: processElementNames(after) };
  const changes = [];
  const say = (tone, key, params) => changes.push({ tone, text: I18n.t(`bpmn.change_${key}`, params) });
  for (const [key, body] of now) {
    const old = was.get(key);
    const oldNodes = new Map((old?.nodes ?? []).map((node) => [node.id, node]));
    for (const node of body.nodes) {
      const name = names.now.get(node.id);
      const twin = oldNodes.get(node.id);
      if (!twin) { say('ok', 'step_added', { name }); continue; }
      if ((twin.name || '') !== (node.name || '')) say('', 'step_renamed', { from: names.was.get(node.id), to: name });
      if (!sameValue(workOf(twin), workOf(node))) say('', 'step_settings', { name });
    }
    if (!old) continue;
    const kept = new Set(body.nodes.map((node) => node.id));
    for (const node of old.nodes) if (!kept.has(node.id)) say('bad', 'step_removed', { name: names.was.get(node.id) });
    // An arrow of a step that came or went is part of that change.
    const both = (flow) => [flow.sourceId, flow.targetId].every((id) => kept.has(id) && oldNodes.has(id));
    const pair = (flow, list) => ({ from: list.get(flow.sourceId), to: list.get(flow.targetId) });
    const ends = (flow) => `${flow.sourceId} ${flow.targetId}`;
    const oldFlows = new Map(old.sequenceFlows.map((flow) => [ends(flow), flow]));
    const newFlows = new Map(body.sequenceFlows.map((flow) => [ends(flow), flow]));
    for (const [id, flow] of newFlows) {
      const twin = oldFlows.get(id);
      if (!twin) { if (both(flow)) say('ok', 'arrow_added', pair(flow, names.now)); }
      else if ((twin.condition ?? '') !== (flow.condition ?? '')) say('', 'arrow_condition', pair(flow, names.now));
    }
    for (const [id, flow] of oldFlows) if (!newFlows.has(id) && both(flow)) say('bad', 'arrow_removed', pair(flow, names.was));
    const [oldLanes, newLanes] = [lanesOf(old), lanesOf(body)];
    for (const [id, name] of newLanes) {
      if (!oldLanes.has(id)) say('ok', 'lane_added', { name });
      else if (oldLanes.get(id) !== name) say('', 'lane_renamed', { from: oldLanes.get(id), to: name });
    }
    for (const [id, name] of oldLanes) if (!newLanes.has(id)) say('bad', 'lane_removed', { name });
  }
  for (const key of SETTINGS) if (!sameValue(before[key] ?? [], after[key] ?? []) && !(isEmpty(before[key]) && isEmpty(after[key]))) say('', `setting_${key}`);
  return changes;
}
const isEmpty = (value) => value === null || value === undefined || (typeof value === 'object' && !Object.keys(value).length);

/** Whether publishing the draft would give a version that differs from the published one, its drawing included. */
export const processDiffers = (published, draft) => !sameValue(withoutPins(published), withoutPins(draft));
// The pin of a calendar and the rule for a missing field are made by publishing, not by the author.
const withoutPins = (model) => ({ ...model, calendarPin: null, fieldRule: null, additionalProcesses: (model.additionalProcesses ?? []).map((body) => ({ ...body, calendarPin: null })) });

const SIGN = { ok: 'plus', bad: 'minus', '': 'edit' };
export const changesHtml = (changes) => `<ul class="fb-changes">${changes.map(({ tone, text }) => `<li class="${tone ? `is-${tone}` : ''}">${icon(SIGN[tone])}<span>${escapeHtml(text)}</span></li>`).join('')}</ul>`;
