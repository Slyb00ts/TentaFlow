// =============================================================================
// File: modules/access-keys/addresses.js
// Purpose: The tab "IP addresses" of access and API keys: from which addresses
//          the API may be used, with every key or with one of them. The list
//          starts empty, so a key works from anywhere. The console is not
//          touched by it, so nobody can shut themselves out.
//          What the tab does is here; what it looks like is in addresses-view.js.
// Example: mountAddresses(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { buildField } from '/js/lib/actions/fields.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { addressesHtml, failedHtml } from './addresses-view.js';

const t = (key, vars) => I18n.t(`access_keys.addresses.${key}`, vars);

const NOTE_MAX = 200;
const EVERY = 'every';

/** The address or network typed, or null when it is neither. An IPv6 one is checked by the server. */
export function networkOf(typed) {
  const text = String(typed ?? '').trim();
  const [address, bits, ...rest] = text.split('/');
  const isV6 = address.includes(':');
  if (rest.length || (bits !== undefined && !(/^\d{1,3}$/.test(bits) && Number(bits) <= (isV6 ? 128 : 32)))) return null;
  if (isV6) return /^[0-9a-f:.]+$/i.test(address) ? text : null;
  const parts = address.split('.');
  return parts.length === 4 && parts.every((part) => /^(0|[1-9]\d{0,2})$/.test(part) && Number(part) <= 255) ? text : null;
}

/** What letting an address in changes for the programs that are at work already; '' when nothing stops. */
export function effectOf(entries, { keyId, keyName, allowed }) {
  if (!allowed) return '';
  const first = !entries.some((entry) => entry.allowed && (entry.keyId ?? null) === keyId);
  if (keyId == null) return first ? t('effect_every') : '';
  return t(first ? 'effect_key' : 'effect_key_too', { key: keyName });
}

export async function mountAddresses(host) {
  let list = { addresses: [], yours: '' };
  const paint = (answer) => {
    list = answer;
    if (host.isConnected) host.innerHTML = addressesHtml(list);
  };

  async function add() {
    // The key of a bridge has no token, so nobody can come with it.
    const keys = (await ApiBinary.list('apiKeyListRequest', { arrayKey: 'keys' }).catch(() => [])).filter((key) => key.bridgeLocked !== true);
    if (!host.isConnected) return;
    const address = buildField({ key: 'address', kind: 'text', required: true, label: t('address'), placeholder: '10.20.30.40',
      hint: list.yours ? t('address_hint', { address: list.yours }) : t('address_hint_net') });
    const key = buildField({ key: 'key', kind: 'select', required: true, label: t('for_key'), value: EVERY,
      options: [{ value: EVERY, label: t('every_key') }, ...keys.map(({ keyId, name }) => ({ value: keyId, label: name }))] });
    const access = buildField({ key: 'access', kind: 'select', required: true, label: t('access'), value: 'allowed',
      options: [{ value: 'allowed', label: t('may') }, { value: 'forbidden', label: t('may_not') }] });
    const note = buildField({ key: 'note', kind: 'text', label: t('note'), placeholder: t('note_example'), maxLength: NOTE_MAX });
    const effect = document.createElement('p');
    effect.className = 'addresses-effect';
    effect.setAttribute('role', 'status');
    const chosen = () => {
      const keyId = key.read() === EVERY ? null : key.read();
      return { keyId, keyName: keys.find((one) => one.keyId === keyId)?.name ?? '', allowed: access.read() === 'allowed' };
    };
    const tell = () => { effect.textContent = effectOf(list.addresses, chosen()); };
    for (const field of [key, access]) field.el.addEventListener('change', tell);
    tell();
    openFormWindow({
      title: t('add'),
      icon: 'network',
      width: 520,
      sections: [address.el, key.el, access.el, note.el, effect],
      fields: [address, key, access, note],
      validate: () => {
        const network = networkOf(address.read());
        address.markError(network ? '' : t('address_wrong'));
        return Boolean(network);
      },
      collect: () => ({ network: networkOf(address.read()), keyId: chosen().keyId, allowed: chosen().allowed, note: note.read() }),
      submitLabel: t('add_submit'),
      submitIcon: 'plus',
      onSubmit: async (entry) => {
        paint(await ApiBinary.action('iamApiAddressSetRequest', entry));
        return { message: t('added', { address: entry.network }) };
      },
    });
    address.focus();
  }

  async function remove({ network, keyId, allowed }) {
    const others = list.addresses.filter((entry) => entry.allowed && entry.keyId === keyId && entry.network !== network);
    const lead = !allowed ? 'remove_forbidden' : others.length ? 'remove_allowed' : 'remove_last';
    const sure = await confirmDialog({
      title: t('remove'),
      lead: t(lead, { address: network }),
      confirmLabel: I18n.t('common.delete'),
      cancelLabel: I18n.t('common.cancel'),
      confirmIcon: 'trash',
    });
    if (!sure) return;
    try {
      paint(await ApiBinary.action('iamApiAddressRemoveRequest', { network, keyId }));
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  host.onclick = (e) => {
    if (e.target.closest('[data-address-add]')) add();
    const gone = e.target.closest('[data-address-remove]');
    if (gone) remove(list.addresses[Number(gone.dataset.addressRemove)]);
  };
  try {
    paint(await ApiBinary.action('iamApiAddressesRequest', {}));
  } catch (err) {
    if (host.isConnected) host.innerHTML = failedHtml(err.message);
  }
}
