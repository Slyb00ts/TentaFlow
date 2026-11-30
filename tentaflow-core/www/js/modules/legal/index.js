// =============================================================================
// Plik: legal/index.js - RODO legal documents admin UI
// Opis: Ekran administracyjny F2-P8.d M10 - lista wygenerowanych dokumentów
//       RODO (warianty short/standard/full), generacja nowego PDF i miekkie
//       unieważnienie. Komunikacja przez binary protocol (LegalAdminBody).
//       Permission gating opiera sie o role admin/dpo (analogicznie do
//       users/audit). Backend i tak gate'uje przez legal.write - to czysto
//       UX matter zeby DPO widzial przyciski generowania.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';

// Cache podpisanych URL-i z odpowiedzi GenerateResponse. Lista RPC nie zwraca
// signedUrl, wiec link "Pobierz" dziala tylko dla dokumentów wygenerowanych
// w tej sesji przegladarki. Refresh karty czysci cache - to akceptowalne,
// bo URL jest signed-HMAC i ma krotki TTL po stronie serwera.
const signedUrlCache = new Map();

let documents = [];
let filterText = '';
let includeRevoked = false;
let canWrite = false;

const VARIANT_LABEL_KEYS = {
  short: 'legal.variant_short',
  standard: 'legal.variant_standard',
  full: 'legal.variant_full',
};

const VARIANT_DESCRIPTION_KEYS = {
  short: 'legal.variant_short_desc',
  standard: 'legal.variant_standard_desc',
  full: 'legal.variant_full_desc',
};

// Mapuje protokolowe kody bledow na komunikaty UI. Nieznane kody przepuszczamy
// verbatim (`${code}: ${reason}`) zeby nie maskowac nowych bledow z serwera
// generycznym komunikatem.
function mapErrorMessage(err) {
  const code = err?.code;
  const reason = String(err?.reason ?? err?.message ?? '').trim();
  // Map only known protocol codes; unknown numeric codes pass through verbatim
  // so the user sees what the server actually sent.
  if (code === 11) return I18n.t('legal.err_rate_limit');
  if (code === 7) return I18n.t('legal.err_forbidden');
  if (code === 9) {
    if (/already_revoked/i.test(reason)) return I18n.t('legal.already_revoked');
    return reason ? I18n.t('legal.err_conflict_reason', { reason }) : I18n.t('legal.err_conflict');
  }
  if (code === 3) {
    return reason ? I18n.t('legal.err_bad_request_reason', { reason }) : I18n.t('legal.err_bad_request');
  }
  if (code != null) return reason ? `${code}: ${reason}` : I18n.t('legal.err_server_code', { code });
  if (reason) return reason;
  return I18n.t('legal.err_unknown');
}

const LegalScreen = {
  get title() { return I18n.t('nav.legal'); },

  render() {
    return `
      <div class="page-header">
        <div>
          <h1>${escapeHtml(I18n.t('nav.legal'))}</h1>
          <div class="sub" id="legal-sub">${escapeHtml(I18n.t('common.loading'))}</div>
        </div>
        <div class="actions" id="legal-actions"></div>
      </div>

      <div class="card" style="padding: 14px; margin-bottom: 14px;">
        <div style="display: flex; flex-wrap: wrap; gap: 10px; align-items: center;">
          <tf-searchbox id="legal-f-search" placeholder="${escapeAttr(I18n.t('legal.filter_placeholder'))}" debounce="200" style="flex: 1 1 200px;"></tf-searchbox>
          <tf-toggle id="legal-f-revoked" ${includeRevoked ? 'checked' : ''}>${escapeHtml(I18n.t('legal.show_revoked'))}</tf-toggle>
          <tf-button variant="ghost" icon="refresh" id="legal-refresh">${escapeHtml(I18n.t('legal.refresh'))}</tf-button>
        </div>
      </div>

      <div class="card" style="padding: 0; overflow: hidden;">
        <tf-table id="legal-table">
          <tf-column key="variant" label="${escapeAttr(I18n.t('legal.col_variant'))}" renderer="chip"></tf-column>
          <tf-column key="generatedAt" label="${escapeAttr(I18n.t('legal.col_generated'))}"></tf-column>
          <tf-column key="hash" label="${escapeAttr(I18n.t('legal.col_hash'))}" renderer="html"></tf-column>
          <tf-column key="status" label="${escapeAttr(I18n.t('common.status'))}" renderer="chip"></tf-column>
          <tf-column key="actions" label="${escapeAttr(I18n.t('common.actions'))}" renderer="html"></tf-column>
        </tf-table>
        <div id="legal-empty" hidden style="padding: 36px; text-align: center; color: var(--text-3);">
          ${escapeHtml(I18n.t('legal.empty'))}
        </div>
      </div>
    `;
  },

  async mount() {
    canWrite = await detectWritePermission();
    renderHeaderActions();
    attachFilterHandlers();
    bindTableActions();
    await loadDocuments();
  },

  unmount() {
    documents = [];
    filterText = '';
    includeRevoked = false;
    canWrite = false;
    signedUrlCache.clear();
  },
};

// Tylko admin / DPO moze generowac i uniewazniac. AuthMeResponse nie zwraca
// listy permissions, wiec stosujemy role check. Backend dodatkowo wymusza
// permission `legal.write` - tu chodzi wylacznie o UI gating.
async function detectWritePermission() {
  try {
    const me = await ApiBinary.one('authMeRequest');
    const role = String(me?.role || '').toLowerCase();
    return role === 'admin' || role === 'dpo' || me?.isAdmin === true;
  } catch (_) {
    return false;
  }
}

function renderHeaderActions() {
  const host = byId('legal-actions');
  if (!host) return;
  if (canWrite) {
    host.innerHTML = `<tf-button variant="primary" icon="plus" id="legal-generate">${escapeHtml(I18n.t('legal.generate_document'))}</tf-button>`;
    byId('legal-generate')?.addEventListener('click', openGenerateDialog);
  } else {
    host.innerHTML = '';
  }
}

function attachFilterHandlers() {
  byId('legal-f-search')?.addEventListener('search', (e) => {
    filterText = String(e.detail?.value ?? '').toLowerCase();
    renderTable();
  });
  byId('legal-f-revoked')?.addEventListener('change', async (e) => {
    includeRevoked = Boolean(e.detail?.checked ?? e.target?.checked);
    await loadDocuments();
  });
  byId('legal-refresh')?.addEventListener('click', () => { loadDocuments(); });
}

// Delegujemy klik na przyciski wewnatrz <tf-table> przez composedPath (komorki
// dla renderer="html" siedza w shadow DOM tabeli).
function bindTableActions() {
  const table = byId('legal-table');
  if (!table) return;
  table.addEventListener('click', (ev) => {
    const path = ev.composedPath();
    const btn = path.find((el) => el && el.tagName === 'TF-BUTTON' && el.dataset && el.dataset.act);
    if (!btn) return;
    const id = btn.dataset.docId;
    if (!id) return;
    if (btn.dataset.act === 'download') {
      const url = signedUrlCache.get(id);
      if (!url) {
        toast(I18n.t('legal.toast_no_url'), 'warn');
        return;
      }
      window.location.href = url;
    } else if (btn.dataset.act === 'revoke') {
      openRevokeConfirm(id);
    }
  });
}

async function loadDocuments() {
  try {
    const resp = await ApiBinary.one('legalDocumentsListRequest', { includeRevoked });
    documents = Array.isArray(resp.documents) ? resp.documents : [];
    updateSubtitle();
    renderTable();
  } catch (err) {
    toast(I18n.t('legal.toast_error', { error: mapErrorMessage(err) }), 'error');
  }
}

function updateSubtitle() {
  const sub = byId('legal-sub');
  if (!sub) return;
  const total = documents.length;
  const active = documents.filter(isActive).length;
  sub.textContent = I18n.t('legal.subtitle', { count: total, active });
}

function isActive(doc) {
  const revoked = doc.revokedAtMs ?? 0;
  return !revoked || Number(revoked) === 0;
}

function filterDocuments() {
  if (!filterText) return documents;
  return documents.filter((d) => {
    const variant = String(d.variant ?? '').toLowerCase();
    const dateStr = formatDate(d.generatedAt).toLowerCase();
    return variant.includes(filterText) || dateStr.includes(filterText);
  });
}

function buildRows() {
  return filterDocuments().map((d) => {
    const docId = String(d.docId ?? '');
    const variant = String(d.variant ?? '');
    const variantLabel = VARIANT_LABEL_KEYS[variant] ? I18n.t(VARIANT_LABEL_KEYS[variant]) : variant;
    const generatedAt = formatDate(d.generatedAt);
    const hashFull = String(d.contentHash ?? '');
    const hashShort = hashFull.slice(0, 12);
    const active = isActive(d);
    return {
      variant: { status: 'info', label: variantLabel },
      generatedAt,
      hash: `<code title="${escapeAttr(hashFull)}" style="font-family: 'SF Mono', monospace; font-size: 12px;">${escapeHtml(hashShort)}</code>`,
      status: active
        ? { status: 'ok', label: I18n.t('legal.status_active') }
        : { status: 'muted', label: I18n.t('legal.status_revoked') },
      actions: renderRowActions(docId, active),
    };
  });
}

function renderTable() {
  const table = byId('legal-table');
  const empty = byId('legal-empty');
  if (!table) return;
  const rows = buildRows();
  if (rows.length === 0) {
    table.hidden = true;
    if (empty) empty.hidden = false;
    table.rows = [];
    return;
  }
  if (empty) empty.hidden = true;
  table.hidden = false;
  table.rows = rows;
}

function renderRowActions(docId, active) {
  const hasUrl = signedUrlCache.has(docId);
  const downloadAttr = hasUrl ? '' : 'disabled';
  const downloadTitle = hasUrl
    ? I18n.t('legal.download_title')
    : I18n.t('legal.download_unavailable_title');
  const revokeBtn = (canWrite && active)
    ? `<tf-button variant="ghost" size="sm" data-act="revoke" data-doc-id="${escapeAttr(docId)}">${escapeHtml(I18n.t('legal.revoke'))}</tf-button>`
    : '';
  return `
    <tf-button variant="ghost" size="sm" data-act="download" data-doc-id="${escapeAttr(docId)}" ${downloadAttr} title="${escapeAttr(downloadTitle)}">${escapeHtml(I18n.t('legal.download'))}</tf-button>
    ${revokeBtn}
  `;
}

// Format ISO ms -> date + time in the UI language. Wartosci null/0 -> "-".
function formatDate(ms) {
  const n = Number(ms);
  if (!n) return '-';
  const d = new Date(n);
  if (Number.isNaN(d.getTime())) return '-';
  return d.toLocaleString(I18n.getLanguage(), {
    year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit',
  });
}

// =============================================================================
// Dialog generacji
//
// Budujemy <tf-window> recznie (nie przez TfWindow.open) zeby:
//  - rejestrowac listener close-request PRZED appendChild (capture race-free),
//  - footer buttons uzywaja data-role + bezposrednich handlerow zamiast
//    polegania na auto-close po evencie 'action' (ktore moze zamknac okno
//    zanim ustawimy submitInFlight).
// =============================================================================

function openGenerateDialog() {
  if (!canWrite) return;
  let submitInFlight = false;

  const dlg = document.createElement('tf-window');
  dlg.setAttribute('title', I18n.t('legal.generate_title'));
  dlg.setAttribute('buttons', 'close');
  dlg.setAttribute('width', '520');
  dlg.setAttribute('min-height', '220');
  dlg.setAttribute('initial-x', 'center');
  dlg.setAttribute('initial-y', 'center');
  dlg.setAttribute('role', 'dialog');
  dlg.setAttribute('aria-modal', 'true');

  const variantOptions = ['short', 'standard', 'full'].map((v) => `
    <option value="${v}">${escapeHtml(I18n.t(VARIANT_LABEL_KEYS[v]))} - ${escapeHtml(I18n.t(VARIANT_DESCRIPTION_KEYS[v]))}</option>
  `).join('');

  const body = document.createElement('div');
  body.slot = 'body';
  body.innerHTML = `
    <div style="display: grid; gap: 12px;">
      <div>
        <label style="display:block; font-size:12px; color:var(--text-3); margin-bottom:6px;">${escapeHtml(I18n.t('legal.variant_label'))}</label>
        <tf-select data-role="variant" value="standard" style="width:100%;">
          ${variantOptions}
        </tf-select>
      </div>
      <div data-role="error" style="display:none;"></div>
    </div>
  `;
  dlg.appendChild(body);

  const footer = document.createElement('div');
  footer.slot = 'footer';
  footer.style.cssText = 'display:flex;gap:8px;width:100%;';
  footer.innerHTML = `
    <div style="flex:1"></div>
    <tf-button variant="ghost" data-role="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
    <tf-button variant="primary" data-role="submit">${escapeHtml(I18n.t('legal.generate'))}</tf-button>
  `;
  dlg.appendChild(footer);

  // Modalne tlo + blokada zamkniecia podczas in-flight RPC.
  const backdrop = document.createElement('div');
  backdrop.className = 'tf-window-backdrop';
  document.body.appendChild(backdrop);

  dlg.addEventListener('close-request', (e) => {
    if (submitInFlight) { e.preventDefault(); return; }
  });

  document.body.appendChild(dlg);

  const cleanup = () => {
    if (backdrop.isConnected) backdrop.remove();
  };
  // Sprzata backdrop gdy okno zostanie usuniete z DOM.
  const mo = new MutationObserver(() => {
    if (!dlg.isConnected) {
      mo.disconnect();
      cleanup();
    }
  });
  mo.observe(document.body, { childList: true, subtree: true });

  const cancelBtn = footer.querySelector('[data-role="cancel"]');
  const submitBtn = footer.querySelector('[data-role="submit"]');
  const errorBox = body.querySelector('[data-role="error"]');

  cancelBtn?.addEventListener('click', () => {
    if (submitInFlight) return;
    dlg.close(true);
  });

  submitBtn?.addEventListener('click', async () => {
    if (submitInFlight) return;
    submitInFlight = true;
    submitBtn.setAttribute('disabled', '');
    cancelBtn?.setAttribute('disabled', '');
    if (errorBox) { errorBox.style.display = 'none'; errorBox.innerHTML = ''; }
    const variantEl = body.querySelector('tf-select[data-role="variant"]');
    const variant = String(variantEl?.value ?? 'standard');
    try {
      const resp = await ApiBinary.one('legalDocumentGenerateRequest', { variant });
      const docId = String(resp.docId ?? '');
      const signedUrl = String(resp.signedUrl ?? '');
      if (docId && signedUrl) {
        signedUrlCache.set(docId, signedUrl);
      }
      submitInFlight = false;
      dlg.close(true);
      toast(I18n.t('legal.toast_generated'), 'success');
      if (signedUrl) {
        window.location.href = signedUrl;
      }
      await loadDocuments();
    } catch (err) {
      submitInFlight = false;
      submitBtn.removeAttribute('disabled');
      cancelBtn?.removeAttribute('disabled');
      const msg = mapErrorMessage(err);
      if (errorBox) {
        errorBox.style.display = 'block';
        errorBox.innerHTML = `<tf-chip variant="danger">${escapeHtml(msg)}</tf-chip>`;
      } else {
        toast(I18n.t('legal.toast_error', { error: msg }), 'error');
      }
    }
  });
}

// =============================================================================
// Dialog uniewaznienia
// =============================================================================

function openRevokeConfirm(docId) {
  if (!canWrite) return;
  let submitInFlight = false;

  const dlg = document.createElement('tf-window');
  dlg.setAttribute('title', I18n.t('legal.revoke_title'));
  dlg.setAttribute('buttons', 'close');
  dlg.setAttribute('width', '440');
  dlg.setAttribute('min-height', '200');
  dlg.setAttribute('initial-x', 'center');
  dlg.setAttribute('initial-y', 'center');
  dlg.setAttribute('role', 'dialog');
  dlg.setAttribute('aria-modal', 'true');

  const body = document.createElement('div');
  body.slot = 'body';
  // The id is rendered as <code>, so the sentence is escaped around a marker.
  const idMarker = '\u0001';
  const idHtml = `<code style="font-family:'SF Mono',monospace;">${escapeHtml(docId.slice(0, 12))}</code>`;
  const question = escapeHtml(I18n.t('legal.revoke_question', { id: idMarker })).replace(idMarker, idHtml);
  body.innerHTML = `
    <p style="color: var(--text-2); font-size: 13px;">
      ${question}
    </p>
    <p style="color: var(--text-3); font-size: 12px;">
      ${escapeHtml(I18n.t('legal.revoke_note'))}
    </p>
    <div data-role="error" style="display:none; margin-top:10px;"></div>
  `;
  dlg.appendChild(body);

  const footer = document.createElement('div');
  footer.slot = 'footer';
  footer.style.cssText = 'display:flex;gap:8px;width:100%;';
  footer.innerHTML = `
    <div style="flex:1"></div>
    <tf-button variant="ghost" data-role="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
    <tf-button variant="danger-solid" icon="trash" data-role="submit">${escapeHtml(I18n.t('legal.revoke'))}</tf-button>
  `;
  dlg.appendChild(footer);

  const backdrop = document.createElement('div');
  backdrop.className = 'tf-window-backdrop';
  document.body.appendChild(backdrop);

  dlg.addEventListener('close-request', (e) => {
    if (submitInFlight) { e.preventDefault(); return; }
  });

  document.body.appendChild(dlg);

  const cleanup = () => {
    if (backdrop.isConnected) backdrop.remove();
  };
  const mo = new MutationObserver(() => {
    if (!dlg.isConnected) {
      mo.disconnect();
      cleanup();
    }
  });
  mo.observe(document.body, { childList: true, subtree: true });

  const cancelBtn = footer.querySelector('[data-role="cancel"]');
  const submitBtn = footer.querySelector('[data-role="submit"]');
  const errorBox = body.querySelector('[data-role="error"]');

  cancelBtn?.addEventListener('click', () => {
    if (submitInFlight) return;
    dlg.close(true);
  });

  submitBtn?.addEventListener('click', async () => {
    if (submitInFlight) return;
    submitInFlight = true;
    submitBtn.setAttribute('disabled', '');
    cancelBtn?.setAttribute('disabled', '');
    if (errorBox) { errorBox.style.display = 'none'; errorBox.innerHTML = ''; }
    try {
      await ApiBinary.one('legalDocumentRevokeRequest', { docId });
      signedUrlCache.delete(docId);
      submitInFlight = false;
      dlg.close(true);
      toast(I18n.t('legal.toast_revoked'), 'success');
      await loadDocuments();
    } catch (err) {
      const code = err?.code;
      const reason = String(err?.reason ?? err?.message ?? '');
      // already_revoked = idempotentny sukces. signedUrl jest juz unieważniony
      // po stronie serwera, wiec wyrzucamy z cache zeby przycisk Pobierz nie
      // wprowadzal w blad.
      if (code === 9 && /already_revoked/i.test(reason)) {
        signedUrlCache.delete(docId);
        submitInFlight = false;
        dlg.close(true);
        toast(I18n.t('legal.already_revoked'), 'info');
        await loadDocuments();
        return;
      }
      submitInFlight = false;
      submitBtn.removeAttribute('disabled');
      cancelBtn?.removeAttribute('disabled');
      const msg = mapErrorMessage(err);
      if (errorBox) {
        errorBox.style.display = 'block';
        errorBox.innerHTML = `<tf-chip variant="danger">${escapeHtml(msg)}</tf-chip>`;
      } else {
        toast(I18n.t('legal.toast_error', { error: msg }), 'error');
      }
    }
  });
}

export default LegalScreen;
