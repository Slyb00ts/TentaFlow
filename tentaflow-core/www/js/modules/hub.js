// =============================================================================
// Plik: modules/hub.js
// Opis: Lista silnikow z manifestu (HubEngineList).
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';

const HubScreen = {
  get title() { return I18n.t('hub.title'); },
  render() {
    return `
      <div class="content-header"><h1>${escapeHtml(I18n.t('hub.title'))}</h1></div>
      <div id="engines-host"></div>`;
  },
  async mount() {
    try {
      const engines = await ApiBinary.list('hubEngineListRequest', { arrayKey: 'engines' });
      const host = byId('engines-host');
      if (engines.length === 0) {
        host.innerHTML = `<div class="empty-state"><div class="empty-state-text">${escapeHtml(I18n.t('hub.empty'))}</div></div>`;
        return;
      }
      host.innerHTML = `
        <div class="metric-grid">
          ${engines.map((e) => `
            <div class="card">
              <div class="card-header">
                <h3 class="card-title">${escapeHtml(e.displayName)}</h3>
                <tf-chip status="accent">${escapeHtml(e.category)}</tf-chip>
              </div>
              <div class="form-row"><span class="label">ID</span><div><code>${escapeHtml(e.id)}</code></div></div>
              <div class="form-row"><span class="label">${escapeHtml(I18n.t('hub.default_port'))}</span><div>${e.defaultPort}</div></div>
              <div class="form-row"><span class="label">${escapeHtml(I18n.t('hub.deploy_methods'))}</span>
                <div>${e.deployMethods.map((m) => `<tf-chip status="accent">${escapeHtml(m)}</tf-chip>`).join(' ')}</div>
              </div>
            </div>`).join('')}
        </div>`;
    } catch (err) { toast(I18n.t('hub.toast_error', { error: err.message }), 'error'); }
  },
  unmount() {},
};

export default HubScreen;
