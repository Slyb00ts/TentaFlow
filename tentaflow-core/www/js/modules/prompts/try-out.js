// ===== File: modules/prompts/try-out.js - one text through two versions of a prompt, or through two models =====
//
// Each side is a plain question to a model, sent the way Chat sends one: the same data
// protection decides about it and Events records it. Nothing typed here and nothing the
// models answer is kept by this screen.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml } from '/js/utils.js';
import { fieldNames, fillFields } from '/js/lib/prompt-fields.js';
import { renderMarkdown } from '/js/lib/md-lite.js';
import { protectionStop } from '/js/lib/protection-stop.js';
import { isStreamFault } from '/js/lib/stream-fault.js';
import { refreshOptions } from '/js/modules/flows-builder/references.js';
import { DRAFT, T, optionsHtml, showProblem, versionOptions } from './common.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-textarea.js';

const SIDES = [0, 1];

/** What a try starts with: the version before the last change beside the text as it is now. */
export function newTry({ versions, edited }) {
  const now = edited ? DRAFT : versions[0].id;
  const before = edited ? versions[0].id : (versions[1] ?? versions[0]).id;
  return { input: '', values: {}, versions: [before, now], models: ['', ''], results: [null, null], stops: [null, null], texts: [] };
}

/** Ends the questions still on their way; their answers no longer reach the screen. */
export function stopTry(attempt) {
  attempt.stops.forEach((stop) => stop?.());
  attempt.stops = [null, null];
  attempt.results = attempt.results.map((result) => (result?.running ? null : result));
}

function resultHtml(result, mayReadEvents) {
  if (!result) return `<p class="prm-hint">${escapeHtml(T('try_empty'))}</p>`;
  const waiting = result.running ? `<div class="prm-busy"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('try_running'))}</div>` : '';
  const events = !result.running && result.runId && mayReadEvents
    ? `<tf-button variant="ghost" size="sm" icon="clock-glance" data-run="${escapeAttr(result.runId)}">${escapeHtml(T('try_open_events'))}</tf-button>` : '';
  const took = result.running || result.failure ? '' : `<span class="prm-hint">${escapeHtml(T('try_took', { seconds: result.seconds }))}</span>`;
  const body = result.failure
    ? `<tf-alert tone="danger" live message="${escapeAttr(result.failure)}"></tf-alert>`
    : `<div class="chat-msg__txt prm-answer">${renderMarkdown(result.text, { streaming: result.running })}</div>`;
  return `${body}${waiting}<div class="prm-result-foot">${took}${events}</div>`;
}

/**
 * Draws the try into `host`. `page` holds `versions`, `edited` and `attempt` (see `newTry`);
 * `textOf(id)` resolves with the text of a version or of the draft.
 */
export async function drawTry(host, page, { textOf, mayReadEvents }) {
  const { attempt } = page;
  const options = versionOptions(page.versions, page.edited);
  host.innerHTML = `
    <section class="card prm-card">
      <tf-textarea id="prm-input" rows="4" maxlength="100000" label="${escapeAttr(T('try_input'))}" placeholder="${escapeAttr(T('try_input_placeholder'))}" value="${escapeAttr(attempt.input)}"></tf-textarea>
      <div id="prm-values" class="prm-values"></div>
      <div class="prm-run">
        <span class="prm-hint">${escapeHtml(T('try_protection'))}</span>
        <tf-button variant="primary" icon="play" id="prm-run">${escapeHtml(T('try_run'))}</tf-button>
      </div>
    </section>
    <div class="prm-sides">${SIDES.map((side) => `
      <section class="card prm-card">
        <tf-select data-version="${side}" label="${escapeAttr(T('try_version'))}" value="${escapeAttr(attempt.versions[side])}">${optionsHtml(options, attempt.versions[side])}</tf-select>
        <tf-select data-model="${side}" label="${escapeAttr(T('try_model'))}"></tf-select>
        <div class="prm-result" data-result="${side}" aria-live="polite">${resultHtml(attempt.results[side], mayReadEvents)}</div>
      </section>`).join('')}
    </div>`;

  // Looked up anew each time: the answers go on arriving while other parts of the page are open.
  const drawResult = (side) => {
    const box = document.querySelector(`.prm-result[data-result="${side}"]`);
    if (box) box.innerHTML = resultHtml(attempt.results[side], mayReadEvents);
  };

  const drawFields = async () => {
    try {
      attempt.texts = await Promise.all(attempt.versions.map(async (id) => (await textOf(id)).content));
    } catch (err) {
      showProblem(err);
      return;
    }
    const box = host.querySelector('#prm-values');
    if (!box) return;
    const names = [...new Set(attempt.texts.flatMap(fieldNames))];
    box.innerHTML = names.map((name) => `<tf-input data-value="${escapeAttr(name)}" label="${escapeAttr(name)}" value="${escapeAttr(attempt.values[name] ?? '')}"></tf-input>`).join('');
  };

  const run = async (side) => {
    const text = attempt.texts[side];
    const result = { running: true, text: '', failure: '', runId: null };
    attempt.results[side] = result;
    drawResult(side);
    const started = performance.now();
    const current = () => attempt.results[side] === result;
    const finish = (failure = '') => {
      if (!current() || !result.running) return;
      attempt.stops[side]?.();
      attempt.stops[side] = null;
      Object.assign(result, {
        running: false,
        failure: failure || (result.text.trim() ? '' : T('try_no_answer')),
        seconds: Math.max(1, Math.round((performance.now() - started) / 1000)),
      });
      drawResult(side);
      if (SIDES.every((one) => !attempt.results[one]?.running)) byId('prm-run')?.removeAttribute('disabled');
    };
    try {
      const stop = await ApiBinary.subscribe('chatStreamRequest', {
        modelId: attempt.models[side],
        systemPrompt: fillFields(text, attempt.values),
        userMessage: attempt.input,
      }, {
        onChunk: (body) => {
          if (!current() || !result.running) return;
          result.runId ??= body.runId;
          if (!body.delta) return;
          if (isStreamFault(body.delta)) {
            finish(protectionStop(body.delta) || T('try_failed'));
            return;
          }
          result.text += body.delta;
          drawResult(side);
        },
        onEnd: (end) => {
          // The whole text comes with the end as well, for when chunks were lost.
          if (current() && !result.text && end.text) result.text = end.text;
          finish(end._variant === 'StreamBody.Closed' ? T('try_lost') : '');
        },
        onError: (error) => finish(protectionStop(error.message ?? '') || T('try_failed')),
      });
      if (current() && result.running) attempt.stops[side] = stop;
      else stop();
    } catch {
      finish(T('try_lost'));
    }
  };

  host.addEventListener('input', ({ target }) => {
    const field = target.closest('tf-input, tf-textarea');
    if (field?.id === 'prm-input') attempt.input = field.value;
    else if (field?.dataset.value) attempt.values[field.dataset.value] = field.value;
    field?.removeAttribute('error');
  });
  host.addEventListener('change', ({ target }) => {
    const picker = target.closest('tf-select');
    if (picker?.dataset.version) {
      attempt.versions[Number(picker.dataset.version)] = picker.value;
      drawFields();
    } else if (picker?.dataset.model) attempt.models[Number(picker.dataset.model)] = picker.value;
  });
  host.addEventListener('click', ({ target }) => {
    const opened = target.closest('[data-run]');
    if (opened) Router.navigate('events', { run: opened.dataset.run });
  });
  byId('prm-run').addEventListener('click', () => {
    const wrong = [...host.querySelectorAll('#prm-input, [data-value]')].filter((field) => !field.value.trim());
    wrong.forEach((field) => field.setAttribute('error', T(field.dataset.value ? 'try_value_missing' : 'try_input_missing')));
    if (wrong.length) {
      wrong[0].focus();
      return;
    }
    const without = [...host.querySelectorAll('[data-model]')].find((picker) => !picker.value);
    if (without) {
      without.focus();
      return;
    }
    byId('prm-run').setAttribute('disabled', '');
    SIDES.forEach(run);
  });
  if (attempt.results.some((result) => result?.running)) byId('prm-run').setAttribute('disabled', '');

  drawFields();
  const pickers = [...host.querySelectorAll('[data-model]')];
  let models = [];
  try {
    models = (await refreshOptions('models', 'llm')).filter((model) => !model.inactive);
  } catch { /* An empty list says it below. */ }
  pickers.forEach((picker, side) => {
    if (!picker.isConnected) return;
    if (!models.some((model) => model.value === attempt.models[side])) attempt.models[side] = models[0]?.value ?? '';
    picker.setOptions(models, attempt.models[side]);
    if (!models.length) picker.setAttribute('hint', T('try_no_models'));
  });
}
