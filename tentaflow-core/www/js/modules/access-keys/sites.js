// =============================================================================
// File: modules/access-keys/sites.js
// Purpose: The tab "Websites" of access and API keys: the sites whose pages may
//          use the API straight from a browser (CORS). The list starts empty,
//          so no page may. Programs and servers do not look at it.
//          What the tab does is here; what it looks like is in sites-view.js.
// Example: mountSites(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { buildField } from '/js/lib/actions/fields.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { failedHtml, sitesHtml } from './sites-view.js';

const t = (key, vars) => I18n.t(`access_keys.sites.${key}`, vars);

/**
 * The site a typed or pasted address belongs to, the way a browser names it
 * ('https://portal.example.org'), or null when it is not an address of one.
 * A page may be pasted as it is, and `https://` left out.
 */
export function siteOf(typed) {
  const text = String(typed ?? '').trim();
  if (!text || /\s/.test(text)) return null;
  try {
    const url = new URL(text.includes('://') ? text : `https://${text}`);
    const named = url.hostname === 'localhost' || /[.:]/.test(url.hostname);
    return /^https?:$/.test(url.protocol) && named && !url.hostname.includes('*') ? url.origin : null;
  } catch {
    return null;
  }
}

export async function mountSites(host) {
  const paint = (sites) => { if (host.isConnected) host.innerHTML = sitesHtml(sites); };

  function add() {
    const address = buildField({ key: 'address', kind: 'text', label: t('address'), placeholder: 'https://portal.example.org', hint: t('address_hint') });
    const win = openFormWindow({
      title: t('add'),
      icon: 'globe',
      width: 480,
      sections: [address.el],
      fields: [address],
      validate: () => {
        const site = siteOf(address.read());
        address.markError(site ? '' : t('address_wrong'));
        return Boolean(site);
      },
      collect: () => siteOf(address.read()),
      submitLabel: t('add_submit'),
      submitIcon: 'plus',
      onSubmit: async (site) => {
        paint((await ApiBinary.action('iamApiSiteAddRequest', { address: site })).sites);
        return { message: t('added', { site }) };
      },
    });
    address.focus();
    return win;
  }

  async function remove(site) {
    const sure = await confirmDialog({
      title: t('remove'),
      lead: t('remove_lead', { site }),
      confirmLabel: I18n.t('common.delete'),
      cancelLabel: I18n.t('common.cancel'),
      confirmIcon: 'trash',
    });
    if (!sure) return;
    try {
      paint((await ApiBinary.action('iamApiSiteRemoveRequest', { address: site })).sites);
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  host.onclick = (e) => {
    if (e.target.closest('[data-site-add]')) add();
    const gone = e.target.closest('[data-site-remove]');
    if (gone) remove(gone.dataset.siteRemove);
  };
  try {
    paint((await ApiBinary.action('iamApiSitesRequest', {})).sites);
  } catch (err) {
    if (host.isConnected) host.innerHTML = failedHtml(err.message);
  }
}
