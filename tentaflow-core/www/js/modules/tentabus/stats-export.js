// ===== File: modules/tentabus/stats-export.js - "Eksport CSV": the file is made in the browser from the figures on screen =====

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { patchHtml } from '/js/lib/dom-patch.js';
import { T, fmtCount } from '/js/modules/tentabus/format.js';
import { windowEl } from '/js/modules/tentabus/windows.js';
import { CSV_COLUMNS, csvFileName, csvLines, stamp } from '/js/modules/tentabus/stats-model.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-select.js';
import '/js/components/tf-input.js';
import '/js/components/tf-alert.js';

const S = (key, params) => T(`stats.csv.${key}`, params);
const PREVIEW_LINES = 5;

function download(fileName, text, bom) {
  const blob = new Blob([bom ? `﻿${text}` : text], { type: 'text/csv;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

/**
 * `answer` is what the tab shows; `queryAll(fromMs, toMs)` asks for every kind
 * over the same range and nodes, for the second choice.
 */
export function openStatsExport({ answer, filters, instanceLabel, names, nodeName, queryAll, describeError }) {
  const win = windowEl({ title: S('title'), icon: 'download', width: 760, cls: 'tb-stats-export' });
  const kindName = (kind) => T(`stats.kinds.${kind}`);
  const what = kindName(filters.kind);
  win.innerHTML = `
    <div slot="body" class="stack">
      <div>${escapeHtml(S('lead'))}</div>
      <tf-choice-group data-role="what" value="view" columns="1" aria-label="${escapeAttr(S('what'))}">
        <tf-choice-card value="view" icon="bar-chart" heading="${escapeAttr(S('view', { kind: what }))}" description="${escapeAttr(S('view_text', { count: fmtCount((answer.rows || []).length), n: (answer.rows || []).length, from: stamp(answer.fromMs), to: stamp(answer.toMs) }))}"></tf-choice-card>
        <tf-choice-card value="all" icon="layers" heading="${escapeAttr(S('all'))}" description="${escapeAttr(S('all_text'))}"></tf-choice-card>
      </tf-choice-group>
      <div class="tb-stats-export-row">
        <tf-select data-role="separator" label="${escapeAttr(S('separator'))}"></tf-select>
        <tf-select data-role="encoding" label="${escapeAttr(S('encoding'))}"></tf-select>
      </div>
      <tf-input data-role="name" label="${escapeAttr(S('file_name'))}" value="${escapeAttr(csvFileName(instanceLabel, answer.fromMs, answer.toMs))}"></tf-input>
      <div class="tb-stats-label">${escapeHtml(S('preview'))}</div>
      <pre class="tb-stats-preview" data-role="preview"></pre>
      <div class="tb-stats-note">${escapeHtml(S('units'))}</div>
      <div data-role="error"></div>
    </div>
    <div slot="footer">
      <span class="tb-foot-note">${escapeHtml(S('zabbix'))}</span>
      <tf-button variant="ghost" data-act="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" icon="download" data-act="go">${escapeHtml(S('download'))}</tf-button>
    </div>`;
  document.body.appendChild(win);
  const q = (role) => win.querySelector(`[data-role="${role}"]`);
  q('separator').setOptions([{ value: ';', label: S('semicolon') }, { value: ',', label: S('comma') }], I18n.getLanguage() === 'en' ? ',' : ';');
  q('encoding').setOptions([{ value: 'bom', label: S('utf8_bom') }, { value: 'utf8', label: S('utf8') }], 'bom');
  const go = win.querySelector('[data-act="go"]');
  let everything = null;

  const chosen = () => (q('what').value === 'all' ? everything : answer);
  const lines = () => csvLines(chosen(), {
    header: CSV_COLUMNS.map((c) => S(`col.${c}`)),
    separator: q('separator').value,
    names,
    nodeName,
    allNodes: T('stats.all_nodes'),
    kindName,
  });

  async function refresh() {
    patchHtml(q('error'), '');
    if (q('what').value === 'all' && !everything) {
      go.setAttribute('disabled', '');
      q('preview').textContent = T('shell.loading');
      try {
        everything = await queryAll(answer.fromMs, answer.toMs);
      } catch (err) {
        q('preview').textContent = '';
        patchHtml(q('error'), `<tf-alert tone="error" message="${escapeAttr(describeError(err))}"></tf-alert>`);
        return;
      }
    }
    if (!chosen()) return;
    go.removeAttribute('disabled');
    const all = lines();
    q('preview').textContent = [...all.slice(0, PREVIEW_LINES), ...(all.length > PREVIEW_LINES ? ['…'] : [])].join('\n');
  }

  q('what').addEventListener('change', refresh);
  q('separator').addEventListener('change', refresh);
  win.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-act]');
    if (!btn || btn.hasAttribute('disabled')) return;
    if (btn.dataset.act === 'go') {
      const fileName = q('name').value.trim() || csvFileName(instanceLabel, answer.fromMs, answer.toMs);
      download(fileName, `${lines().join('\r\n')}\r\n`, q('encoding').value === 'bom');
      toast(S('done', { name: fileName }), 'success');
    }
    win.close();
  });
  refresh();
  return win;
}
