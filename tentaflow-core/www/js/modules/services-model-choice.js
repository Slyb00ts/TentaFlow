// ===== File: modules/services-model-choice.js - the model in the service edit window =====
//
// One row with the model the service runs. "Change" opens the models of the
// engine and the search on HuggingFace. A model counts as chosen only when a
// person picked another one, so a save of anything else leaves it alone.

import { I18n } from '/js/i18n.js';

const tk = (key) => I18n.t(`services_edit.${key}`);
const escapeHtml = (s) => String(s ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');
const SEARCH_DELAY_MS = 300;

/** The model the service runs, from its list row: one of the engine's own or a repository. */
function currentOf(svc, presets) {
  const model = svc.models?.[0];
  const preset = presets.find((p) => p.id === model?.modelName || p.repo === model?.modelName) ?? null;
  return { preset, repo: preset?.repo ?? model?.modelName ?? '', name: preset?.displayName ?? model?.displayName ?? model?.modelName ?? '' };
}

/** '' for a service that has no model at all. */
export function renderModelChoice(svc, presets) {
  const current = currentOf(svc, presets);
  if (!current.name && !presets.length) return '';
  const own = Boolean(current.repo) && !current.preset;
  const card = (p) => `
    <button type="button" class="preset-card${p === current.preset ? ' selected' : ''}" data-preset-id="${escapeHtml(p.id)}">
      <span class="preset-radio"></span>
      <span class="preset-info">
        <span class="preset-name">${escapeHtml(p.displayName)} ${p.recommended ? `<span class="preset-rec">${escapeHtml(tk('recommended_pill'))}</span>` : ''}</span>
        <span class="preset-meta">${escapeHtml([p.repo, p.quantization].filter(Boolean).join(' · '))}</span>
      </span>
    </button>`;
  return `
    <div class="body-section" data-model>
      <div class="body-section-title">${escapeHtml(tk('model'))}</div>
      <div class="model-now">
        <span data-model-name>${escapeHtml(current.name || tk('model_unknown'))}</span>
        <tf-button variant="ghost" size="sm" data-model-change>${escapeHtml(tk('model_change'))}</tf-button>
      </div>
      <div class="model-choice" data-model-choice hidden>
        ${presets.map(card).join('')}
        <div class="form-row">
          <label for="svc-model-repo">${escapeHtml(tk('hf_repo_label'))}</label>
          <input class="tf-input" id="svc-model-repo" data-model-repo placeholder="${escapeHtml(tk('hf_search_placeholder'))}" value="${own ? escapeHtml(current.repo) : ''}" autocomplete="off">
          <div class="hf-results" data-hf-results></div>
        </div>
      </div>
    </div>`;
}

const thousands = (n) => (n >= 1_000_000 ? `${(n / 1_000_000).toFixed(1)}M` : n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n));

async function search(box, query, pick) {
  box.textContent = I18n.t('common.loading');
  try {
    const answer = await fetch(`https://huggingface.co/api/models?search=${encodeURIComponent(query)}&limit=15&sort=downloads&direction=-1`);
    if (!answer.ok) throw new Error(`HTTP ${answer.status}`);
    const found = (await answer.json()).map((m) => {
      const item = document.createElement('button');
      item.type = 'button';
      item.className = 'hf-item';
      const name = document.createElement('span');
      name.textContent = m.id;
      const about = document.createElement('small');
      about.textContent = [m.downloads && `↓ ${thousands(m.downloads)}`, m.likes && `♥ ${m.likes}`, m.lastModified?.slice(0, 10)].filter(Boolean).join(' · ');
      item.append(name, about);
      item.addEventListener('click', () => pick(m.id));
      return item;
    });
    if (found.length) box.replaceChildren(...found);
    else box.textContent = tk('hf_no_results');
  } catch (e) {
    console.warn('[services] HuggingFace search', e);
    box.textContent = tk('hf_failed');
  }
}

/**
 * Brings the section to life. `onPick` is called after every choice. The answer tells what was
 * chosen (`chosen()`, empty when it is still the model the service runs) and which repository
 * the window is about (`repo()`).
 */
export function bindModelChoice(root, svc, presets, onPick) {
  const current = currentOf(svc, presets);
  const section = root.querySelector('[data-model]');
  let picked = null;
  if (section) {
    const at = (selector) => section.querySelector(selector);
    const [name, choice, input, results] = ['[data-model-name]', '[data-model-choice]', '[data-model-repo]', '[data-hf-results]'].map(at);
    const pick = (preset, repo) => {
      const same = preset ? preset === current.preset : !repo || (repo === current.repo && !current.preset);
      picked = same ? null : { preset, repo };
      const now = picked ? preset ?? null : current.preset;
      for (const card of section.querySelectorAll('.preset-card')) card.classList.toggle('selected', card.dataset.presetId === now?.id);
      name.textContent = (picked ? preset?.displayName ?? repo : current.name) || tk('model_unknown');
      onPick();
    };
    at('[data-model-change]').addEventListener('click', () => { choice.hidden = !choice.hidden; });
    for (const card of section.querySelectorAll('.preset-card')) {
      card.addEventListener('click', () => {
        input.value = '';
        results.replaceChildren();
        pick(presets.find((p) => p.id === card.dataset.presetId));
      });
    }
    let timer = null;
    input.addEventListener('input', () => {
      clearTimeout(timer);
      const text = input.value.trim();
      // Without an owner it is still the beginning of a search, not a repository.
      pick(null, text.includes('/') ? text : '');
      if (text.length < 2) results.replaceChildren();
      else timer = setTimeout(() => search(results, text, (id) => { input.value = id; results.replaceChildren(); pick(null, id); }), SEARCH_DELAY_MS);
    });
  }
  return {
    chosen: () => ({ modelPresetId: picked?.preset?.id ?? null, modelRepo: picked?.repo ?? null }),
    repo: () => (picked ? picked.preset?.repo ?? picked.repo : current.repo),
  };
}
