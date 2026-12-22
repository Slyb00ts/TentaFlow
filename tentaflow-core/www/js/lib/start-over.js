// ============ File: lib/start-over.js - Replaces the page of an ended session with a fresh one ============

import { ApiBinary, initTransport } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';

let leaving = false;

/**
 * What a session showed goes from the screen at once: the view, the windows over it, the messages. The rest of it
 * (timers, listeners, workers, what the modules keep in memory) ends only with the page, so the page is loaded
 * again and starts with the session the browser holds then, or with the login screen.
 *
 * `keepAddress` is for a session that ran out: the same person comes back to the same place. Otherwise the next one
 * may be somebody else, whom the address of the last view neither concerns nor should open.
 */
export function startOver({ keepAddress = false, reload = () => window.location.reload() } = {}) {
  if (leaving) return;
  leaving = true;
  ApiBinary.retire();
  document.documentElement.setAttribute('data-session-over', '');
  for (const el of [...document.body.children]) if (!el.classList.contains('conn-bar')) el.remove();
  // Before the first view the address is still the one this page was opened with.
  if (!keepAddress && Router.current()) window.history.replaceState(null, '', window.location.pathname);
  // A page loaded while the node is away would be the browser's error page. The connection bar tells of the wait.
  // `update-available` is a node that answers, although this page is too old to talk to it.
  ApiBinary.onLifecycle(({ type }) => {
    if (type === 'open' || type === 'update-available') reload();
  });
  initTransport();
}
