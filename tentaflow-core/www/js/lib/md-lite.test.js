// =============================================================================
// File: lib/md-lite.test.js
// Description: The dashboard's markdown renderer. It is the one renderer every
// screen uses - chat bubbles, addon mime outputs and the TentaQuant notebook -
// so the block rules (headings, lists, paragraphs) are pinned here together
// with the two features that were always there: code fences and <think> blocks.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';

const { renderMarkdown } = await import('/js/lib/md-lite.js');

test('text is escaped, so markdown never smuggles markup through', () => {
  assert.equal(renderMarkdown('# <img src=x onerror=alert(1)>'),
    '<h1>&lt;img src=x onerror=alert(1)&gt;</h1>');
  assert.match(renderMarkdown('- <script>alert(1)</script>'), /&lt;script&gt;/);
});
