// =============================================================================
// File: modules/settings-tls.js
// Description: Settings -> TLS: which https certificate the server shows on all
//              its ports, from whom and until when, taking a certificate of an
//              administrator, and the way back to the one the server makes
//              itself. The server checks a certificate before it takes it; what
//              it finds comes back as a code this screen puts into words
//              (`settings.tls.problem.<code>`). The private key only ever goes
//              to the server, no answer carries it.
// =============================================================================

import { escapeHtml, escapeAttr, formatDate, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-key-value.js';

// Far above any chain with its key; a wrong file of gigabytes is not read.
const MAX_FILE_BYTES = 1024 * 1024;
// The longest the server tells browsers to insist on a trusted certificate.
const LONGEST_INSIST_MS = 365 * 24 * 3600 * 1000;
// Long enough to read what has to be done next.
const NEXT_STEP_TOAST_MS = 10_000;

const t = (key, vars) => I18n.t(`settings.tls.${key}`, vars);

let status = null;
// What the server had against the last certificate given to it.
let refused = null;
let files = { cert: null, key: null };

export async function loadTlsTab() {
  refused = null;
  files = { cert: null, key: null };
  try {
    status = await ApiBinary.one('tlsStatusRequest');
  } catch (err) {
    console.error('[settings] certificate:', err);
    status = null;
  }
}

/** What is wrong with a certificate, in words. */
export function problemText(problem) {
  return t(`problem.${problem.code}`, {
    name: problem.name,
    date: formatDate(Math.floor(Number(problem.atMs) / 1000)),
  });
}

const day = (ms) => formatDate(Math.floor(Number(ms) / 1000)).slice(0, 10);

const isIp = (host) => /^[\d.]+$/.test(host) || host.includes(':');

/**
 * Until when browsers that were here by the name of the server refuse to open it
 * without a trusted certificate (HSTS), or null when they do not. Only names are
 * remembered that way, never addresses.
 */
function namesRefusedUntil() {
  const until = Math.min(Number(status.notAfterMs), Date.now() + LONGEST_INSIST_MS);
  const remembered = !status.automatic && until > Date.now() && status.names.some((name) => !isIp(name));
  return remembered ? until : null;
}

/** Where the console opens by address, as text; empty when it is not known. */
async function addressesByIp() {
  const { hostname, port } = window.location;
  const link = (ip) => `https://${ip}${port ? `:${port}` : ''}`;
  if (isIp(hostname) && !/^(127\.|\[::1\])/.test(hostname)) return link(hostname);
  const listens = (status.ports.find((one) => one.kind === 'console')?.address ?? '').replace(/:\d+$/, '');
  if (isIp(listens) && listens !== '0.0.0.0' && listens !== '[::]') return link(listens);
  const answer = await ApiBinary.one('networkInterfacesListRequest').catch(() => null);
  return (answer?.interfaces ?? [])
    .filter((card) => card.isUp && (card.kind === 'ethernet' || card.kind === 'wifi'))
    .flatMap((card) => card.ipv4Addrs)
    .filter((ip) => !ip.startsWith('169.254.'))
    .map(link)
    .join(', ');
}

function portText(port) {
  const what = port.kind === 'console' ? t('port_console') : t('port_s3', { name: port.name });
  return `${what} (${port.address})`;
}

function summaryRows() {
  const rows = [
    { key: t('kind'), value: status.automatic ? t('kind_automatic') : t('kind_own') },
    { key: t('subject'), value: status.subject },
    { key: t('issuer'), value: status.issuer },
    { key: t('valid_until'), value: day(status.notAfterMs) },
    { key: t('names'), value: status.names.join(', ') },
  ];
  const shared = status.ports.filter((port) => !port.ownCertificate);
  if (shared.length) rows.push({ key: t('ports'), value: shared.map(portText).join(', ') });
  const separate = status.ports.filter((port) => port.ownCertificate);
  if (separate.length) rows.push({ key: t('ports_separate'), value: separate.map(portText).join(', ') });
  return rows;
}

function detailRows() {
  return [
    { key: t('valid_from'), value: day(status.notBeforeMs) },
    { key: t('fingerprint'), value: status.sha256.toUpperCase().replace(/(..)(?=.)/g, '$1:') },
  ];
}

function renderProblems() {
  const alerts = [];
  if (status.problem) {
    // The certificate in the server's folder cannot be used, so a temporary one
    // is shown; or the one in use has something wrong with it.
    const title = status.automatic ? t('stored_unusable') : t('in_use_wrong');
    alerts.push(`<tf-alert tone="danger" id="tls-problem" title="${escapeAttr(title)}" message="${escapeAttr(problemText(status.problem))}"></tf-alert>`);
  }
  if (status.uncoveredNames.length) {
    const names = status.uncoveredNames.join(', ');
    alerts.push(`<tf-alert tone="warning" id="tls-uncovered" title="${escapeAttr(t('uncovered_title'))}" message="${escapeAttr(t('uncovered', { names }))}"></tf-alert>`);
  }
  return alerts.join('');
}

function renderStatusCard() {
  const canReset = !status.automatic || status.problem;
  return `
    <div class="card">
      <div class="card-header"><h3>${escapeHtml(t('title'))}</h3></div>
      <div class="card-body tls-body">
        ${renderProblems()}
        <tf-key-value id="tls-summary"></tf-key-value>
        ${status.automatic && !status.problem ? `<p class="form-hint">${escapeHtml(t('automatic_hint'))}</p>` : ''}
        <tf-disclosure label="${escapeAttr(t('details'))}"><tf-key-value id="tls-details"></tf-key-value></tf-disclosure>
        ${canReset ? `<div><tf-button data-write variant="ghost" icon="refresh" id="tls-reset">${escapeHtml(t('reset'))}</tf-button></div>` : ''}
      </div>
    </div>`;
}

function renderUploadCard() {
  return `
    <div class="card">
      <div class="card-header"><h3>${escapeHtml(t('upload_title'))}</h3></div>
      <div class="card-body tls-body">
        <p class="form-hint">${escapeHtml(t('upload_hint'))}</p>
        <div class="tls-files">
          <div>
            <div class="tf-label">${escapeHtml(t('cert_label'))}</div>
            <tf-file-input id="tls-cert-file" accept=".pem,.crt,.cer" label="${escapeAttr(t('cert_pick'))}"></tf-file-input>
            <div class="form-hint">${escapeHtml(t('cert_hint'))}</div>
          </div>
          <div>
            <div class="tf-label">${escapeHtml(t('key_label'))}</div>
            <tf-file-input id="tls-key-file" accept=".pem,.key" label="${escapeAttr(t('key_pick'))}"></tf-file-input>
            <div class="form-hint">${escapeHtml(t('key_hint'))}</div>
          </div>
        </div>
        <div id="tls-refused">${renderRefused()}</div>
        <div><tf-button data-write variant="primary" icon="check" id="tls-save" ${files.cert && files.key ? '' : 'disabled'}>${escapeHtml(t('save'))}</tf-button></div>
      </div>
    </div>`;
}

function renderRefused() {
  if (!refused) return '';
  return `<tf-alert tone="danger" live title="${escapeAttr(t('refused'))}" message="${escapeAttr(problemText(refused))}"></tf-alert>`;
}

export function renderTlsTab() {
  if (!status) {
    return `
      <tf-alert tone="danger" title="${escapeAttr(t('load_failed_title'))}" message="${escapeAttr(t('load_failed'))}">
        <div slot="actions"><tf-button size="sm" icon="refresh" id="tls-retry">${escapeHtml(I18n.t('mesh.pair_progress_retry'))}</tf-button></div>
      </tf-alert>`;
  }
  return `<div class="settings-tls">${renderStatusCard()}${renderUploadCard()}</div>`;
}

export function bindTlsTab(host) {
  const rerender = () => {
    host.innerHTML = renderTlsTab();
    bindTlsTab(host);
  };
  host.querySelector('#tls-retry')?.addEventListener('click', async () => {
    await loadTlsTab();
    rerender();
  });
  if (!status) return;

  host.querySelector('#tls-summary').entries = summaryRows();
  host.querySelector('#tls-details').entries = detailRows();

  const save = host.querySelector('#tls-save');
  for (const part of ['cert', 'key']) {
    host.querySelector(`#tls-${part}-file`).addEventListener('change', (e) => {
      files[part] = e.detail?.files?.[0] ?? null;
      refused = null;
      host.querySelector('#tls-refused').innerHTML = '';
      save.toggleAttribute('disabled', !(files.cert && files.key));
    });
  }

  save.addEventListener('click', async () => {
    save.setAttribute('disabled', '');
    try {
      const answer = await install(files.cert, files.key);
      refused = answer.refused;
      if (refused) {
        host.querySelector('#tls-refused').innerHTML = renderRefused();
        return;
      }
      status = answer.status;
      files = { cert: null, key: null };
      toast(t('save_success'), 'success', NEXT_STEP_TOAST_MS);
      rerender();
    } catch (err) {
      console.error('[settings] certificate:', err);
      toast(t('save_error'), 'error');
    } finally {
      save.toggleAttribute('disabled', !(files.cert && files.key));
    }
  });

  host.querySelector('#tls-reset')?.addEventListener('click', async () => {
    const until = namesRefusedUntil();
    const address = until ? await addressesByIp() : '';
    const sure = await confirmDialog({
      title: t('reset_title'),
      lead: t('reset_lead'),
      consequences: until ? [
        t('reset_by_name', { date: day(until) }),
        address ? t('reset_by_address', { address }) : t('reset_by_ip'),
      ] : [],
      confirmLabel: t('reset'),
      variant: 'primary',
    });
    if (!sure) return;
    try {
      status = (await ApiBinary.one('tlsCertificateResetRequest')).status;
      refused = null;
      toast(t(until ? 'reset_success_by_ip' : 'reset_success'), 'success', NEXT_STEP_TOAST_MS);
      rerender();
    } catch (err) {
      console.error('[settings] certificate:', err);
      toast(t('save_error'), 'error');
    }
  });
}

/** Gives the server the certificate in the two files; `{ refused, status }`. */
export async function install(cert, key) {
  if (cert.size > MAX_FILE_BYTES) return { refused: { code: 'certificate_not_pem', name: '', atMs: 0 } };
  if (key.size > MAX_FILE_BYTES) return { refused: { code: 'key_not_pem', name: '', atMs: 0 } };
  const [certPem, keyPem] = await Promise.all([cert.text(), key.text()]);
  return ApiBinary.action('tlsCertificateSetRequest', { certPem, keyPem });
}
