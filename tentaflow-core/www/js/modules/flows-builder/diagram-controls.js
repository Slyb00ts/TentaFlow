// ===== File: flows-builder/diagram-controls.js - the zoom bar and the small map over a canvas =====

import { escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';

const MAP = { width: 176, height: 96 };

/** Lays the zoom bar and the map over `canvas`; `draw()` follows every move of the view. */
export function attachDiagramControls(canvas) {
  const button = (action, icon, key) => `<tf-button variant="ghost" size="sm" icon="${icon}" data-zoom="${action}" title="${escapeAttr(I18n.t(`flows_builder.${key}`))}" aria-label="${escapeAttr(I18n.t(`flows_builder.${key}`))}"></tf-button>`;
  const bar = document.createElement('div');
  bar.className = 'fb-zoom';
  bar.dataset.overlay = '';
  bar.innerHTML = `${button('out', 'minus', 'zoom_out')}<tf-button variant="ghost" size="sm" data-zoom="reset" title="${escapeAttr(I18n.t('flows_builder.zoom_reset'))}">100%</tf-button>${button('in', 'plus', 'zoom_in')}<i></i>${button('fit', 'maximize', 'zoom_fit')}${button('map', 'map', 'minimap')}`;
  const map = document.createElement('div');
  map.className = 'fb-mini';
  map.dataset.overlay = '';
  map.hidden = true;
  map.innerHTML = '<svg aria-hidden="true"></svg>';
  canvas.root.append(bar, map);
  const svg = map.firstChild;
  const level = bar.querySelector('[data-zoom="reset"]');
  const toggle = bar.querySelector('[data-zoom="map"]');
  let wanted = false;
  let shownLevel = '';

  const draw = () => {
    const { view } = canvas;
    const text = `${Math.round(view.zoom * 100)}%`;
    if (text !== shownLevel) { shownLevel = text; level.textContent = text; }
    const bounds = canvas.bounds();
    const rect = canvas.root.getBoundingClientRect();
    // The map is of use only while a part of the drawing is out of sight.
    const whole = !bounds || (view.x + bounds.x * view.zoom >= -4 && view.y + bounds.y * view.zoom >= -4
      && view.x + (bounds.x + bounds.w) * view.zoom <= rect.width + 4 && view.y + (bounds.y + bounds.h) * view.zoom <= rect.height + 4);
    toggle.toggleAttribute('disabled', whole);
    toggle.setAttribute('aria-pressed', String(wanted && !whole));
    map.hidden = whole || !wanted;
    if (map.hidden) return;
    const scale = Math.min(MAP.width / bounds.w, MAP.height / bounds.h);
    svg.setAttribute('width', bounds.w * scale);
    svg.setAttribute('height', bounds.h * scale);
    svg.setAttribute('viewBox', `${bounds.x} ${bounds.y} ${bounds.w} ${bounds.h}`);
    svg.innerHTML = `${canvas.stepBoxes().map((box) => `<rect class="s" x="${box.x}" y="${box.y}" width="${box.w}" height="${box.h}" rx="8"/>`).join('')}
      <rect class="v" x="${-view.x / view.zoom}" y="${-view.y / view.zoom}" width="${rect.width / view.zoom}" height="${rect.height / view.zoom}" stroke-width="${1.5 / scale}"/>`;
  };

  bar.addEventListener('click', (event) => {
    const action = event.target.closest('[data-zoom]')?.dataset.zoom;
    if (action === 'in') canvas.zoomBy(1.25);
    else if (action === 'out') canvas.zoomBy(1 / 1.25);
    else if (action === 'reset') canvas.setZoom(1);
    else if (action === 'fit') canvas.fitToContent({ smooth: true });
    else if (action === 'map') { wanted = !wanted; draw(); }
  });
  svg.addEventListener('pointerdown', (event) => {
    event.preventDefault();
    const go = ({ clientX, clientY }) => {
      const rect = svg.getBoundingClientRect();
      const bounds = canvas.bounds();
      canvas.centerOn(bounds.x + (clientX - rect.left) / rect.width * bounds.w, bounds.y + (clientY - rect.top) / rect.height * bounds.h);
    };
    svg.setPointerCapture(event.pointerId);
    svg.onpointermove = go;
    svg.onpointerup = svg.onpointercancel = () => { svg.onpointermove = null; };
    go(event);
  });
  return { draw };
}
