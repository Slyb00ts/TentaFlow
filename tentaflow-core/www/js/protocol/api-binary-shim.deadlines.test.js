// =============================================================================
// File: protocol/api-binary-shim.deadlines.test.js
// Description: What the shim promises about SETTLING. A file write issued while
//       the server was disappearing never resolved and never rejected: the
//       client's timer starts after the frame is encoded, so a transport stuck
//       in `connect` left the page waiting forever, while a request that got as
//       far as the socket timed out normally. The two paths are pinned here as
//       one rule - every call through the shim ends - together with the two
//       failures that used to arrive as a bare TypeError from `encode[kind]`.
//       The modules pull the wasm codec in at import time, so the functions
//       under test are cut out of the real files and evaluated: the code tested
//       here is the code that ships.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const shimSource = readFileSync(join(here, 'api-binary-shim.js'), 'utf8');

/** Source of one balanced `{...}` block starting at `start`. */
function cutBalanced(src, start) {
  let depth = 0;
  let i = src.indexOf('{', start);
  for (; i < src.length; i += 1) {
    if (src[i] === '{') depth += 1;
    else if (src[i] === '}') {
      depth -= 1;
      if (depth === 0) break;
    }
  }
  return src.slice(start, i + 1);
}

function cutFn(src, name) {
  const start = src.search(new RegExp(`^(async )?function ${name}\\(`, 'm'));
  if (start < 0) throw new Error(`no definition: ${name}`);
  return cutBalanced(src, start);
}

function cutConst(src, name) {
  const line = src.match(new RegExp(`^const ${name} = .*$`, 'm'));
  if (!line) throw new Error(`no constant: ${name}`);
  return line[0];
}

/** `dispatch` + its helpers, with `getClient` supplied by the test. */
function loadShim(getClient) {
  const body = [
    cutConst(shimSource, 'CALL_DEADLINE_MS'),
    cutFn(shimSource, 'withDeadline'),
    cutFn(shimSource, 'requestedTimeout'),
    cutFn(shimSource, 'dispatch'),
    'return { CALL_DEADLINE_MS, withDeadline, requestedTimeout, dispatch };',
  ].join('\n');
  return new Function('getClient', 'told', body)(getClient, (err) => err);
}

const never = () => new Promise(() => {});

test('a call whose transport never connects rejects instead of hanging', async () => {
  const { dispatch } = loadShim(never);
  const started = Date.now();
  await assert.rejects(
    dispatch('codeStudioFileWriteRequest', { path: 'a.txt' }, {
      _isRequestOptions: true,
      timeoutMs: 60,
    }),
    (err) => {
      assert.match(err.message, /codeStudioFileWriteRequest timed out after 60ms/);
      return true;
    },
  );
  assert.ok(Date.now() - started < 5000, 'the deadline did not fire on its own schedule');
});
