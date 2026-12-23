// ===== File: modules/catalog/deploy-problems.test.js - why a deployment failed, in plain words =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { deployProblem } = await import('./deploy-problems.js');

const stopped = (cause) => `engine stopped while starting ${cause}`;

test('an engine that did not start tells its reason and sends nobody to a file on the server', () => {
  assert.match(deployProblem(stopped('(gpu_shared): AssertionError: Error in memory profiling.')), /^Inny program na tej samej karcie.*Spróbuj jeszcze raz\.$/);
  assert.match(deployProblem(stopped('(killed)')), /zabrakło pamięci serwera/);
  assert.equal(deployProblem(stopped('(other): ValueError: rope_scaling: 1')), 'Silnik zatrzymał się przy uruchamianiu. Jego ostatni komunikat o błędzie: „ValueError: rope_scaling: 1”');
  assert.match(deployProblem(stopped('(other)')), /nie podał powodu/);
  // A cause a newer server knows is still told by the line it was read from.
  assert.match(deployProblem(stopped('(later): Something new')), /„Something new”$/);
});

test('any other error of a deployment stays as it is', () => {
  assert.equal(deployProblem('docker error: no such image'), 'docker error: no such image');
  assert.equal(deployProblem(null), null);
});
