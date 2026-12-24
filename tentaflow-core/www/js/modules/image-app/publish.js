// ===== File: modules/image-app/publish.js - the window that gives an application a name and people =====

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfWindow } from '/js/components/tf-window.js';
import { T } from './common.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-input.js';
import '/js/components/tf-menu.js';
import { serverText } from '/js/protocol/server-words.js';

// The limits of the server (`dispatch/image_apps.rs`).
const MAX = { name: 80, description: 300 };

function whyNot(err) {
  if (err.reason?.code === 'group_forbidden') return T('group_forbidden', err.reason.params);
  const said = serverText(err);
  if (/somebody else changed/.test(said)) return T('changed_meanwhile');
  if (/changed in the flow builder/.test(said)) return T('changed_in_flow');
  if (/no longer exists/.test(said)) return T('gone');
  return T('not_published', { message: err.message });
}

/**
 * Asks for the rest of what an application needs and publishes it. `draft` keeps what is typed here,
 * also when the window is closed. Resolves to the id of the application, or null.
 */
export function publish({ id, version, model, draft, groups }) {
  const body = document.createElement('div');
  body.className = 'img-publish';
  body.innerHTML = `
    <div data-problem></div>
    <tf-input data-draft="name" label="${escapeAttr(T('name'))}" maxlength="${MAX.name}" value="${escapeAttr(draft.name)}"></tf-input>
    <tf-input data-draft="description" label="${escapeAttr(T('purpose'))}" maxlength="${MAX.description}" placeholder="${escapeAttr(T('purpose_example'))}" value="${escapeAttr(draft.description)}"></tf-input>
    <div>
      <div class="img-hint">${escapeHtml(T('who_uses'))}</div>
      <div class="img-publish__groups"></div>
    </div>
    <p class="img-hint" data-who></p>`;
  const people = body.querySelector('.img-publish__groups');

  const drawGroups = () => {
    const chosen = groups.filter((group) => draft.groups.includes(group.id));
    const left = groups.filter((group) => !draft.groups.includes(group.id));
    people.innerHTML = `
      ${chosen.map((group) => `<tf-chip status="info" icon="users" removable remove-label="${escapeAttr(T('group_remove', { name: group.name }))}" data-group="${escapeAttr(group.id)}">${escapeHtml(group.name)}</tf-chip>`).join('')}
      ${left.length ? `<tf-button variant="ghost" size="sm" icon="plus" data-add>${escapeHtml(T('group_add'))}</tf-button>
      <tf-menu placement="bottom-start">${left.map((group) => `<tf-menu-item action="${escapeAttr(group.id)}" icon="users">${escapeHtml(group.name)}</tf-menu-item>`).join('')}</tf-menu>` : ''}`;
    const menu = people.querySelector('tf-menu');
    const add = people.querySelector('[data-add]');
    if (menu) menu.anchor = add;
    add?.addEventListener('click', () => (menu.hasAttribute('open') ? menu.close() : menu.open()));
    menu?.addEventListener('action', (event) => {
      draft.groups.push(event.detail.action);
      drawGroups();
    });
    body.querySelector('[data-who]').textContent = T(chosen.length ? 'who_sees' : groups.length ? 'only_you' : 'no_groups');
  };
  people.addEventListener('remove', ({ target }) => {
    draft.groups = draft.groups.filter((group) => group !== target.dataset.group);
    drawGroups();
  });
  drawGroups();
  body.addEventListener('input', ({ target }) => {
    const field = target.closest('[data-draft]');
    if (!field) return;
    draft[field.dataset.draft] = field.value;
    field.removeAttribute('error');
  });

  return new Promise((resolve) => {
    let published = null;
    TfWindow.open({
      title: T(id ? 'publish_change' : 'publish_title'),
      width: 520,
      modal: true,
      body,
      footer: `
        <tf-button variant="ghost" data-action="close">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
        <tf-button variant="primary" icon="share" data-publish>${escapeHtml(T('publish'))}</tf-button>`,
    });
    const win = body.closest('tf-window');
    const button = win.querySelector('[data-publish]');
    // `closed` too, for a window taken off the page with the screen under it.
    for (const gone of ['closing', 'closed']) win.addEventListener(gone, () => resolve(published));
    // Closed now, the window could not say how it ended.
    win.addEventListener('close-request', (event) => { if (button.hasAttribute('disabled')) event.preventDefault(); });
    button.addEventListener('click', async () => {
      const name = body.querySelector('[data-draft="name"]');
      if (!draft.name.trim()) {
        name.setAttribute('error', T('name_missing'));
        name.focus();
        return;
      }
      button.setAttribute('disabled', '');
      try {
        ({ id: published } = await ApiBinary.one('imageAppsSaveRequest', { id, version, ...draft, model }));
        win.close(true);
      } catch (err) {
        body.querySelector('[data-problem]').innerHTML = `<tf-alert tone="danger" live message="${escapeAttr(whyNot(err))}"></tf-alert>`;
        button.removeAttribute('disabled');
      }
    });
  });
}
