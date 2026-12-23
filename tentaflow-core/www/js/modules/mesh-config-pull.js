// =============================================================================
// Plik: modules/mesh-config-pull.js
// Opis: Wybór węzła, z którego pobierana jest paczka konfiguracji (ROADMAP Z12).
//       Pobranie niczego nie zmienia: podgląd, potwierdzenie środowiska i import
//       są na stronie `config-import`, tej samej co dla paczki z pliku.
// =============================================================================

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-modal.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-radio.js';

const ENV_ORDER = ['dev', 'test', 'prod'];

let modalEl = null;
let bodyEl = null;
let footerEl = null;
let donors = [];
let selectedDonorId = null;

function t(key, vars = null) {
  return I18n.t(`mesh.pull_wizard.${key}`, vars);
}

function setFooter(actions) {
  if (!footerEl) return;
  footerEl.innerHTML = actions.map((a) => `
    <tf-button variant="${escapeAttr(a.variant || 'secondary')}" data-action="${escapeAttr(a.action)}" ${a.disabled ? 'disabled' : ''}>${escapeHtml(a.label || '')}</tf-button>
  `).join('');
  footerEl.querySelectorAll('tf-button[data-action]').forEach((btn) => {
    btn.addEventListener('click', () => handleFooterAction(btn.dataset.action));
  });
}

function handleFooterAction(action) {
  if (action === 'close') { closeModal(); return; }
  if (action === 'start-pull') startPull();
}

function closeModal() {
  if (modalEl?.isConnected) modalEl.removeAttribute('open');
  modalEl?.remove();
  modalEl = null; bodyEl = null; footerEl = null;
}

export async function openConfigPullModal() {
  closeModal();
  donors = []; selectedDonorId = null;

  modalEl = document.createElement('tf-modal');
  modalEl.setAttribute('variant', 'modal');
  modalEl.setAttribute('title', t('title'));

  bodyEl = document.createElement('div');
  bodyEl.setAttribute('slot', 'body');
  bodyEl.className = 'config-pull-body';
  bodyEl.innerHTML = `<div class="baseline-loading"><tf-spinner size="md"></tf-spinner></div>`;
  modalEl.appendChild(bodyEl);

  footerEl = document.createElement('div');
  footerEl.setAttribute('slot', 'footer');
  modalEl.appendChild(footerEl);

  modalEl.addEventListener('close', () => closeModal(), { once: true });
  document.body.appendChild(modalEl);
  modalEl.setAttribute('open', '');

  await loadAndRenderDonors();
}

// ---- Krok 1: wybór węzła źródłowego ---------------------------------------

async function loadAndRenderDonors() {
  if (!bodyEl) return;
  bodyEl.innerHTML = `<div class="baseline-loading"><tf-spinner size="md"></tf-spinner></div>`;
  let resp = null;
  try {
    resp = await ApiBinary.one('environmentPullDonorListRequest');
  } catch (err) {
    renderError(err);
    return;
  }
  donors = Array.isArray(resp?.donors) ? resp.donors : [];
  renderDonorSelection();
}

function renderDonorSelection() {
  if (!bodyEl) return;

  if (donors.length === 0) {
    bodyEl.innerHTML = `
      <p class="baseline-intro">${escapeHtml(t('intro'))}</p>
      <div class="baseline-empty">${escapeHtml(t('no_donors'))}</div>
    `;
    setFooter([{ action: 'close', variant: 'secondary', label: I18n.t('common.close') }]);
    return;
  }

  // Grupowanie po środowisku - sekcja per env, sortowana Dev -> Test -> Prod.
  const byEnv = new Map();
  for (const d of donors) {
    const key = d.environment || 'prod';
    if (!byEnv.has(key)) byEnv.set(key, []);
    byEnv.get(key).push(d);
  }
  const sections = [...byEnv.entries()].sort((a, b) => ENV_ORDER.indexOf(a[0]) - ENV_ORDER.indexOf(b[0]));

  bodyEl.innerHTML = `
    <p class="baseline-intro">${escapeHtml(t('intro'))}</p>
    <tf-radio-group name="pull-donor" nested>
      ${sections.map(([env, nodes]) => `
        <div class="pull-env-group">
          <div class="pull-env-group-title">
            <span class="env-sidebar-badge env-${escapeAttr(env)}">${escapeHtml(I18n.t(`settings_environment.badge_${env}`))}</span>
          </div>
          ${nodes.map((d) => `
            <div class="baseline-donor-row">
              <tf-radio value="${escapeAttr(d.nodeId)}" label="${escapeAttr(d.hostname || d.nodeId.slice(0, 12))}"></tf-radio>
            </div>
          `).join('')}
        </div>
      `).join('')}
    </tf-radio-group>
  `;

  bodyEl.querySelector('tf-radio-group[name="pull-donor"]')?.addEventListener('change', (e) => {
    selectedDonorId = e.detail?.value ?? null;
    syncStartButtonState();
  });

  setFooter([
    { action: 'close', variant: 'secondary', label: I18n.t('common.cancel') },
    { action: 'start-pull', variant: 'primary', label: t('fetch'), disabled: true },
  ]);
}

function syncStartButtonState() {
  const btn = footerEl?.querySelector('[data-action="start-pull"]');
  if (!btn) return;
  if (selectedDonorId) btn.removeAttribute('disabled');
  else btn.setAttribute('disabled', '');
}

// ---- Krok 2: pobranie paczki ------------------------------------------------

async function startPull() {
  if (!selectedDonorId || !bodyEl) return;
  bodyEl.innerHTML = `<div class="baseline-loading"><tf-spinner size="md"></tf-spinner><p>${escapeHtml(t('fetching'))}</p></div>`;
  setFooter([{ action: 'close', variant: 'secondary', label: I18n.t('common.cancel'), disabled: true }]);

  try {
    const startResp = await ApiBinary.action('environmentPullStartRequest', { donorNodeId: selectedDonorId });
    if (startResp.phase === 'failed') {
      renderError(new Error(startResp.error || t('fetch_failed')));
      return;
    }
    closeModal();
    void Router.navigate('config-import', { pull: startResp.pullId });
  } catch (err) {
    renderError(err);
  }
}

function renderError(err) {
  if (!bodyEl) return;
  bodyEl.innerHTML = `<div class="baseline-empty" style="color:var(--danger);">${escapeHtml(err.message || String(err))}</div>`;
  setFooter([{ action: 'close', variant: 'secondary', label: I18n.t('common.close') }]);
}
