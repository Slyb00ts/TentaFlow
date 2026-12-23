// ============ File: protocol/project-service-wire.test.js - service reports of a project through the actual Wasm codec ============

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { aboutOperation } from '../lib/operations.js';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'Build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function sent(name, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[name](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('a step carries what was written and leaves out what was not asked', { skip }, () => {
  const step = sent('projectStudioServiceReportStepRequest', { projectId: 'p1', reportId: 'r1', step: 'take_over' });
  assert.equal(step._variant, 'ProjectStudioBody.Service.ReportStepRequest');
  assert.equal(step.step, 'take_over');
  assert.equal(step.category, null);
  assert.equal(step.attachmentsJson, '');
  assert.throws(() => sent('projectStudioServiceReportStepRequest', { projectId: 'p1', step: 'start' }), /reportId/);
});

test('the times and the working hours come back as they were read', { skip }, () => {
  const terms = { unit: 'working_days', reaction: 3, repair: 14, workaround: 3, workaroundLasts: 14 };
  const calendar = {
    name: '',
    weeklyWindows: [{ weekday: 1, startMinute: 480, endMinute: 960 }],
    manualDaysOff: [{ date: '2026-12-28', reason: 'Przerwa' }],
    holidayPolicy: 'PolandStatutory',
  };
  const settings = { critical: { ...terms, unit: 'working_hours' }, serious: terms, low: { ...terms, unit: 'calendar_days' }, calendar };
  const saved = sent('projectStudioServiceSettingsSaveRequest', { projectId: 'p1', settings });
  assert.deepEqual(saved.settings, settings);
});

test('the console names the service reports, not the whole project', () => {
  assert.deepEqual(aboutOperation('ProjectStudioServiceReportsListRequest'), { place: 'places.service_reports', tried: 'view' });
  assert.deepEqual(aboutOperation('ProjectStudioServiceReportStepRequest'), { place: 'places.service_reports', tried: 'change' });
});
