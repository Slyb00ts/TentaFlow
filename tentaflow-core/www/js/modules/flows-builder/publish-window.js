// ===== File: flows-builder/publish-window.js - what a new version of a process brings, said before it takes effect =====

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { changesHtml, processChanges } from '/js/modules/flows-builder/process-diff.js';
import { formHtml, hint, note, row, section as heading, textInput } from '/js/modules/flows-builder/panel.js';

const listHtml = (changes) => (changes.length ? changesHtml(changes) : hint(I18n.t('bpmn.changes_drawing_only')));

/** Shows what separates two models of a process. */
export function openChanges(title, before, after) {
  const body = document.createElement('div');
  body.innerHTML = listHtml(processChanges(before, after));
  TfWindow.open({ title, icon: 'diff', body, buttons: 'close', width: 520, modal: true });
  body.closest('tf-window').classList.add('os-window');
}

/**
 * Asks for the sentence of the history and publishes. `published` is the version in force or null, `warnings` what is
 * worth a second thought, `running` the number of cases on the way; `publish(note)` does it.
 */
export function openPublish({ name, version, published, draft, warnings, running, publish, anchor }) {
  const changes = published ? processChanges(published, draft) : null;
  const content = document.createElement('div');
  const label = I18n.t('bpmn.publish_note');
  content.innerHTML = `${changes ? `${heading(I18n.t('bpmn.changes'), 'diff')}${listHtml(changes)}` : ''}${warnings.map((text) => note(text)).join('')}
    <div class="fb-publish-note">${formHtml([row(label, textInput('note', '', label, { placeholder: I18n.t('bpmn.publish_note_example') }))])}</div>
    ${running ? `<p class="os-hint">${escapeHtml(I18n.t('bpmn.publish_running', { count: running }))}</p>` : ''}`;
  const input = content.querySelector('tf-input');
  openFormWindow({ title: I18n.t('bpmn.publish_title', { name }), icon: 'upload', width: 540, cls: 'os-window', sections: [content], anchor,
    submitLabel: I18n.t('bpmn.publish_version', { version }), canSubmit: () => !!input.value.trim(), collect: () => input.value.trim(),
    onSubmit: async (text) => { await publish(text); return { message: I18n.t('bpmn.published', { version }) }; } });
  input.focus();
}
