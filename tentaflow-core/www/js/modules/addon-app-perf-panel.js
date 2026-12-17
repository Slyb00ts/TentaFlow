// =============================================================================
// File: modules/addon-app-perf-panel.js
// Purpose: Developer-only window over the addon action timings (K14): p50/p95/
// p99 of the action round trip, of the time to the first render and of local
// actions, the time to the first interaction, plus the bucket histograms. Opened by addon-app only when the localStorage key
// `tentaflow_dev_addon_perf` is "1"; normal users never see it.
// Example:
//   localStorage.setItem('tentaflow_dev_addon_perf', '1'); // then open an addon
//   const panel = mountPerfPanelIfEnabled(); panel?.close();
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { actionPerf } from '/js/sdk-runtime/action-perf.js';

export const PERF_PANEL_FLAG_KEY = 'tentaflow_dev_addon_perf';

const PERCENTILES = ['p50', 'p95', 'p99'];
const METRICS = [
  { name: 'ack', labelKey: 'addon_perf.ack', tone: 'primary' },
  { name: 'render', labelKey: 'addon_perf.render', tone: 'accent' },
  { name: 'local', labelKey: 'addon_perf.local', tone: 'success' },
];

function flagEnabled() {
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem(PERF_PANEL_FLAG_KEY) === '1';
  } catch {
    return false;
  }
}

function formatMs(value) {
  return value == null ? '-' : value.toFixed(1);
}

function bucketLabels(bounds) {
  const labels = bounds.map((b) => `<=${b}`);
  labels.push(`>${bounds[bounds.length - 1]}`);
  return labels;
}

/// Opens the panel when the developer flag is set; returns `{ close }` or null.
export function mountPerfPanelIfEnabled() {
  if (!flagEnabled() || typeof document === 'undefined') return null;
  const t = (key) => I18n.t(key);

  const win = document.createElement('tf-window');
  win.setAttribute('title', t('addon_perf.title'));
  win.setAttribute('subtitle', t('addon_perf.subtitle'));
  win.setAttribute('icon', 'trend');
  win.setAttribute('buttons', 'minimize,close');
  win.setAttribute('draggable', '');
  win.setAttribute('resizable', '');
  win.setAttribute('width', '560');
  win.setAttribute('initial-x', String(Math.max(12, window.innerWidth - 580)));
  win.setAttribute('initial-y', '72');

  const cards = METRICS.map(({ name, labelKey }) => PERCENTILES.map((p) => `
      <tf-stat-card size="sm" data-metric="${name}" data-percentile="${p}"
        label="${escapeHtml(`${t(labelKey)} ${p}`)}" value="-" suffix="ms"></tf-stat-card>`).join('')).join('');
  win.innerHTML = `
    <div slot="body" class="addon-perf-panel">
      <div class="addon-perf-panel__stats">${cards}</div>
      <div class="addon-perf-panel__counts">
        <tf-stat-card size="sm" data-count="ack" label="${escapeHtml(t('addon_perf.ack_samples'))}" value="0"></tf-stat-card>
        <tf-stat-card size="sm" data-count="render" label="${escapeHtml(t('addon_perf.render_samples'))}" value="0"></tf-stat-card>
        <tf-stat-card size="sm" data-count="local" label="${escapeHtml(t('addon_perf.local_samples'))}" value="0"></tf-stat-card>
        <tf-stat-card size="sm" data-count="first" label="${escapeHtml(t('addon_perf.first_interaction'))}" value="-" suffix="ms"></tf-stat-card>
        <tf-stat-card size="sm" data-count="pending" label="${escapeHtml(t('addon_perf.pending'))}" value="0"></tf-stat-card>
      </div>
      <tf-bar-chart class="addon-perf-panel__chart"></tf-bar-chart>
    </div>
    <tf-button slot="footer" variant="ghost" icon="refresh" data-action="reset">${escapeHtml(t('addon_perf.reset'))}</tf-button>`;

  const chart = win.querySelector('tf-bar-chart');
  chart.height = 180;
  chart.xAxis = { scale: 'category' };
  chart.yAxis = { min: 0 };
  chart.legend = { position: 'bottom' };

  let frame = 0;
  const paint = () => {
    frame = 0;
    const snap = actionPerf.snapshot();
    for (const card of win.querySelectorAll('tf-stat-card[data-metric]')) {
      const m = snap.metrics[card.dataset.metric];
      card.setAttribute('value', formatMs(m[card.dataset.percentile]));
    }
    win.querySelector('[data-count="ack"]').setAttribute('value', String(snap.metrics.ack.count));
    win.querySelector('[data-count="render"]').setAttribute('value', String(snap.metrics.render.count));
    win.querySelector('[data-count="local"]').setAttribute('value', String(snap.metrics.local.count));
    win.querySelector('[data-count="first"]').setAttribute('value', formatMs(snap.firstInteraction?.ms));
    win.querySelector('[data-count="pending"]').setAttribute('value', String(snap.pendingRenders));
    const labels = bucketLabels(snap.bucketBoundsMs);
    chart.series = METRICS.map(({ name, labelKey, tone }) => ({
      id: name,
      name: t(labelKey),
      tone,
      showInLegend: true,
      points: snap.metrics[name].counts.map((y, i) => ({ x: labels[i], y })),
    }));
  };
  // Samples can arrive in bursts; one repaint per frame is enough.
  const schedule = () => {
    if (frame === 0) frame = requestAnimationFrame(paint);
  };

  const unsubscribe = actionPerf.subscribe(schedule);
  win.addEventListener('action', (e) => {
    if (e.detail?.action !== 'reset') return;
    e.preventDefault();
    actionPerf.reset();
  });
  win.addEventListener('closed', () => {
    unsubscribe();
    if (frame !== 0) cancelAnimationFrame(frame);
    frame = 0;
  });

  document.body.appendChild(win);
  paint();

  return {
    close() {
      if (win.isConnected) win.remove();
    },
  };
}
