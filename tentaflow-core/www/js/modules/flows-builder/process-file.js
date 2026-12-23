// ===== File: flows-builder/process-file.js - a process as a file: reading a BPMN document in and handing one out =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { checkProcessDocument, processEditorLabels } from '/js/modules/flows-builder/bpmn.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-code-editor.js';
import '/js/components/tf-alert.js';

/**
 * Asks for a BPMN document, by file or pasted, and hands the translation of the server to `onRead(response, xml)`.
 * What it answers ends the window: a message for the toast, or nothing. `canRead` says whether there is still a
 * place for it.
 */
export function openProcessImport({ subject, note, initialXml = '', canRead = () => true, onRead, anchor = null }) {
  const section = document.createElement('div');
  section.className = 'fb-process-import';
  section.innerHTML = `<tf-file-input class="os-drop" accept=".bpmn,.xml" label="${escapeAttr(I18n.t('bpmn.xml_file'))}"></tf-file-input>
    <tf-code-editor language="html" aria-label="${escapeAttr(I18n.t('bpmn.xml_document'))}"></tf-code-editor>
    <p class="os-hint">${escapeHtml(I18n.t('bpmn.import_editor_hint'))}</p>
    <tf-alert data-file-error tone="danger" hidden></tf-alert>`;
  const editor = section.querySelector('tf-code-editor');
  editor.labels = processEditorLabels();
  if (initialXml) editor.value = initialXml;
  // Escape inside the editor is its way out of the Tab trap (Escape, then Tab); it must not also close the window.
  editor.addEventListener('keydown', (event) => { if (event.key === 'Escape') event.stopPropagation(); });
  let fileGeneration = 0;
  let fileBusy = false;
  let submitted = false;
  const win = openFormWindow({ title: I18n.t('bpmn.import_xml'), icon: 'upload', subject, cls: 'os-window', anchor,
    note: { text: note }, sections: [section], submitLabel: I18n.t('bpmn.import_apply'),
    canSubmit: () => !fileBusy && !!editor.value.trim() && canRead(),
    collect: () => editor.value,
    onSubmit: async (xml) => {
      checkProcessDocument(xml);
      const response = await ApiBinary.one('processXmlImportRequest', { xml });
      if (!canRead() || !win.isConnected) throw new Error(I18n.t('bpmn.editor_changed'));
      const result = await onRead(response, xml);
      submitted = true;
      return result;
    },
  });
  // Dismissing the form with pasted text in it (Escape, the backdrop) asks first; Cancel is the explicit way out.
  win.addEventListener('close-request', async (event) => {
    if (submitted || win._asking || !editor.value.trim()) return;
    event.preventDefault();
    win._asking = true;
    const discard = await TfWindow.confirm({ cls: 'os-window', title: I18n.t('bpmn.import_discard_title'), message: I18n.t('bpmn.import_discard_hint'),
      confirmLabel: I18n.t('bpmn.import_discard'), cancelLabel: I18n.t('bpmn.import_keep_editing'), danger: true });
    win._asking = false;
    if (discard && win.isConnected) win.close(true);
  });
  section.querySelector('tf-file-input').addEventListener('change', async (event) => {
    if (event.target.tagName !== 'TF-FILE-INPUT') return;
    const generation = ++fileGeneration;
    const file = event.detail.files[0];
    if (!file) return;
    const error = section.querySelector('[data-file-error]');
    error.hidden = true;
    fileBusy = true;
    try {
      if (file.size > 512 * 1024) throw new Error(I18n.t('bpmn.document_too_large'));
      const xml = await file.text();
      if (generation !== fileGeneration || !win.isConnected) return;
      checkProcessDocument(xml);
      editor.value = xml;
    } catch (failure) {
      if (generation !== fileGeneration || !win.isConnected) return;
      error.hidden = false;
      error.setAttribute('message', failure.message);
    } finally {
      if (generation === fileGeneration) { fileBusy = false; section.dispatchEvent(new CustomEvent('change', { bubbles: true })); }
    }
  });
}

export function saveFile(name, type, content) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** Hands out a stored version of the process (the draft with `version` null) as a .bpmn file. */
export async function exportProcess(definitionId, name, version = null) {
  const { xml } = await ApiBinary.one('processXmlExportRequest', { definitionId, version });
  saveFile(`${name.replace(/[^\p{L}\p{N}_-]/gu, '_')}.bpmn`, 'application/xml;charset=utf-8', xml);
}
