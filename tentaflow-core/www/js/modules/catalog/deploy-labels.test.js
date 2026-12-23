// ===== File: modules/catalog/deploy-labels.test.js - in what the weights of a model are stored =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { weightsFormat } = await import('./deploy-labels.js');

test('the weights of a GPTQ model are told by their bits', () => {
  assert.equal(weightsFormat({ quantization: 'gptq_8bit', dtype: 'bfloat16' }), 'int8 (gptq)');
  assert.equal(weightsFormat({ quantization: 'gptq', dtype: 'bfloat16' }), 'int4 (gptq)');
  assert.equal(weightsFormat({ quantization: null, dtype: 'bfloat16' }), 'bfloat16');
});
