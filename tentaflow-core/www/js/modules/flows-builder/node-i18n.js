// =============================================================================
// Plik: modules/flows-builder/node-i18n.js
// Opis: Pomocnicze funkcje tlumaczen nazw i opisow blokow Flow Buildera oraz
//       rozpoznawanie domyslnych etykiet zapisanych w danych flow.
// =============================================================================

import { I18n } from '/js/i18n.js';

export function getNodeName(nodeType, fallbackLabel = '') {
  if (nodeType.startsWith('bpmn_')) return I18n.t(`bpmn.node_${nodeType.slice(5)}`);
  const key = `flows.node_names.${nodeType}`;
  const translated = I18n.t(key);
  return translated !== key ? translated : (fallbackLabel || nodeType);
}

export function getNodeDescription(nodeType, fallbackDescription = '') {
  if (nodeType.startsWith('bpmn_')) return I18n.t(`bpmn.node_${nodeType.slice(5)}_hint`);
  const key = `flows.node_descriptions.${nodeType}`;
  const translated = I18n.t(key);
  return translated !== key ? translated : (fallbackDescription || '');
}

export function isAutoNodeLabel(label, nodeType, fallbackLabel = '') {
  const value = String(label || '').trim();
  if (!value) return true;
  // "Trigger" is what the type is called, however an editor or an import spelled it.
  if (value.toLowerCase() === nodeType) return true;
  if (fallbackLabel && value === String(fallbackLabel).trim()) return true;

  const key = `flows.node_names.${nodeType}`;
  const translated = I18n.t(key);
  return translated !== key && value === translated;
}

const translatedOr = (key, fallback) => {
  const text = I18n.t(key);
  return text !== key ? text : fallback;
};

/** What a port or the type of its data is called; edges keep the wire name. */
export function getPortName(name) {
  return translatedOr(`flows_builder.ports.${name}`, name);
}

/** The caption of a setting on a card: its translated title, else the key it is stored under. */
export function settingCaption(key, def) {
  return def?.title_key ? I18n.t(def.title_key) : key;
}

/** The short word for a kind of block, or '' for a kind that has none. */
export function getCategoryTag(category) {
  return category ? translatedOr(`flows_builder.tags.${category}`, '') : '';
}

// Blok, ktorego konfiguracja NAZYWA to, co uruchamia, przedstawia sie lepiej niz
// jego typ: trzy bloki `spawn` to trzy rozni agenci, a trzykrotne "Uruchom
// subagenta" nie mowi o nich nic. Typ zostaje na nodzie (ikona, kolor, znacznik)
// i w podtytule inspektora, wiec nic nie ginie.
const IDENTITY_CONFIG_KEY = { spawn: 'agent_name' };
const BPMN_LINK_EVENT_TYPES = new Set(['bpmn_link_throw', 'bpmn_link_catch']);

/** Nazwa z konfiguracji bloku albo pusty string, gdy blok jej nie niesie. */
export function getNodeIdentity(node) {
  const key = IDENTITY_CONFIG_KEY[node?.type];
  if (!key) return '';
  const value = node?.config?.[key];
  return typeof value === 'string' ? value.trim() : '';
}

export function getNodeDisplayTitle(node, template = null) {
  if (!node) return '';
  const title = !isAutoNodeLabel(node.label, node.type, template?.label)
    ? node.label
    : getNodeIdentity(node) || getNodeName(node.type, template?.label);
  if (!BPMN_LINK_EVENT_TYPES.has(node.type)) return title;
  const definitionName = node.config?.definition?.name;
  return typeof definitionName === 'string' && definitionName && definitionName !== title
    ? `${title} · ${definitionName}` : title;
}
