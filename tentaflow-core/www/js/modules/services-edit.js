// =============================================================================
// File: modules/services-edit.js - Edit Service modal (CBOR binary)
// Otwierany przyciskiem ✏️ w wierszu Services. Zmiany wysyłane przez
// ApiBinary.action('serviceConfigUpdateRequest', ...). VRAM hint pollowany co 2s
// (ApiBinary.action('serviceVramHintRequest', {gpu_index: 0})) - pasek
// pokazuje co już zajmuje GPU + podpowiada gpu_memory_utilization
// uwzględniając desktop reserve.
//
// The window shows the model (services-model-choice.js) and the limits
// (services-limits.js); what only a technician needs is under "Szczegóły
// techniczne". Styles: css/services-edit.css.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import * as ManifestStore from '/js/modules/catalog/manifest-store.js';
import { engineName, methodName, serviceName } from '/js/modules/catalog/deploy-labels.js';
import { limitRefusal, limitsAfterSave, limitsOf, readLimits, renderLimits, showLimitProblems } from '/js/modules/services-limits.js';
import { bindModelChoice, renderModelChoice } from '/js/modules/services-model-choice.js';
import '/js/components/tf-disclosure.js';

// True when the engine is served by CUDA vLLM (manifest backend="vllm", not the
// Metal variant) - single source of truth shared with the deploy wizard and the
// Rust `Engine::is_cuda_vllm`, replacing the old `engineId === 'vllm'` literal so
// every vLLM-backed engine (embed / rerank / VL) also gets the VRAM calculator.
function engineUsesCudaVllm(engineId) {
  return ManifestStore.byId(engineId)?.engine?.backend === 'vllm'
    && !String(engineId || '').endsWith('-metal');
}

let currentModalEl = null;
let vramPollHandle = null;
let recommendDebounceHandle = null;
// The model choice of the open window.
let modelChoice = null;

// Escape closes this modal. Listened for in the capture phase on window so it
// runs before the document-level TfWindow handlers and stops there: a window the
// services screen itself lives in must not close along with the modal. A modal
// TfWindow opened from here (the save confirmation) sits on top and owns Escape.
function onModalKeyDown(e) {
  if (e.key !== 'Escape' || !currentModalEl) return;
  if (document.querySelector('tf-window[modal]')) return;
  e.preventDefault();
  e.stopImmediatePropagation();
  closeModal();
}

function showModal(overlay) {
  document.body.appendChild(overlay);
  currentModalEl = overlay;
  window.addEventListener('keydown', onModalKeyDown, true);
}

export async function openEditModal(svc, opts = {}) {
  closeModal();
  // External cloud providers don't expose a model/VRAM config - editing them
  // means picking which of the provider's live models become available.
  if ((svc.deployMethod || '') === 'external') {
    return openExternalModelPicker(svc, opts);
  }
  const onSaved = opts.onSaved || (() => {});
  const engineId = opts.engineId || svc.engineId;
  // Load the manifest (idempotent) so the vLLM-backed check below sees the
  // `backend` field for embed/rerank/VL engines, not just literal "vllm".
  await ManifestStore.init();
  const isVllm = engineUsesCudaVllm(engineId);

  // The models the engine itself declares.
  let presets = [];
  try {
    const res = await ApiBinary.action('serviceEnginePresetsRequest', { engineId });
    presets = (res && res.presets) || [];
  } catch (_e) {
    presets = [];
  }

  const overlay = document.createElement('div');
  overlay.className = 'modal-overlay';
  overlay.innerHTML = renderShell(svc, isVllm, presets);
  showModal(overlay);

  // Close handlers
  overlay.querySelector('[data-close]').addEventListener('click', closeModal);
  overlay.querySelector('[data-cancel]').addEventListener('click', closeModal);
  overlay.addEventListener('click', (e) => {
    if (e.target === overlay) closeModal();
  });

  modelChoice = bindModelChoice(overlay, svc, presets, () => {
    // Whether another model fits is said in the details, so they open with it.
    if (isVllm && Object.values(modelChoice.chosen()).some(Boolean)) overlay.querySelector('[data-details]').open = true;
    scheduleRecommendRefresh(overlay, svc, engineId);
  });

  // GPU memory slider - debounced VRAM recommendation refresh.
  const slider = overlay.querySelector('[data-mu-slider]');
  const sliderVal = overlay.querySelector('[data-mu-value]');
  if (slider) {
    slider.addEventListener('input', () => {
      sliderVal.textContent = parseFloat(slider.value).toFixed(2);
      scheduleRecommendRefresh(overlay, svc, engineId);
    });
  }
  // Inputy max_model_len / max_num_seqs / KV dtype / preset zmieniają model
  // lub config - recompute estimate.
  ['data-max-model-len', 'data-max-num-seqs', 'data-max-batched', 'data-kv-dtype'].forEach((sel) => {
    const el = overlay.querySelector(`[${sel}]`);
    if (el) el.addEventListener('change', () => scheduleRecommendRefresh(overlay, svc, engineId));
  });

  const working = ['starting', 'running', 'degraded'].includes((svc.status || '').toLowerCase());
  const limits = limitsOf(svc);
  const baseline = collectPayload(overlay);

  /** What was changed, as the request carries it, and whether it needs the service to start again. */
  const plan = () => {
    const now = collectPayload(overlay);
    const changed = Object.fromEntries(Object.entries(now).filter(([key, value]) => value !== baseline[key]));
    const { delta, problems } = readLimits(overlay, limits);
    const later = Object.keys({ ...changed, ...delta }).some((key) => key !== 'maxConcurrent' && key !== 'timeoutMs');
    const restart = later && overlay.querySelector('[data-restart-after-save]').checked;
    return { changes: { ...UNCHANGED, ...changed, ...delta }, any: Object.keys({ ...changed, ...delta }).length > 0, later, restart, problems };
  };

  const note = overlay.querySelector('[data-save-note]');
  const tellRestart = () => {
    const { later, restart } = plan();
    note.textContent = !later ? '' : I18n.t(`services_edit.${working && restart ? 'restart_note' : 'next_start_note'}`);
  };
  for (const kind of ['input', 'change', 'click']) overlay.addEventListener(kind, tellRestart);
  overlay.querySelectorAll('[data-limit]').forEach((input) => input.addEventListener('input', () => showLimitProblems(overlay, {})));

  const saveBtn = overlay.querySelector('[data-save]');
  const refuse = (error, message) => {
    const refusal = limitRefusal(error, limits);
    if (refusal?.field) showLimitProblems(overlay, { [refusal.field]: refusal.message })?.focus();
    else showInlineError(overlay, refusal?.message ?? message);
    saveBtn.removeAttribute('disabled');
    saveBtn.textContent = I18n.t('services_edit.save');
  };
  saveBtn.addEventListener('click', async () => {
    const { changes, any, restart, problems } = plan();
    const first = showLimitProblems(overlay, problems);
    if (first) {
      first.focus();
      return;
    }
    if (!any) {
      closeModal();
      return;
    }
    saveBtn.setAttribute('disabled', '');
    saveBtn.textContent = I18n.t('services_edit.saving');
    try {
      const payload = { serviceId: svc.id, nodeId: opts.nodeId || undefined, ...changes, restartAfterSave: restart };
      // Save-and-restart on a remote owner answers after the runtime stopped,
      // which the server allows 60 s for.
      const res = await ApiBinary.action('serviceConfigUpdateRequest', payload, { timeoutMs: 75000 });
      if (res && res.success === false && res.error) {
        refuse({ code: 'bad_request', message: res.error }, res.error);
        return;
      }
      // The row the window was opened from keeps the saved limits until the list refreshes.
      Object.assign(svc, limitsAfterSave(limits, changes));
      closeModal();
      onSaved();
    } catch (e) {
      refuse(e, e.message || String(e));
    }
  });

  // VRAM hint live poll (2s) - pasek "co używa GPU teraz"
  startVramPoll(overlay, svc.id);
  // Pierwszy estimate VRAM (HF config.json + estimate_vllm_vram).
  if (isVllm) scheduleRecommendRefresh(overlay, svc, engineId);
}

// External provider model picker: lists the provider's live models with a
// checkbox per model (pre-checked = already added to model_registry). "Add to
// models" persists the selection so chosen models appear in Modele dostępne.
async function openExternalModelPicker(svc, opts = {}) {
  const onSaved = opts.onSaved || (() => {});
  const nodeId = opts.nodeId || svc.nodeId || undefined;

  const overlay = document.createElement('div');
  overlay.className = 'modal-overlay';
  overlay.innerHTML = `
    <div class="modal-shell">
      <div class="modal-head">
        <h2>${escapeHtml(serviceName(svc))} - ${escapeHtml(I18n.t('external.select_models'))}</h2>
        <button class="modal-x" data-close aria-label="${escapeAttr(I18n.t('services_edit.close'))}">×</button>
      </div>
      <div class="modal-body">
        <p class="form-hint">${escapeHtml(I18n.t('external.select_models_hint'))}</p>
        <div data-status class="form-hint">${escapeHtml(I18n.t('external.loading_models'))}</div>
        <div data-model-list class="external-model-list"></div>
      </div>
      <div class="modal-foot" style="display:flex;gap:8px;align-items:center;">
        <tf-button variant="secondary" icon="refresh" data-refresh>${escapeHtml(I18n.t('external.refresh_models'))}</tf-button>
        <span style="flex:1"></span>
        <tf-button variant="ghost" data-cancel>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
        <tf-button variant="primary" icon="check" data-save>${escapeHtml(I18n.t('external.add_to_models'))}</tf-button>
      </div>
    </div>`;
  showModal(overlay);

  overlay.querySelector('[data-close]').addEventListener('click', closeModal);
  overlay.querySelector('[data-cancel]').addEventListener('click', closeModal);
  overlay.addEventListener('click', (e) => {
    if (e.target === overlay) closeModal();
  });

  const listEl = overlay.querySelector('[data-model-list]');
  const statusEl = overlay.querySelector('[data-status]');

  async function load() {
    statusEl.style.display = '';
    statusEl.textContent = I18n.t('external.loading_models');
    listEl.innerHTML = '';
    try {
      const res = await ApiBinary.action('serviceModelCatalogRequest', { serviceId: svc.id, nodeId });
      if (res && res.error) {
        statusEl.textContent = I18n.t('external.load_failed', { error: res.error });
        return;
      }
      const models = (res && res.models) || [];
      if (models.length === 0) {
        statusEl.textContent = I18n.t('external.no_models');
        return;
      }
      statusEl.style.display = 'none';
      // Catalog entries carry no pricing fields, so pull any stored pricing for
      // this org and prefill the inputs for models that already have prices.
      const pricingByModel = new Map();
      try {
        const pr = await ApiBinary.one('modelMetricsPricingGet');
        (Array.isArray(pr?.rows) ? pr.rows : []).forEach((r) => {
          if (r && r.modelId) pricingByModel.set(r.modelId, r);
        });
      } catch (_) {
        // Pricing prefill is best-effort; empty means "no change" on save.
      }
      listEl.innerHTML = models.map((m) => {
        const id = m.id || '';
        const ctxLen = m.contextLength;
        const ctxTxt = ctxLen ? ` · ${ctxLen}` : '';
        const name = m.displayName || id;
        // Prefill from stored pricing (keyed by model id); empty stays empty.
        const stored = pricingByModel.get(id);
        const pv = (field) => {
          const v = stored ? stored[field] : undefined;
          return v === undefined || v === null ? '' : String(v);
        };
        const priceCell = (field, label, value) => `
          <tf-input class="external-price-in" type="number" min="0" step="0.0001"
            data-price-model="${escapeAttr(id)}" data-price-field="${escapeAttr(field)}"
            label="${escapeAttr(label)}" value="${escapeAttr(value)}"></tf-input>`;
        return `
          <div class="external-model-row" data-model-row style="display:flex;flex-direction:column;gap:6px;padding:8px 0;border-bottom:1px solid var(--border-subtle,#2a2a2a);">
            <label style="display:flex;align-items:center;gap:10px;">
              <tf-checkbox ${m.selected ? 'checked' : ''} data-model-id="${escapeAttr(id)}"></tf-checkbox>
              <span style="flex:1">${escapeHtml(name)}${escapeHtml(ctxTxt)}</span>
              <tf-chip>${escapeHtml(m.modality || 'chat')}</tf-chip>
            </label>
            <div class="external-model-pricing" style="display:grid;grid-template-columns:repeat(4,1fr);gap:6px;">
              ${priceCell('promptPer1k', I18n.t('analytics.col_price_prompt'), pv('promptPer1k'))}
              ${priceCell('completionPer1k', I18n.t('analytics.col_price_completion'), pv('completionPer1k'))}
              ${priceCell('audioPerMin', I18n.t('analytics.col_price_audio'), pv('audioPerMin'))}
              ${priceCell('imageEach', I18n.t('analytics.col_price_image'), pv('imageEach'))}
            </div>
          </div>`;
      }).join('');
      const pricingHint = document.createElement('p');
      pricingHint.className = 'form-hint';
      pricingHint.textContent = I18n.t('external.pricing_hint');
      listEl.prepend(pricingHint);
    } catch (e) {
      statusEl.style.display = '';
      statusEl.textContent = I18n.t('external.load_failed', { error: e.message || String(e) });
    }
  }

  overlay.querySelector('[data-refresh]').addEventListener('click', load);
  overlay.querySelector('[data-save]').addEventListener('click', async () => {
    const saveBtn = overlay.querySelector('[data-save]');
    saveBtn.setAttribute('disabled', '');
    const ids = Array.from(listEl.querySelectorAll('tf-checkbox'))
      .filter((c) => c.checked)
      .map((c) => c.getAttribute('data-model-id'))
      .filter(Boolean);

    // Per-model pricing: one entry per model where the user typed any of the
    // four fields. Empty fields stay null (None); negatives abort the save.
    const idSet = new Set(ids);
    const pricingByModel = new Map();
    let pricingInvalid = false;
    listEl.querySelectorAll('tf-input[data-price-model]').forEach((el) => {
      const modelId = el.getAttribute('data-price-model');
      if (!idSet.has(modelId)) return;
      const raw = String(el.value ?? '').trim();
      if (raw === '') return;
      const n = Number(raw);
      if (!Number.isFinite(n) || n < 0) { pricingInvalid = true; return; }
      const entry = pricingByModel.get(modelId) || { modelId };
      entry[el.getAttribute('data-price-field')] = n;
      pricingByModel.set(modelId, entry);
    });
    if (pricingInvalid) {
      statusEl.style.display = '';
      statusEl.textContent = I18n.t('external.pricing_invalid');
      saveBtn.removeAttribute('disabled');
      return;
    }
    const pricing = Array.from(pricingByModel.values());

    try {
      const res = await ApiBinary.action('serviceModelSelectionRequest', {
        serviceId: svc.id,
        nodeId,
        selectedModelIds: ids,
        pricing,
      });
      if (res && res.success === false) {
        statusEl.style.display = '';
        statusEl.textContent = I18n.t('external.save_failed', { error: res.error || '' });
        saveBtn.removeAttribute('disabled');
        return;
      }
      closeModal();
      onSaved();
    } catch (e) {
      statusEl.style.display = '';
      statusEl.textContent = I18n.t('external.save_failed', { error: e.message || String(e) });
      saveBtn.removeAttribute('disabled');
    }
  });

  await load();
}

function closeModal() {
  if (vramPollHandle) {
    clearInterval(vramPollHandle);
    vramPollHandle = null;
  }
  if (recommendDebounceHandle) {
    clearTimeout(recommendDebounceHandle);
    recommendDebounceHandle = null;
  }
  if (currentModalEl) {
    currentModalEl.remove();
    currentModalEl = null;
  }
  window.removeEventListener('keydown', onModalKeyDown, true);
}

// Debounced refresh kalkulatora VRAM. Po zmianie modelu / ctx / utilization
// czekamy 250ms zeby uniknąć spam HF API i auto-fit calls. Backend
// `DeployVllmRecommendRequest` fetchuje config.json modelu z HF (cache po
// stronie reqwest) i odpala `estimate_vllm_vram` - to ten SAM kalkulator
// którego używa wizard krok Advanced. KPI grid + segmentowy pasek w VRAM
// card są renderowane z `vram_estimate` (model_weights_gb/kv_cache_gb/
// activations_gb/per_gpu_gb/fits_per_gpu/warnings).
function scheduleRecommendRefresh(overlay, svc, engineId) {
  if (!engineUsesCudaVllm(engineId)) return;
  if (recommendDebounceHandle) clearTimeout(recommendDebounceHandle);
  recommendDebounceHandle = setTimeout(() => {
    fetchRecommendation(overlay, svc).catch((e) => {
      console.warn('VRAM recommend:', e);
    });
  }, 250);
}

async function fetchRecommendation(overlay, _svc) {
  const card = overlay.querySelector('[data-vram-card]');
  if (!card) return;

  const modelRepo = modelChoice.repo();
  if (!modelRepo) {
    card.innerHTML = `<div style="font-size:11px;color:var(--text-3);">${escapeHtml(I18n.t('services_edit.vram.no_model'))}</div>`;
    return;
  }

  const muSlider = overlay.querySelector('[data-mu-slider]');
  const maxModelLen = overlay.querySelector('[data-max-model-len]');
  const maxNumSeqs = overlay.querySelector('[data-max-num-seqs]');
  const kvDtype = overlay.querySelector('[data-kv-dtype]');

  // Pobierz aktualne GPU specs (z VRAM hint snapshot - zostaje cached).
  let gpus = [];
  try {
    const res = await ApiBinary.action('serviceVramHintRequest', { gpuIndex: 0 });
    if (res && Array.isArray(res.gpus)) {
      gpus = res.gpus.map((g) => ({
        index: g.gpuIndex,
        memory_gb: (g.totalMib || 0) / 1024,
        name: g.gpuName || '',
      }));
    }
  } catch (_e) {}
  if (gpus.length === 0) {
    card.innerHTML = `<div style="font-size:11px;color:var(--text-3);">${escapeHtml(I18n.t('services_edit.vram.no_gpu'))}</div>`;
    return;
  }

  card.innerHTML = `<div style="font-size:11px;color:var(--text-3);">${escapeHtml(I18n.t('services_edit.vram.loading'))}</div>`;

  const reqPayload = {
    model: modelRepo,
    gpus,
    gpuMemoryUtilization: muSlider ? parseFloat(muSlider.value) : 0.9,
    maxModelLen: maxModelLen?.value ? parseInt(maxModelLen.value, 10) : null,
    maxNumSeqs: maxNumSeqs?.value ? parseInt(maxNumSeqs.value, 10) : null,
    kvCacheDtype: kvDtype?.value || null,
    quantizationOverride: null,
    hfToken: null,
    tensorParallel: null,
    pipelineParallel: null,
    lockMaxModelLen: false,
    lockMaxNumSeqs: false,
    lockTensorParallel: false,
  };

  let resp;
  try {
    resp = await ApiBinary.action('deployVllmRecommendRequest', reqPayload);
  } catch (e) {
    card.innerHTML = `<div style="font-size:11px;color:var(--danger);">HF: ${escapeHtml(e.message || String(e))}</div>`;
    return;
  }
  renderRecommendation(card, resp);
}

function renderRecommendation(card, r) {
  const v = r.vramEstimate || {};
  const spec = r.modelSpec || {};
  const totalGb = v.perGpuGb && r.applied?.tensorParallel
    ? (v.perGpuGb * r.applied.tensorParallel)
    : v.totalGb || 0;
  const fitsPct = totalGb > 0 ? Math.min(200, Math.round((v.totalGb / totalGb) * 100)) : 0;
  const fits = v.fitsPerGpu !== false;
  const tk = (k) => I18n.t(`services_edit.vram.${k}`);

  const pillCls = fits ? 'ok' : 'danger';
  const pillTxt = fits
    ? (I18n.t('services_edit.vram.pill_fits'))
    : (I18n.t('services_edit.vram.pill_oom'));

  const weightsGb = (v.modelWeightsGb || 0).toFixed(1);
  const kvGb = (v.kvCacheGb || 0).toFixed(1);
  const actGb = (v.activationsGb || 0).toFixed(1);
  const perGpuGb = (v.perGpuGb || 0).toFixed(1);
  const totalUsed = (v.totalGb || 0).toFixed(1);

  const warningsHtml = (v.warnings || []).map((w) => `<li>${escapeHtml(w)}</li>`).join('');

  card.innerHTML = `
    <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;">
      <span style="font-size:11px;color:var(--text-3);text-transform:uppercase;letter-spacing:0.08em;font-weight:700;">
        ${escapeHtml(tk('calc_title'))}
      </span>
      <span style="font-size:11px;padding:3px 9px;border-radius:999px;font-weight:700;${
        fits
          ? 'background:rgba(34,197,94,0.14);color:var(--success);'
          : 'background:rgba(239,68,68,0.14);color:var(--danger);'
      }">${escapeHtml(pillTxt)}</span>
    </div>
    <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:8px;margin-bottom:10px;">
      ${kpiCell(tk('kpi_weights'), `${weightsGb} GB`, escapeHtml(spec.dtype || ''))}
      ${kpiCell(tk('kpi_kv'), `${kvGb} GB`, `ctx ${(r.applied?.maxModelLen || 0).toLocaleString(I18n.getLanguage())}`)}
      ${kpiCell(tk('kpi_activations'), `${actGb} GB`, '')}
      ${kpiCell(tk('kpi_per_gpu'), `${perGpuGb} GB`, `${r.applied?.tensorParallel || 1}× GPU`)}
      ${kpiCell(tk('kpi_total'), `${totalUsed} GB`, `${fitsPct}%`, fits ? 'success' : 'danger')}
    </div>
    ${warningsHtml ? `<ul style="font-size:11px;color:var(--warning);margin-left:18px;">${warningsHtml}</ul>` : ''}
  `;
}

function kpiCell(label, value, sub, cls) {
  const valueColor = cls === 'success' ? 'color:var(--success);' : (cls === 'danger' ? 'color:var(--danger);' : '');
  return `
    <div style="background:var(--bg-3);border:1px solid var(--border);border-radius:8px;padding:8px 10px;">
      <div style="font-size:9.5px;color:var(--text-3);text-transform:uppercase;letter-spacing:0.06em;font-weight:700;">${escapeHtml(label)}</div>
      <div style="font-size:14px;font-weight:800;font-family:'JetBrains Mono',monospace;${valueColor}">${escapeHtml(value)}</div>
      <div style="font-size:10px;color:var(--text-3);">${escapeHtml(sub || '')}</div>
    </div>`;
}

function startVramPoll(overlay, serviceId) {
  const tick = async () => {
    try {
      const res = await ApiBinary.action('serviceVramHintRequest', {
        gpuIndex: 0,
        excludeServiceId: serviceId,
      });
      renderVramSnapshot(overlay, res);
    } catch (_e) {
      // silent - overlay zostawia ostatni snapshot
    }
  };
  tick();
  vramPollHandle = setInterval(tick, 2000);
}

function renderVramSnapshot(overlay, res) {
  if (!res || !Array.isArray(res.gpus) || res.gpus.length === 0) {
    const wrap = overlay.querySelector('[data-vram-bar]');
    if (wrap) wrap.innerHTML = `<div style="font-size:11px;color:var(--text-3);">${escapeHtml(I18n.t('services_edit.vram.no_gpu'))}</div>`;
    return;
  }
  const gpu = res.gpus[0];
  const totalMib = gpu.totalMib || 1;
  const externalMib = (gpu.externalProcesses || []).reduce((acc, p) => acc + (p.usedMib || 0), 0);
  const externalPct = (externalMib / totalMib) * 100;

  const slider = overlay.querySelector('[data-mu-slider]');
  const utilVal = parseFloat(slider?.value || 0.9);
  const capMib = utilVal * totalMib;
  const capPct = (capMib / totalMib) * 100;
  const headroomMib = Math.max(0, totalMib - externalMib - capMib);
  const headroomPct = Math.max(0, 100 - externalPct - capPct);

  const procsHtml = (gpu.externalProcesses || [])
    .slice(0, 5)
    .map(
      (p) =>
        `<span class="name">${escapeHtml(p.processName || `pid ${p.pid}`)} (PID ${p.pid})</span><span class="mb">${(p.usedMib || 0).toLocaleString(I18n.getLanguage())} MiB</span>`
    )
    .join('');

  const free = (gpu.freeMib || 0).toLocaleString(I18n.getLanguage());
  const recommended = res.recommendedUtilization;
  const recommendHtml = recommended != null
    ? `<span style="color:var(--text-2);">${escapeHtml(I18n.t('services_edit.vram_recommended'))} <b style="color:var(--success);font-family:'JetBrains Mono',monospace;">${recommended.toFixed(2)}</b></span>`
    : '';

  const bar = overlay.querySelector('[data-vram-bar]');
  if (bar) {
    bar.innerHTML = `
      <div class="adv-extern-head">
        <span>${escapeHtml(I18n.t('services_edit.vram_external_used', { gpu: gpu.gpuName || '?', size: (totalMib / 1024).toFixed(1) }))}</span>
        <span class="extern-total">${externalMib.toLocaleString(I18n.getLanguage())} MiB · ${externalPct.toFixed(1)}%</span>
      </div>
      <div class="adv-extern-bar">
        ${(gpu.externalProcesses || []).map((p) => `<div class="ext-seg" title="${escapeHtml(p.processName)}: ${p.usedMib} MiB" style="width: ${((p.usedMib || 0) / totalMib * 100).toFixed(2)}%;"></div>`).join('')}
        <div class="cap-seg" style="width: ${capPct.toFixed(1)}%; background: rgba(99,102,241,0.4);"></div>
        <div class="deploy-room" style="width: ${headroomPct.toFixed(1)}%; background: rgba(34,197,94,0.18);"></div>
      </div>
      <div class="adv-extern-procs">${procsHtml}</div>
      <div class="extern-foot">
        <span>${escapeHtml(I18n.t('services_edit.vram_refresh_note'))}</span>
        <span style="color:var(--text-2);">${escapeHtml(I18n.t('services_edit.vram_free'))} <b style="color:var(--success);font-family:'JetBrains Mono',monospace;">${free} MiB</b> · ${recommendHtml}</span>
      </div>`;
  }
  updateVramFitBanner(overlay);
}

function updateVramFitBanner(overlay) {
  // Prosty banner: gdy slider value × total > free + external (wgl. fit
  // estymacji), ostrzegamy. Dokładny KV cache estimate wymaga manifest
  // schema - MVP pokazuje tylko czy raw cap mieści się w free.
  // TODO Krok 9: integracja z catalog VRAM calculator (recommend API).
}

const UNCHANGED = {
  modelRepo: null, modelPresetId: null, gpuMemoryUtilization: null, maxModelLen: null, maxNumSeqs: null,
  maxNumBatchedTokens: null, kvCacheDtype: null, chunkedPrefill: null, vllmArgsOverride: null, pinned: null, paused: null,
};

/** What the window holds apart from the limits. The row does not carry the settings of vLLM, so only a change of theirs is sent. */
function collectPayload(overlay) {
  const at = (selector) => overlay.querySelector(selector);
  const whole = (selector) => (at(selector)?.value ? parseInt(at(selector).value, 10) : null);
  return {
    ...modelChoice.chosen(),
    gpuMemoryUtilization: at('[data-mu-slider]') ? parseFloat(at('[data-mu-slider]').value) : null,
    maxModelLen: whole('[data-max-model-len]'),
    maxNumSeqs: whole('[data-max-num-seqs]'),
    maxNumBatchedTokens: whole('[data-max-batched]'),
    kvCacheDtype: at('[data-kv-dtype]')?.value || null,
    chunkedPrefill: at('[data-chunked-prefill]')?.checked ?? null,
  };
}

function showInlineError(overlay, msg) {
  let box = overlay.querySelector('[data-error]');
  if (!box) return;
  box.hidden = false;
  box.textContent = msg;
}

function escapeHtml(s) {
  return String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}
function escapeAttr(s) { return escapeHtml(s); }

function renderShell(svc, isVllm, presets) {
  const status = (svc.status || '').toLowerCase();
  const dotCls = status === 'running' ? 'ok' : (status === 'failed' ? '' : 'warn');
  const tk = (k) => I18n.t(`services_edit.${k}`);
  const fact = (key, value) => `<div class="row"><span class="key">${escapeHtml(tk(key))}</span><span class="val">${escapeHtml(value)}</span></div>`;

  return `
    <div class="modal-shell">
      <div class="modal-head">
        <div class="dot ${dotCls}"></div>
        <h3>${escapeHtml(tk('title'))}: ${escapeHtml(serviceName(svc))}</h3>
        <button class="btn ghost modal-close" data-close title="${escapeAttr(tk('close'))}" aria-label="${escapeAttr(tk('close'))}">×</button>
      </div>
      <div class="modal-body">
        <div class="save-error" data-error role="alert" hidden></div>
        ${renderModelChoice(svc, presets)}
        ${renderLimits(limitsOf(svc))}
        <tf-disclosure label="${escapeAttr(tk('details'))}" data-details>
          ${isVllm ? renderVramSection(tk) + renderEngineArgsSection(tk) : ''}
          <div class="body-section">
            <div class="body-section-title">${escapeHtml(tk('immutable'))}</div>
            <div class="fact-list">
              ${fact('immutable_engine', engineName(svc.engineId))}
              ${fact('immutable_method', methodName(svc.deployMethod))}
              ${fact('immutable_transport', svc.transport || '')}
              ${fact('immutable_port', String(svc.runtimePort || ''))}
            </div>
          </div>
          <label class="check-row"><input type="checkbox" data-restart-after-save checked> ${escapeHtml(tk('restart_after_save'))}</label>
        </tf-disclosure>
      </div>
      <div class="modal-foot">
        <button class="btn ghost" data-cancel>${escapeHtml(tk('cancel'))}</button>
        <div class="spacer"></div>
        <span class="save-note" data-save-note role="status"></span>
        <button class="btn primary" data-save>${escapeHtml(tk('save'))}</button>
      </div>
    </div>`;
}

function renderVramSection(tk) {
  return `
    <div class="body-section">
      <div class="body-section-title">${escapeHtml(tk('vram_title'))}</div>
      <div class="adv-section">
        <div data-vram-card>
          <div style="font-size:11px;color:var(--text-3);">${escapeHtml(tk('vram.loading'))}</div>
        </div>
        <div class="adv-extern" data-vram-bar style="margin-top:14px;">
          <div style="font-size:11px;color:var(--text-3);">${escapeHtml(tk('vram_external_loading'))}</div>
        </div>
        <div style="margin-top:14px;">
          <label style="display:flex;justify-content:space-between;font-size:11.5px;font-weight:600;color:var(--text-2);">
            <span>gpu_memory_utilization</span>
            <span data-mu-value style="color:var(--accent-2);font-family:'JetBrains Mono',monospace;font-weight:700;">0.90</span>
          </label>
          <input type="range" data-mu-slider min="0.15" max="0.9" step="0.01" value="0.90" style="width:100%;margin-top:6px;">
          <div style="display:flex;justify-content:space-between;font-size:10.5px;color:var(--text-3);margin-top:4px;padding:0 8px;">
            <span>0.15</span><span>0.30</span><span>0.50</span><span>0.70</span><span>0.90</span>
          </div>
        </div>
      </div>
    </div>`;
}

function renderEngineArgsSection(tk) {
  return `
    <div class="body-section">
      <div class="body-section-title">${escapeHtml(tk('runtime_title'))}</div>
      <div class="adv-row-2">
        <div class="form-row">
          <label>${escapeHtml(tk('max_model_len'))}</label>
          <input class="tf-input mono" data-max-model-len placeholder="32768">
        </div>
        <div class="form-row">
          <label>${escapeHtml(tk('max_num_seqs'))}</label>
          <input class="tf-input mono" data-max-num-seqs placeholder="1">
        </div>
        <div class="form-row">
          <label>${escapeHtml(tk('max_batched'))}</label>
          <input class="tf-input mono" data-max-batched placeholder="8192">
        </div>
        <div class="form-row">
          <label>${escapeHtml(tk('kv_dtype'))}</label>
          <select class="tf-select" data-kv-dtype>
            <option value="">${escapeHtml(tk('kv_dtype_default'))}</option>
            <option value="auto">auto</option>
            <option value="fp8">fp8</option>
            <option value="fp8_e4m3">fp8_e4m3</option>
            <option value="fp8_e5m2">fp8_e5m2</option>
          </select>
        </div>
      </div>
      <div class="form-row" style="margin-top:8px;">
        <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-size:12.5px;">
          <input type="checkbox" data-chunked-prefill checked style="accent-color:var(--accent-1);">
          <span>${escapeHtml(tk('chunked_prefill'))}</span>
        </label>
      </div>
    </div>`;
}
