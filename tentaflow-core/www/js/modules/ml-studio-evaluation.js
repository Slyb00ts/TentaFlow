// ===== File: ml-studio-evaluation.js - the "Ewaluacja" tab: did teaching the language model help? =====
//
// Before and after a training the model answers the part of the data that was kept away
// from it. The two errors stand side by side for every model of the project.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { mlProblem } from '/js/modules/ml-studio-problems.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';

const t = (key, vars) => I18n.t(`ml_studio.evaluation.${key}`, vars);
const format = (value, options) => new Intl.NumberFormat(uiLocale(), options).format(value);

/** What was measured on one model. `better` is the part by which its error went down. */
export function measured({ metricsJson }) {
  let metrics = {};
  try { metrics = JSON.parse(metricsJson) ?? {}; } catch (_) { /* Nothing was measured. */ }
  const loss = (value) => (Number.isFinite(value) ? value : null);
  const [before, after] = [loss(metrics.base_eval_loss), loss(metrics.eval_loss)];
  return { before, after, better: before > 0 && after !== null ? (before - after) / before : null };
}

function verdict({ after, better }) {
  if (after === null) return ['', 'not_measured'];
  if (better === null) return ['', 'no_base'];
  // Below one percent the numbers on the screen look the same.
  if (Math.abs(better) < 0.01) return ['', 'same'];
  return better > 0 ? ['ok', 'better'] : ['warn', 'worse'];
}

function row(model) {
  const result = measured(model);
  const [tone, key] = verdict(result);
  const loss = (value) => (value === null ? '-' : format(value, { maximumSignificantDigits: 3 }));
  const label = t(key, { percent: format(Math.abs(result.better ?? 0), { style: 'percent' }) });
  return {
    model: model.name,
    before: loss(result.before),
    after: loss(result.after),
    verdict: `<tf-chip ${tone ? `status="${tone}"` : ''} label="${escapeAttr(label)}"></tf-chip>`,
  };
}

export async function renderEvaluationTab(panel, projectId) {
  // A tab opened later replaces the content, and with it this element.
  const host = document.createElement('div');
  host.innerHTML = '<div class="ml-studio-loading"><tf-spinner></tf-spinner></div>';
  panel.replaceChildren(host);
  let models;
  try {
    ({ models } = await ApiBinary.one('mlStudioModelsListRequest', { projectId }));
  } catch (err) {
    host.innerHTML = `<tf-alert tone="danger" message="${escapeAttr(mlProblem(err))}"></tf-alert>`;
    return;
  }
  if (!models.length) {
    host.innerHTML = `<tf-empty-state icon="check-circle" title="${escapeAttr(t('empty'))}" message="${escapeAttr(t('empty_hint'))}"></tf-empty-state>`;
    return;
  }
  host.innerHTML = `
    <p class="ml-studio-section-sub">${escapeHtml(t('lead'))}</p>
    <tf-table>
      <tf-column key="model" label="${escapeAttr(t('col_model'))}" fill></tf-column>
      <tf-column key="before" label="${escapeAttr(t('col_before'))}" renderer="num"></tf-column>
      <tf-column key="after" label="${escapeAttr(t('col_after'))}" renderer="num"></tf-column>
      <tf-column key="verdict" label="${escapeAttr(t('col_verdict'))}" renderer="html"></tf-column>
    </tf-table>`;
  host.querySelector('tf-table').rows = models.map(row);
}
