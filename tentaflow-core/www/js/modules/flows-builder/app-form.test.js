// ============ File: flows-builder/app-form.test.js - what the whole form says every person sees on every way of a case ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS', 'navigator']) {
  if (globalThis[name] === undefined) globalThis[name] = window[name];
}
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
const { emptyProcessModel } = await import('./bpmn.js');
const { formProblems, setCell, takeForm } = await import('./app-form.js');
const { wholeForm } = await import('./whole-form.js');

const FORM = {
  addonId: 'sales', formId: 'lead', name: 'Lead', actions: [], stages: [{ id: 'offer', name: 'Offer' }], optionNames: {},
  sections: [{ id: 'live', name: 'Live', comments: true }, { id: 'scope', name: 'Scope' }, { id: 'solution', name: 'Solution' }],
  fields: [{ id: 'next', name: 'Next step', kind: 'Text', section: 'live' }, { id: 'path', name: 'Path', kind: 'Choice', options: ['known', 'research'], section: 'scope' },
    { id: 'risk', name: 'Risk', kind: 'Text', section: 'solution' }],
};
const outcome = { id: 'done', label: 'Done', tone: 'Ok', requiresNote: false };
const task = (id, form, sections) => ({ id, name: id, kind: { UserTask: { assigneeUserId: null, outputMapping: {}, work: { instructions: '', who: { rules: ['Starter'], many: 'First' }, sees: [], sections, form, outcomes: [outcome], outcomeVariable: 'said' } } } });
const flow = (sourceId, targetId, condition = null) => ({ id: `${sourceId}_${targetId}`, sourceId, targetId, condition });

/** Sort -> known: Offer; research: Research -> Offer. */
function model() {
  const made = emptyProcessModel();
  takeForm(made, FORM);
  const later = [{ section: 'solution', when: { Step: { nodeId: 'Research', done: true } } }];
  Object.assign(made, {
    nodes: [{ id: 'Start', name: '', kind: 'Start' }, task('Sort', [{ fieldId: 'path', mode: 'Required' }], [{ section: 'scope' }]), { id: 'Gate', name: '', kind: { ExclusiveGateway: { defaultFlowId: null } } },
      task('Research', [{ fieldId: 'risk', mode: 'Required' }], []), task('Offer', [], later), { id: 'End', name: '', kind: 'End' }],
    sequenceFlows: [flow('Start', 'Sort'), flow('Sort', 'Gate'), flow('Gate', 'Offer', 'vars.path == "known"'), flow('Gate', 'Research', 'vars.path == "research"'), flow('Research', 'Offer'), flow('Offer', 'End')],
    diagram: { shapes: [], edges: [] },
  });
  made.application.others.hidden = ['live'];
  return made;
}
const signs = (view, section) => Object.fromEntries(view.columns.map((column) => [column.id, view.cell(view.sections.find((entry) => entry.id === section), column)[0]]));

test('a way settles the conditions it decides and leaves the rest open', () => {
  const made = model();
  assert.deepEqual(signs(wholeForm(made, [FORM], null), 'solution'), { '@author': 'see', '@others': 'see', Sort: 'hide', Research: 'fill', Offer: 'when' });
  const known = wholeForm(made, [FORM], { fieldId: 'path', value: 'known' });
  assert.equal(signs(known, 'solution').Offer, 'hide', 'the step is not on this way');
  assert.deepEqual(known.columns.filter((column) => !known.on(column)).map((column) => column.id), ['Research']);
  const research = wholeForm(made, [FORM], { fieldId: 'path', value: 'research' });
  assert.equal(signs(research, 'solution').Offer, 'see', 'every case on this way has been through the step');
  assert.deepEqual(signs(research, 'live'), { '@author': 'fill', '@others': 'hide', Sort: 'hide', Research: 'hide', Offer: 'hide' });
});

test('an unfinished condition and a step that is gone are told before publication', () => {
  const made = model();
  assert.deepEqual(formProblems(made, [FORM]), []);
  setCell(made, FORM, 'scope', { who: 'others' }, 'when');
  made.nodes = made.nodes.filter((node) => node.id !== 'Research');
  made.sequenceFlows = made.sequenceFlows.filter((edge) => edge.sourceId !== 'Research' && edge.targetId !== 'Research');
  assert.deepEqual(formProblems(made, [FORM]).map(({ nodeId }) => nodeId), [null, 'Offer']);
  assert.equal(formProblems(made, []).length, 1, 'without its application nothing else is worth saying');
});
