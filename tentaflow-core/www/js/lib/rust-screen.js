// =============================================================================
// File: lib/rust-screen.js
// Purpose: Puts what is written in Rust (tentaflow-console) into this program:
//          the way in, the menu, and screens the router shows like any other
//          one. Another screen is one line in tentaflow-console-web/src/guest.rs and
//          `Router.register('id', rustScreen('id'))` here.
//          Such a screen lives until the page is left: what it does, such as an
//          answer that still comes, goes on while another one is looked at.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { SESSION_STORAGE_KEY } from '/js/protocol/session-token.js';
import { holdPresence } from '/js/lib/idle/presence.js';
import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import { initWithFallback } from '/js/wasm-fallback.js';

let console_;
const rust = () => (console_ ??= import('/js/console/console_glue.js').then(async (glue) => {
  await initWithFallback(glue.default, new URL('/js/console/console_glue_asm.js', import.meta.url));
  return glue;
}));

/** The way in, over the page. `onIn` builds what is behind it, once somebody is let in. */
export async function openDoor(onIn) {
  const host = Object.assign(document.createElement('div'), { id: 'door' });
  document.body.append(host);
  const behind = document.getElementById('app-root');
  let door;
  const hears = {
    async in() {
      behind.classList.add('is-coming');
      await ApiBinary.setJwt(localStorage.getItem(SESSION_STORAGE_KEY));
      onIn();
    },
    gone() {
      behind.classList.remove('is-coming');
      door.end();
      host.remove();
    },
    language: ({ code }) => I18n.setLanguage(code),
  };
  door = (await rust()).openDoor(host, (name, data) => hears[name]?.(data));
}

/** The menu around the page, which is the child of `host` with `slot="screen"`. It is there once this answers. */
export async function openMenu(host, hears) {
  const { openMenu: open } = await rust();
  return new Promise((there) => {
    const menu = open(host, (name, data) => (name === 'there' ? there(menu) : hears[name]?.(data)));
  });
}

export function rustScreen(id) {
  const host = Object.assign(document.createElement('div'), { className: 'rust-screen' });
  let room;
  let isSeen = false;
  let release = null;
  const hears = {
    go: ({ address }) => Router.open(address),
    holds({ on }) {
      release?.();
      release = on ? holdPresence() : null;
    },
  };
  const open = async () => {
    const room = (await rust()).openRoom(host, id, (name, data) => hears[name]?.(data));
    I18n.subscribe(() => room.speaks(I18n.getLanguage()));
    return room;
  };
  return {
    async show() {
      isSeen = true;
      document.getElementById('main').replaceChildren(host);
      room ??= open();
      (await room).seen(isSeen);
    },
    /** Nobody waits here for a screen that is still being loaded. */
    unmount() {
      isSeen = false;
      host.remove();
      room.then((own) => own.seen(isSeen), () => {});
    },
  };
}
