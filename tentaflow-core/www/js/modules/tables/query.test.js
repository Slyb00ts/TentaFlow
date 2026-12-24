// ===== File: modules/tables/query.test.js - the query page offers a file only for an answer that came whole =====

import '../tentabus/_test-setup.js';
import { window } from '../../sdk-runtime/_dom-test-harness.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

// tf-code-editor asks the document whether it takes shared style sheets; the
// list of tables finds its boxes with CSS.escape.
if (typeof globalThis.Document === 'undefined') globalThis.Document = window.Document;
if (typeof globalThis.CSS === 'undefined') globalThis.CSS = window.CSS;

const { queryPage } = await import('./query.js');

afterEach(() => { document.body.innerHTML = ''; });

/** The query page on a server whose every query ends at once, the way `ended` says. */
async function answerAfter(ended) {
  document.body.innerHTML = '<div id="tq-root"><div data-f="actions"></div><div data-f="body"></div></div>';
  const root = document.querySelector('#tq-root');
  const ctx = {
    admin: false,
    body: root.querySelector('[data-f="body"]'),
    frame({ actions = '' }) { root.querySelector('[data-f="actions"]').innerHTML = actions; },
    href: () => '#',
    go() {},
    api: {
      saved: async () => [],
      collections: async () => [{ collectionId: 'c-1', schema: 'onkologia', name: 'Onkologia', level: 'view' }],
      tables: async () => ['badania'],
      limits: async () => ({ minutes: 1 }),
      query: async () => ({ runId: 'r1', sql: 'SELECT count(*) AS par FROM onkologia.badania' }),
      part: async () => ({ columns: [{ name: 'par' }], rows: [], ended }),
      stop: async () => {},
    },
  };
  const page = queryPage(ctx, { q: 'new' });
  await page.start();
  ctx.body.querySelector('[data-act="run"]').click();
  for (let i = 0; i < 100 && !ctx.body.querySelector('[data-role="answer"] .tq-answer'); i++) {
    await new Promise((resolve) => { setTimeout(resolve, 10); });
  }
  const answer = ctx.body.querySelector('[data-role="answer"]');
  page.stop();
  return answer;
}

test('a query that ended before its answer offers no file, which would only run it again', async () => {
  for (const code of ['stopped', 'time', 'memory']) {
    const answer = await answerAfter({ code });
    assert.equal(Boolean(answer.querySelector('.tq-answer')), true, `${code}: the answer is drawn`);
    assert.equal(Boolean(answer.querySelector('[data-act="download"]')), false, `${code}: no file`);
  }
  for (const code of ['whole', 'more_rows']) {
    const answer = await answerAfter({ code });
    assert.equal(Boolean(answer.querySelector('[data-act="download"]')), true, `${code}: a file`);
  }
});
