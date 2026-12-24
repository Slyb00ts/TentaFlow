// ===== File: flows-builder/combine-fields.js - "Combine" as one document: a named field for every line into the block =====
//
// The names are kept in `config.fields` as `{ from, port, name }` (read by
// node_adapters/combine.rs). A line gets a name from the title of its block when
// it is drawn; a new title later leaves the name alone, because other systems
// already read the field by it.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { getPortName } from './node-i18n.js';
import { celPath } from './message-fields.js';
import '/js/components/tf-input.js';
import '/js/components/tf-alert.js';

export const NODE_TYPE = 'combine';

const t = (key, vars) => I18n.t(`flows_config.combine_${key}`, vars);

export const givesDocument = (node) => node.type === NODE_TYPE && node.config?.result === 'fields';

/** Settings the block does not look at, for its card. */
export const combineUnread = (config) => ['fields', ...(config.result === 'fields' ? ['separator'] : [])];

/** A name an expression can read without quotes: "Wyniki żelaza" becomes `wyniki_zelaza`. */
export function fieldName(title, taken) {
  const plain = title.toLowerCase().replaceAll('ł', 'l').replaceAll('ß', 'ss').normalize('NFD').replace(/\p{M}/gu, '').replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '');
  const base = /^[a-z]/.test(plain) ? plain : `field_${plain}`.replace(/_$/, '');
  let name = base;
  for (let n = 2; taken.has(name); n += 1) name = `${base}_${n}`;
  return name;
}

const linesInto = (node, edges) => edges.filter((edge) => edge.to_node === node.id && edge.kind !== 'loop_back');
const saved = (node, edge) => (node.config.fields ?? []).find(({ from, port }) => from === edge.from_node && port === edge.from_port);

/** Gives every new line into a block with one document its name and forgets the names of lines that are gone. */
export function nameFields({ nodes, edges }, titleOf) {
  for (const node of nodes.filter(givesDocument)) {
    const lines = linesInto(node, edges);
    const taken = new Set(lines.map((edge) => saved(node, edge)?.name));
    const fields = lines.map((edge) => {
      const known = saved(node, edge);
      if (known) return known;
      const name = fieldName(titleOf(nodes.find(({ id }) => id === edge.from_node)), taken);
      taken.add(name);
      return { from: edge.from_node, port: edge.from_port, name };
    });
    if (JSON.stringify(fields) !== JSON.stringify(node.config.fields)) node.config = { ...node.config, fields };
  }
}

/** Another block took the place of the one a line came from: the field keeps its name. */
export function moveField(node, before, after) {
  if (!givesDocument(node)) return;
  const fields = (node.config.fields ?? []).map((field) => (field.from === before.from && field.port === before.port ? { ...field, ...after } : field));
  node.config = { ...node.config, fields };
}

function rowsOf(node, { nodes, edges }, titleOf) {
  const lines = linesInto(node, edges);
  return lines.map((edge) => {
    const title = titleOf(nodes.find(({ id }) => id === edge.from_node));
    const alone = lines.filter((other) => other.from_node === edge.from_node).length === 1;
    return { edge, title: alone ? title : `${title} · ${getPortName(edge.from_port)}`, name: saved(node, edge)?.name ?? '' };
  });
}

const problemOf = (name, rows) => (!name ? t('name_empty') : rows.filter((row) => row.name === name).length > 1 ? t('name_taken') : '');

/**
 * Keeps the names in `host` in step with the canvas. The fields are drawn again
 * only when the lines changed: what is being typed stays under the cursor.
 * `refused` names the blocks that take no document although a line leads there.
 */
export function drawFields(host, node, canvas, { readOnly, refused, change }) {
  const rows = rowsOf(node, canvas, (block) => canvas.nameOf(block));
  const shown = JSON.stringify([rows.map(({ edge, title }) => [edge.from_node, edge.from_port, title]), refused]);
  if (host.dataset.shown !== shown) {
    host.dataset.shown = shown;
    host.innerHTML = `<div class="fb-field-section">${escapeHtml(t('names'))}</div>
      ${rows.map(({ title }) => `<div class="fb-field"><tf-input label="${escapeAttr(title)}"${readOnly ? ' disabled' : ''}></tf-input></div>`).join('')}
      <div class="fb-field-hint" data-role="combine-hint"></div>
      ${refused.map((name) => `<tf-alert tone="warning" message="${escapeAttr(t('line_refused', { node: name }))}"></tf-alert>`).join('')}`;
    host.querySelectorAll('tf-input').forEach((el, index) => el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      change({ fields: rows.map(({ edge }, at) => ({ from: edge.from_node, port: edge.from_port, name: at === index ? el.value.trim() : saved(node, edge)?.name ?? '' })) });
    }));
  }
  host.querySelectorAll('tf-input').forEach((el, index) => {
    const { name } = rows[index];
    if (!el.contains(document.activeElement) && el.value !== name) el.value = name;
    const problem = problemOf(name, rows);
    if (problem) el.setAttribute('error', problem);
    else el.removeAttribute('error');
  });
  const example = rows.find(({ name }) => name)?.name;
  host.querySelector('[data-role="combine-hint"]').textContent = example ? t('names_hint', { field: celPath(['payload', example]) }) : rows.length ? '' : t('connect');
}
